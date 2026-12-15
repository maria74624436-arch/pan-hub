use super::{
    api::QuarkApi,
    manager::{parse_file_workers, parse_range_workers, Manager},
    model::Status,
    plan::DirectorySource,
    storage,
    transfer::Crc64,
};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    convert::Infallible,
    fs,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::Notify;
const SIZE: usize = 1_100_003;
fn fid(n: usize) -> String {
    format!("{n:032}")
}
fn number(id: &str) -> usize {
    id.parse().unwrap()
}
fn bytes(id: &str) -> Vec<u8> {
    vec![number(id) as u8; SIZE]
}
fn source(which: usize) -> DirectorySource {
    DirectorySource::Personal {
        parent_id: "0".into(),
        remote_id: format!("g{which}"),
    }
}
struct Mock {
    base: String,
    mode: AtomicUsize,
    delay: AtomicUsize,
    stall: AtomicBool,
    stall_id: AtomicUsize,
    gate: Notify,
    active: AtomicUsize,
    peak: AtomicUsize,
    active_by_id: Mutex<HashMap<String, usize>>,
    same_file_peak: AtomicUsize,
    api_active: AtomicUsize,
    api_peak: AtomicUsize,
    api_sequence: AtomicUsize,
    share_auth: AtomicUsize,
    personal_resolves: AtomicUsize,
    resolved: Mutex<HashMap<String, usize>>,
    requested: Mutex<HashMap<String, usize>>,
    /// File IDs in the order their first byte range arrived.
    started: Mutex<Vec<String>>,
    crc: Vec<String>,
}
struct Fixture {
    mock: Arc<Mock>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
struct RangeGuard {
    mock: Arc<Mock>,
    fid: String,
    live: bool,
}
impl RangeGuard {
    fn new(mock: Arc<Mock>, fid: String) -> Self {
        let active = mock.active.fetch_add(1, Ordering::SeqCst) + 1;
        mock.peak.fetch_max(active, Ordering::SeqCst);
        {
            let mut counts = mock.active_by_id.lock().unwrap();
            let count = counts.entry(fid.clone()).or_default();
            *count += 1;
            mock.same_file_peak.fetch_max(*count, Ordering::SeqCst);
        }
        Self {
            mock,
            fid,
            live: true,
        }
    }
    fn finish(&mut self) {
        if self.live {
            self.live = false;
            self.mock.active.fetch_sub(1, Ordering::SeqCst);
            *self
                .mock
                .active_by_id
                .lock()
                .unwrap()
                .get_mut(&self.fid)
                .unwrap() -= 1;
        }
    }
}
impl Drop for RangeGuard {
    fn drop(&mut self) {
        self.finish();
    }
}
async fn fixture(mode: usize) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let crc = (0..32)
        .map(|n| {
            let mut c = Crc64::default();
            c.update(&vec![n as u8; SIZE]);
            c.value().to_string()
        })
        .collect();
    let mock = Arc::new(Mock {
        base,
        mode: AtomicUsize::new(mode),
        delay: AtomicUsize::new(5),
        stall: AtomicBool::new(false),
        stall_id: AtomicUsize::new(0),
        gate: Notify::new(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        active_by_id: Mutex::new(HashMap::new()),
        same_file_peak: AtomicUsize::new(0),
        api_active: AtomicUsize::new(0),
        api_peak: AtomicUsize::new(0),
        api_sequence: AtomicUsize::new(0),
        share_auth: AtomicUsize::new(0),
        personal_resolves: AtomicUsize::new(0),
        resolved: Mutex::new(HashMap::new()),
        requested: Mutex::new(HashMap::new()),
        started: Mutex::new(Vec::new()),
        crc,
    });
    let app = Router::new()
        .route("/1/clouddrive/file/sort", get(listing))
        .route("/1/clouddrive/file/download", post(resolve))
        .route("/1/clouddrive/share/sharepage/token", post(share_auth))
        .route("/1/clouddrive/share/sharepage/detail", get(share_detail))
        .route("/1/clouddrive/file/share/download", post(share_download))
        .route("/body/:fid", get(body))
        .with_state(mock.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { mock, server }
}
async fn listing(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let items=match q["pdir_fid"].as_str(){"0"=>vec![json!({"fid":"g1","file_name":"GroupOne","dir":true}),json!({"fid":"g2","file_name":"GroupTwo","dir":true})],"g1"=>(1..=6).map(|n|json!({"fid":fid(n),"file_name":format!("file_{n}.bin"),"dir":false,"size":SIZE})).collect(),"g2"=>(7..=12).map(|n|json!({"fid":fid(n),"file_name":format!("file_{n}.bin"),"dir":false,"size":SIZE})).collect(),_=>vec![]};
    Json(json!({"code":0,"data":{"list":items}}))
}
async fn resolve(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    m.personal_resolves.fetch_add(1, Ordering::SeqCst);
    resolved_response(m, headers, req).await
}
async fn resolved_response(m: Arc<Mock>, headers: HeaderMap, req: Value) -> Response {
    let id = req["fids"][0].as_str().unwrap();
    let n = number(id);
    let mode = m.mode.load(Ordering::SeqCst);
    let active = m.api_active.fetch_add(1, Ordering::SeqCst) + 1;
    m.api_peak.fetch_max(active, Ordering::SeqCst);
    let seq = m.api_sequence.fetch_add(1, Ordering::SeqCst) + 1;
    if mode == 3 && seq > 1 {
        assert!(headers
            .get("cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains(&format!("__puus=rotated{}", seq - 1)));
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
    *m.resolved.lock().unwrap().entry(id.into()).or_default() += 1;
    let filename = if mode == 5 {
        "same.bin".to_string()
    } else {
        format!("file_{n}.bin")
    };
    let mut response=Json(json!({"code":0,"data":[{"fid":id,"file_name":filename,"size":SIZE,"md5":"ffffffffffffffffffffffffffffffff","range_size":262144,"download_url":format!("{}/body/{id}?attempt={seq}",m.base)}]})).into_response();
    if mode == 3 {
        response.headers_mut().insert(
            "set-cookie",
            format!("__puus=rotated{seq}; Path=/").parse().unwrap(),
        );
    }
    m.api_active.fetch_sub(1, Ordering::SeqCst);
    response
}
async fn share_auth(State(m): State<Arc<Mock>>, Json(req): Json<Value>) -> Json<Value> {
    let n = m.share_auth.fetch_add(1, Ordering::SeqCst) + 1;
    let id = req["pwd_id"].as_str().unwrap();
    assert!(matches!(id, "share1" | "share2"));
    Json(json!({"code":0,"data":{"stoken":format!("permission-{id}-{n}")}}))
}
async fn share_detail(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let id = &q["pwd_id"];
    assert!(q["stoken"].starts_with(&format!("permission-{id}-")));
    let n = if id == "share1" { 1 } else { 2 };
    Json(
        json!({"code":0,"data":{"list":[{"fid":fid(n),"file_name":format!("file_{n}.bin"),"size":SIZE,"dir":false,"share_fid_token":format!("file-permission-{id}")}]}}),
    )
}
async fn share_download(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    let id = req["pwd_id"].as_str().unwrap();
    assert!(req["stoken"]
        .as_str()
        .unwrap()
        .starts_with(&format!("permission-{id}-")));
    assert_eq!(req["fids_token"][0], format!("file-permission-{id}"));
    assert_eq!(req["fids"][0], fid(if id == "share1" { 1 } else { 2 }));
    resolved_response(m, headers, req).await
}
async fn body(State(m): State<Arc<Mock>>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    assert!(!headers.contains_key("cookie"));
    let n = number(&id);
    let mode = m.mode.load(Ordering::SeqCst);
    let attempt = {
        let mut calls = m.requested.lock().unwrap();
        let count = calls.entry(id.clone()).or_default();
        *count += 1;
        if *count == 1 {
            m.started.lock().unwrap().push(id.clone());
        }
        *count
    };
    if mode == 1 && n == 1 {
        return StatusCode::NOT_FOUND.into_response();
    }
    if mode == 2 && n == 2 && attempt == 1 {
        return StatusCode::FORBIDDEN.into_response();
    }
    let text = headers
        .get("range")
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("bytes=")
        .unwrap();
    let (start, end) = text.split_once('-').unwrap();
    let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
    let size = end - start + 1;
    let checksum = if (mode == 4 && n == 3) || (mode == 6 && start > 0) {
        "123".into()
    } else {
        m.crc[n].clone()
    };
    struct StreamState {
        mock: Arc<Mock>,
        id: usize,
        start: usize,
        offset: usize,
        size: usize,
        guard: RangeGuard,
        gated: bool,
    }
    let state = StreamState {
        mock: m.clone(),
        id: n,
        start,
        offset: 0,
        size,
        guard: RangeGuard::new(m.clone(), id),
        gated: false,
    };
    let stream = futures::stream::unfold(state, |mut s| async move {
        if s.offset == s.size {
            return None;
        }
        if !s.gated
            && s.start > 0
            && s.mock.stall.load(Ordering::SeqCst)
            && (s.mock.stall_id.load(Ordering::SeqCst) == 0
                || s.mock.stall_id.load(Ordering::SeqCst) == s.id)
        {
            s.gated = true;
            s.mock.gate.notified().await;
        }
        tokio::time::sleep(Duration::from_millis(
            s.mock.delay.load(Ordering::SeqCst) as u64
        ))
        .await;
        let count = (s.size - s.offset).min(64 * 1024);
        let block = vec![s.id as u8; count];
        s.offset += count;
        if s.offset == s.size {
            s.guard.finish();
        }
        Some((Ok::<_, Infallible>(block), s))
    });
    Response::builder()
        .status(206)
        .header("content-range", format!("bytes {start}-{end}/{SIZE}"))
        .header("content-length", size.to_string())
        .header(
            "etag",
            if mode == 7 && start > 0 {
                "\"changed\""
            } else {
                "\"parallel-v1\""
            },
        )
        .header("x-oss-hash-crc64ecma", checksum)
        .body(Body::from_stream(stream))
        .unwrap()
}
fn vip_profile() -> Value {
    json!({"fingerprint":"a".repeat(64),"nickname":"Parallel test", "verified_at":chrono::Utc::now().timestamp(),
        "membership":{"member_type":"SUPER_VIP","expires_at":null,"total_bytes":null,"used_bytes":null}})
}
fn vip_api(base: &str) -> Arc<QuarkApi> {
    QuarkApi::new(json!({"api_base":base,"cookie":"__pus=test; secret=never-forward","params":{},"account_profile":vip_profile()}),None,true).unwrap()
}
fn set_member(api: &QuarkApi, kind: &str, expires_at: Option<i64>) {
    let mut raw = vip_profile();
    raw["membership"]["member_type"] = json!(kind);
    raw["membership"]["expires_at"] = json!(expires_at);
    api.account_meta.write().unwrap().profile = Some(serde_json::from_value(raw).unwrap());
}
async fn manager(root: &std::path::Path, f: &Fixture, workers: usize) -> Arc<Manager> {
    Manager::open_with_file_workers(
        root,
        vip_api(&f.mock.base),
        "quark:parallel".into(),
        workers,
    )
    .await
    .unwrap()
}
async fn group(m: &Manager, which: usize) -> String {
    let p = m.preview_directory(source(which)).await.unwrap();
    m.create_group(&p.id).await.unwrap()
}
async fn wait(m: &Manager, predicate: impl Fn(&[super::model::TaskView]) -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if predicate(&m.list().await) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
async fn done(m: &Manager) {
    wait(m, |tasks| {
        tasks
            .iter()
            .all(|t| matches!(t.status, Status::Completed | Status::Failed))
    })
    .await;
}
async fn drain(m: &Manager) {
    m.pause_all().await.unwrap();
    assert_eq!(m.runtime().active_files, 0);
}
fn unblock(f: &Fixture) {
    f.mock.stall.store(false, Ordering::SeqCst);
    f.mock.gate.notify_waiters();
}
fn total_resolves(f: &Fixture) -> usize {
    f.mock.resolved.lock().unwrap().values().sum()
}
fn verify_outputs(root: &std::path::Path, tasks: &[super::model::TaskView]) {
    for task in tasks {
        assert_eq!(task.status, Status::Completed, "{:?}", task.error);
        let path = task
            .group
            .as_ref()
            .map(|g| root.join(&g.path))
            .unwrap_or_else(|| root.join(&task.filename));
        let data = fs::read(path).unwrap();
        assert_eq!(data, bytes(&task.source.remote_id));
        assert_eq!(
            task.receipt.as_ref().unwrap().sha256,
            hex::encode(Sha256::digest(&data))
        );
    }
}
#[test]
fn concurrency_config_defaults_to_five_and_rejects_out_of_range_values() {
    assert_eq!(parse_file_workers(None).unwrap(), 5);
    for n in 1..=5 {
        assert_eq!(parse_file_workers(Some(&n.to_string())).unwrap(), n);
    }
    for value in ["", "0", "6", "100", "-1", "+2", " 2", "2.0"] {
        assert!(parse_file_workers(Some(value)).is_err());
    }
}
#[tokio::test]
async fn invalid_library_limit_is_rejected_before_creating_storage() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("untouched");
    for n in [0, 6, usize::MAX] {
        assert!(Manager::open_with_file_workers(
            &root,
            vip_api(&f.mock.base),
            "quark:parallel".into(),
            n
        )
        .await
        .is_err());
    }
    assert!(!root.exists());
}
#[tokio::test]
async fn configured_limits_are_reached_without_parallel_ranges_within_one_file() {
    for limit in [1, 2, 4, 5] {
        let f = fixture(0).await;
        f.mock.stall.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f, limit).await;
        let id = group(&m, 1).await;
        wait(&m, |tasks| {
            tasks.iter().filter(|t| t.downloaded_size > 0).count() == limit
        })
        .await;
        assert_eq!(m.runtime().active_files, limit);
        assert_eq!(f.mock.peak.load(Ordering::SeqCst), limit);
        assert_eq!(f.mock.same_file_peak.load(Ordering::SeqCst), 1);
        m.pause_group(&id).await.unwrap();
        assert_eq!(m.runtime().active_files, 0);
        unblock(&f);
        m.resume_group(&id, false).await.unwrap();
        done(&m).await;
        verify_outputs(dir.path(), &m.list().await);
        assert!(f.mock.peak.load(Ordering::SeqCst) <= limit);
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn membership_caps_the_requested_five_files_and_parallel_downloads_publish_verified_content()
{
    for (tier, expiry, limit) in [
        ("NORMAL", None, 3),
        ("VIP", None, 3),
        ("SUPER_VIP", None, 5),
        ("EXP_SVIP", None, 5),
        ("Z_VIP", None, 5),
        ("SUPER_VIP", Some(1), 3),
    ] {
        let f = fixture(0).await;
        f.mock.stall.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let api = vip_api(&f.mock.base);
        set_member(&api, tier, expiry);
        let m = Manager::open_with_workers(dir.path(), api, "quark:parallel".into(), 5, 1)
            .await
            .unwrap();
        let id = group(&m, 1).await;
        wait(&m, |tasks| {
            tasks.iter().filter(|t| t.downloaded_size > 0).count() == limit
        })
        .await;
        assert_eq!(m.runtime().active_files, limit);
        assert_eq!(m.runtime().file_workers, limit);
        assert_eq!(m.runtime().configured_file_workers, 5);
        // `limit` transferring plus up to `limit` resolved ahead and waiting for a slot.
        let expected = (2 * limit).min(m.list().await.len());
        wait(&m, |_| total_resolves(&f) >= expected).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(total_resolves(&f), expected);
        assert_eq!(f.mock.peak.load(Ordering::SeqCst), limit);
        m.pause_group(&id).await.unwrap();
        assert_eq!(m.runtime().active_files, 0);
        unblock(&f);
        m.resume_group(&id, false).await.unwrap();
        done(&m).await;
        verify_outputs(dir.path(), &m.list().await);
        assert!(f.mock.peak.load(Ordering::SeqCst) <= limit);
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn membership_changes_rebudget_waiters_without_interrupting_held_file_slots() {
    let api = vip_api("http://127.0.0.1:9");
    set_member(&api, "NORMAL", None);
    let slots = Arc::new(super::scheduler::FileSlots::default());
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut permits = Vec::new();
    for _ in 0..3 {
        permits.push(slots.acquire(&api, 5, &cancel).await.unwrap());
    }
    let target = slots.clone();
    let account = api.clone();
    let token = cancel.clone();
    let waiter = tokio::spawn(async move { target.acquire(&account, 5, &token).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!waiter.is_finished());
    set_member(&api, "SUPER_VIP", None);
    permits.push(
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    );
    permits.push(slots.acquire(&api, 5, &cancel).await.unwrap());
    assert_eq!(slots.active(), 5);
    set_member(&api, "NORMAL", None);
    let target = slots.clone();
    let account = api.clone();
    let token = cancel.clone();
    let waiter = tokio::spawn(async move { target.acquire(&account, 5, &token).await });
    permits.pop();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(slots.active(), 4);
    assert!(!waiter.is_finished());
    permits.pop();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(slots.active(), 3);
    assert!(!waiter.is_finished());
    permits.pop();
    permits.push(
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    );
    assert_eq!(slots.active(), 3);
    let target = slots.clone();
    let account = api.clone();
    let token = cancel.clone();
    let waiting = tokio::spawn(async move { target.acquire(&account, 5, &token).await });
    cancel.cancel();
    assert!(waiting.await.unwrap().is_none());
    drop(permits);
    assert_eq!(slots.active(), 0);
}

#[tokio::test]
async fn five_files_and_five_ranges_remain_bounded_and_verified_together() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = Manager::open_with_workers(
        dir.path(),
        vip_api(&f.mock.base),
        "quark:parallel".into(),
        5,
        5,
    )
    .await
    .unwrap();
    let id = group(&m, 1).await;
    wait(&m, |_| {
        f.mock.peak.load(Ordering::SeqCst) >= 20 && m.runtime().active_files == 5
    })
    .await;
    assert_eq!(m.runtime().active_files, 5);
    assert_eq!(m.runtime().range_workers, 5);
    assert_eq!(f.mock.same_file_peak.load(Ordering::SeqCst), 5);
    m.pause_group(&id).await.unwrap();
    assert_eq!(m.runtime().active_files, 0);
    unblock(&f);
    m.resume_group(&id, false).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    assert!(f.mock.peak.load(Ordering::SeqCst) <= 25);
    m.shutdown().await.unwrap();
}
#[test]
fn range_worker_budget_is_explicit_and_bounded() {
    assert_eq!(parse_range_workers(None).unwrap(), 1);
    for n in 1..=5 {
        assert_eq!(parse_range_workers(Some(&n.to_string())).unwrap(), n);
    }
    for v in ["", "0", "6", "-1", "01", " 2", "2.0"] {
        assert!(parse_range_workers(Some(v)).is_err());
    }
}
#[tokio::test]
async fn parallel_ranges_reach_the_limit_and_publish_verified_bytes() {
    for limit in [1, 3, 5] {
        let f = fixture(0).await;
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::open_with_workers(
            dir.path(),
            vip_api(&f.mock.base),
            "quark:parallel".into(),
            1,
            limit,
        )
        .await
        .unwrap();
        m.create(fid(13)).await.unwrap();
        done(&m).await;
        verify_outputs(dir.path(), &m.list().await);
        assert_eq!(f.mock.same_file_peak.load(Ordering::SeqCst), limit);
        assert!(f.mock.peak.load(Ordering::SeqCst) <= limit);
        assert_eq!(m.runtime().range_workers, limit);
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn cancelling_parallel_ranges_does_not_commit_a_gap_and_restart_can_finish() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = Manager::open_with_workers(
        dir.path(),
        vip_api(&f.mock.base),
        "quark:parallel".into(),
        1,
        5,
    )
    .await
    .unwrap();
    let id = m.create(fid(13)).await.unwrap();
    wait(&m, |_| f.mock.active.load(Ordering::SeqCst) >= 4).await;
    m.pause(&id).await.unwrap();
    let task = m.get(&id).await.unwrap();
    assert_eq!(task.status, Status::Paused);
    assert_eq!(task.downloaded_size, 0);
    assert!(!dir.path().join("file_13.bin").exists());
    m.shutdown().await.unwrap();
    drop(m);
    unblock(&f);
    let m = Manager::open_with_workers(
        dir.path(),
        vip_api(&f.mock.base),
        "quark:parallel".into(),
        1,
        5,
    )
    .await
    .unwrap();
    m.resume(&id).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn speculative_parallel_responses_must_match_before_any_bytes_are_committed() {
    for mode in [6, 7] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::open_with_workers(
            dir.path(),
            vip_api(&f.mock.base),
            "quark:parallel".into(),
            1,
            5,
        )
        .await
        .unwrap();
        let id = m.create(fid(13)).await.unwrap();
        done(&m).await;
        let task = m.get(&id).await.unwrap();
        assert_eq!(task.status, Status::Failed);
        assert_eq!(task.downloaded_size, 0);
        assert!(task
            .error
            .unwrap()
            .contains(if mode == 6 { "CRC64" } else { "ETag" }));
        assert!(!dir.path().join("file_13.bin").exists());
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn file_and_range_budgets_combine_and_auth_refresh_preserves_original_bytes() {
    let f = fixture(2).await;
    let dir = tempfile::tempdir().unwrap();
    let m = Manager::open_with_workers(
        dir.path(),
        vip_api(&f.mock.base),
        "quark:parallel".into(),
        2,
        3,
    )
    .await
    .unwrap();
    m.create(fid(2)).await.unwrap();
    m.create(fid(13)).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    assert!(f.mock.same_file_peak.load(Ordering::SeqCst) <= 3);
    assert!(f.mock.peak.load(Ordering::SeqCst) <= 6);
    assert_eq!(f.mock.resolved.lock().unwrap().get(&fid(2)), Some(&2));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn files_start_in_creation_and_plan_order() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 1).await;
    m.create(fid(13)).await.unwrap();
    group(&m, 1).await;
    m.create(fid(14)).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    let expected: Vec<String> = [13, 1, 2, 3, 4, 5, 6, 14].into_iter().map(fid).collect();
    assert_eq!(*f.mock.started.lock().unwrap(), expected);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn groups_and_standalone_files_share_one_capacity_budget() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    m.create(fid(13)).await.unwrap();
    m.create(fid(14)).await.unwrap();
    group(&m, 1).await;
    group(&m, 2).await;
    wait(&m, |tasks| {
        tasks.iter().filter(|t| t.downloaded_size > 0).count() == 3
    })
    .await;
    assert_eq!(m.list().await.len(), 14);
    assert_eq!(m.runtime().active_files, 3);
    // Three transferring plus three resolved ahead; the other eight stay untouched.
    wait(&m, |_| total_resolves(&f) >= 6).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(total_resolves(&f), 6);
    m.pause_all().await.unwrap();
    assert_eq!(m.runtime().active_files, 0);
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    let requests = total_resolves(&f);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(requests, total_resolves(&f));
    assert!(f.mock.peak.load(Ordering::SeqCst) <= 3);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn pause_ack_joins_all_active_writers_and_resume_reuses_durable_prefixes() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 4).await;
    let id = group(&m, 1).await;
    wait(&m, |tasks| {
        tasks.iter().filter(|t| t.downloaded_size > 0).count() == 4
    })
    .await;
    tokio::time::timeout(Duration::from_secs(2), m.pause_group(&id))
        .await
        .unwrap()
        .unwrap();
    let sizes = m
        .list()
        .await
        .into_iter()
        .map(|t| (t.id, t.downloaded_size))
        .collect::<HashMap<_, _>>();
    assert_eq!(m.runtime().active_files, 0);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        sizes,
        m.list()
            .await
            .into_iter()
            .map(|t| (t.id, t.downloaded_size))
            .collect()
    );
    unblock(&f);
    m.resume_group(&id, false).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn individual_pause_does_not_cancel_other_parallel_files() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    f.mock.stall_id.store(1, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    let id = group(&m, 1).await;
    wait(&m, |tasks| {
        tasks
            .iter()
            .any(|t| t.source.remote_id == fid(1) && t.downloaded_size > 0)
    })
    .await;
    let task = m
        .list()
        .await
        .into_iter()
        .find(|t| t.source.remote_id == fid(1))
        .unwrap();
    m.pause(&task.id).await.unwrap();
    wait(&m, |tasks| {
        tasks
            .iter()
            .filter(|t| t.status == Status::Completed)
            .count()
            == 5
    })
    .await;
    assert_eq!(m.get(&task.id).await.unwrap().status, Status::Paused);
    unblock(&f);
    m.resume(&task.id).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    assert_eq!(m.list_groups().await[0].id, id);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn ordinary_http_and_integrity_failures_are_isolated() {
    for mode in [1, 4] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f, 4).await;
        let id = group(&m, 1).await;
        done(&m).await;
        drain(&m).await;
        assert_eq!(
            m.list()
                .await
                .iter()
                .filter(|t| t.status == Status::Failed)
                .count(),
            1
        );
        assert_eq!(
            m.list()
                .await
                .iter()
                .filter(|t| t.status == Status::Completed)
                .count(),
            5
        );
        let before = total_resolves(&f);
        m.resume_group(&id, false).await.unwrap();
        assert_eq!(before, total_resolves(&f));
        f.mock.mode.store(0, Ordering::SeqCst);
        m.resume_group(&id, true).await.unwrap();
        done(&m).await;
        if mode == 1 {
            verify_outputs(dir.path(), &m.list().await);
        } else {
            // A retry cannot erase a pinned CRC proof simply because the server later changes it.
            let tasks = m.list().await;
            let failed = tasks.iter().find(|t| t.status == Status::Failed).unwrap();
            assert_eq!(failed.source.remote_id, fid(3));
            assert!(!dir.path().join("GroupOne/file_3.bin").exists());
            verify_outputs(
                dir.path(),
                &tasks
                    .into_iter()
                    .filter(|t| t.status == Status::Completed)
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(total_resolves(&f), before + 1);
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn an_auth_refresh_keeps_its_slot_while_other_files_continue() {
    let f = fixture(2).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    group(&m, 1).await;
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    assert_eq!(f.mock.resolved.lock().unwrap().get(&fid(2)), Some(&2));
    assert!(f.mock.peak.load(Ordering::SeqCst) <= 3);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn storage_failure_cancels_running_siblings_and_the_queued_tail() {
    let f = fixture(0).await;
    f.mock.delay.store(50, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    let id = group(&m, 1).await;
    wait(&m, |_| f.mock.active.load(Ordering::SeqCst) >= 3).await;
    m.store.fail_next_save();
    done(&m).await;
    drain(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    assert!(m
        .list()
        .await
        .iter()
        .all(|t| t.error.as_deref() == Some("storage operation failed")));
    assert!(total_resolves(&f) <= 6);
    assert_eq!(
        fs::read_dir(dir.path().join("GroupOne"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|s| s == "bin"))
            .count(),
        0
    );
    m.resume_group(&id, true).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn storage_fault_is_scoped_to_its_group() {
    let f = fixture(0).await;
    f.mock.delay.store(30, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    group(&m, 1).await;
    wait(&m, |_| f.mock.active.load(Ordering::SeqCst) >= 3).await;
    m.store.fail_next_save();
    done(&m).await;
    drain(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    group(&m, 2).await;
    done(&m).await;
    assert_eq!(
        m.list()
            .await
            .iter()
            .filter(|t| t.status == Status::Completed)
            .count(),
        6
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn session_cookie_rotation_stays_serial_and_durable_under_parallel_resolves() {
    let f = fixture(3).await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let raw = json!({"api_base":f.mock.base,"cookie":"__pus=synthetic","params":{},"account_profile":vip_profile()});
    storage::atomic_json(&session, &raw).unwrap();
    let api = QuarkApi::new(raw, Some(session.clone()), true).unwrap();
    let root = dir.path().join("downloads");
    let m = Manager::open_with_file_workers(&root, api, "quark:parallel".into(), 4)
        .await
        .unwrap();
    group(&m, 1).await;
    done(&m).await;
    verify_outputs(&root, &m.list().await);
    assert_eq!(f.mock.api_peak.load(Ordering::SeqCst), 1);
    let saved: Value = serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap();
    assert!(saved["cookie"]
        .as_str()
        .unwrap()
        .contains(&format!("__puus=rotated{}", total_resolves(&f))));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn restart_can_change_the_limit_without_changing_task_identity_or_prefixes() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 2).await;
    let id = group(&m, 1).await;
    wait(&m, |tasks| {
        tasks.iter().filter(|t| t.downloaded_size > 0).count() == 2
    })
    .await;
    m.pause_group(&id).await.unwrap();
    let sizes = m
        .list()
        .await
        .into_iter()
        .map(|t| (t.id, t.downloaded_size))
        .collect::<HashMap<_, _>>();
    m.shutdown().await.unwrap();
    drop(m);
    let resolves = total_resolves(&f);
    let m = manager(dir.path(), &f, 4).await;
    assert_eq!(m.runtime().file_workers, 4);
    assert_eq!(m.runtime().active_files, 0);
    assert_eq!(resolves, total_resolves(&f));
    assert_eq!(
        sizes,
        m.list()
            .await
            .into_iter()
            .map(|t| (t.id, t.downloaded_size))
            .collect()
    );
    unblock(&f);
    m.resume_group(&id, false).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn parallel_name_collision_publishes_exactly_one_file_without_overwrite() {
    let f = fixture(5).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 2).await;
    m.create(fid(21)).await.unwrap();
    m.create(fid(22)).await.unwrap();
    done(&m).await;
    drain(&m).await;
    let tasks = m.list().await;
    let winner = tasks
        .iter()
        .find(|t| t.status == Status::Completed)
        .unwrap();
    assert_eq!(
        tasks
            .iter()
            .filter(|t| t.status == Status::Completed)
            .count(),
        1
    );
    assert_eq!(
        tasks.iter().filter(|t| t.status == Status::Failed).count(),
        1
    );
    assert_eq!(
        fs::read(dir.path().join("same.bin")).unwrap(),
        bytes(&winner.source.remote_id)
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn runtime_and_pause_all_routes_keep_web_auth_and_cannot_resize_the_budget() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 3).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig {
            enabled: true,
            mode: crate::web_auth::AuthMode::Password,
        },
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let token = auth
        .token_service
        .generate_token_pair()
        .unwrap()
        .access_token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = super::routes::router(m.clone(), auth).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = reqwest::Client::new();
    assert_eq!(
        c.get(format!("{url}/download-runtime"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    assert_eq!(
        c.post(format!("{url}/downloads/pause-all"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    let v: Value = c
        .get(format!("{url}/download-runtime"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["data"]["file_workers"], 3);
    assert_eq!(
        c.post(format!("{url}/download-runtime"))
            .bearer_auth(&token)
            .json(&json!({"file_workers":99}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        405
    );
    assert_eq!(
        c.post(format!("{url}/downloads/pause-all"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(format!(
        "{}/ws?access_token={token}",
        url.replacen("http:", "ws:", 1)
    ))
    .await
    .unwrap();
    let frame = socket.next().await.unwrap().unwrap().into_text().unwrap();
    let v: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(v["runtime"]["file_workers"], 3);
    assert_eq!(v["runtime"]["active_files"], 0);
    socket.close(None).await.unwrap();
    m.shutdown().await.unwrap();
    server.abort();
}
#[tokio::test]
#[ignore = "parallel subprocess harness"]
async fn subprocess_worker() {
    let Ok(root) = std::env::var("QUARK_PARALLEL_CHILD_ROOT") else {
        return;
    };
    let api = QuarkApi::mock(&std::env::var("QUARK_PARALLEL_CHILD_API").unwrap());
    let m = Manager::open_with_file_workers(
        std::path::Path::new(&root),
        api,
        "quark:parallel".into(),
        3,
    )
    .await
    .unwrap();
    group(&m, 1).await;
    std::future::pending::<()>().await;
}
struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_recovers_multiple_incomplete_files_without_adopting_uncommitted_bytes() {
    let f = fixture(0).await;
    f.mock.stall.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "quark::concurrency_tests::subprocess_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("QUARK_PARALLEL_CHILD_ROOT", dir.path())
            .env("QUARK_PARALLEL_CHILD_API", &f.mock.base)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let id = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Ok(groups) = fs::read_dir(dir.path().join(".quark-work/groups")) {
                for group in groups.flatten() {
                    let id = group.file_name().to_string_lossy().into_owned();
                    if !super::plan::uuid(&id) {
                        continue;
                    }
                    let records = fs::read_dir(group.path().join("tasks"))
                        .unwrap()
                        .flatten()
                        .filter_map(|e| fs::read(e.path().join("task.json")).ok())
                        .filter_map(|b| serde_json::from_slice::<super::model::Record>(&b).ok())
                        .collect::<Vec<_>>();
                    if records
                        .iter()
                        .filter(|r| r.committed > 0 && r.committed < SIZE as u64)
                        .count()
                        >= 2
                    {
                        return id;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let m = manager(dir.path(), &f, 2).await;
    assert_eq!(m.list().await.len(), 6);
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    unblock(&f);
    m.resume_group(&id, false).await.unwrap();
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    m.shutdown().await.unwrap();
}
#[tokio::test]
#[ignore = "manual parallel browser fixture"]
async fn browser_fixture() {
    let Ok(info) = std::env::var("QUARK_PARALLEL_UI_INFO") else {
        return;
    };
    let f = fixture(0).await;
    f.mock.delay.store(80, Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let m = manager(root.path(), &f, 3).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let frontend = std::path::PathBuf::from(std::env::var("QUARK_PARALLEL_UI_DIST").unwrap());
    let app = Router::new()
        .nest("/api/v1", super::routes::router(m, auth.clone()).await)
        .nest(
            "/api/v1/web-auth",
            Router::new()
                .route("/status", get(crate::web_auth::status))
                .with_state(auth),
        )
        .fallback_service(
            tower_http::services::ServeDir::new(&frontend).not_found_service(
                tower_http::services::ServeFile::new(frontend.join("index.html")),
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(
        info,
        json!({"port":listener.local_addr().unwrap().port(),"root":root.path()}).to_string(),
    )
    .unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[tokio::test]
async fn parallel_share_permissions_and_refresh_contexts_stay_separate() {
    let f = fixture(2).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, 2).await;
    for n in [1, 2] {
        m.create_share(super::model::ShareRef {
            url: format!("https://pan.quark.cn/s/share{n}"),
            path: format!("file_{n}.bin"),
        })
        .await
        .unwrap();
    }
    done(&m).await;
    verify_outputs(dir.path(), &m.list().await);
    assert_eq!(f.mock.share_auth.load(Ordering::SeqCst), 3);
    assert_eq!(f.mock.personal_resolves.load(Ordering::SeqCst), 0);
    assert_eq!(f.mock.resolved.lock().unwrap().get(&fid(2)), Some(&2));
    assert!(f.mock.peak.load(Ordering::SeqCst) <= 2);
    m.shutdown().await.unwrap();
}
