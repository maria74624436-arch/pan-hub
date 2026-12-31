use super::{
    api::QuarkApi,
    manager::Manager,
    model::{Record, Status},
    storage::{self, Store},
    transfer::{self, Crc64},
    Error,
};
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
const FID: &str = "12345678901234567890123456789012";
const ACCOUNT: &str = "quark:test-account";
struct Mock {
    base: String,
    bytes: Vec<u8>,
    mode: AtomicUsize,
    resolves: AtomicUsize,
    ranges: Mutex<Vec<(u64, u64)>>,
    delay_ms: AtomicUsize,
}
struct Fixture {
    state: Arc<Mock>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
async fn fixture(size: usize) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mock {
        base,
        bytes: (0..size)
            .map(|n| (n.wrapping_mul(31) % 251) as u8)
            .collect(),
        mode: AtomicUsize::new(0),
        resolves: AtomicUsize::new(0),
        ranges: Mutex::new(Vec::new()),
        delay_ms: AtomicUsize::new(0),
    });
    let app = Router::new().route("/1/clouddrive/file/download", post(resolve))
        .route("/1/clouddrive/file/sort", get(|| async { Json(json!({"code":0,"data":{"list":[{"fid":FID,"file_name":"test.bin","size":4,"dir":false}]}})) }))
        .route("/body", get(body)).with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { state, server }
}
async fn resolve(
    State(s): State<Arc<Mock>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    assert_eq!(request["fids"][0], FID);
    assert_eq!(headers.get("user-agent").unwrap(), super::api::DESKTOP_UA);
    let n = s.resolves.fetch_add(1, Ordering::SeqCst);
    let mode = s.mode.load(Ordering::SeqCst);
    if mode == 18 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"code":23018,"message":"private-account-and-signed-url"})),
        )
            .into_response();
    }
    if mode == 19 {
        return (StatusCode::BAD_GATEWAY, "private gateway details").into_response();
    }
    if mode == 12 {
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    let size = if mode == 10 && n > 0 {
        s.bytes.len() + 1
    } else {
        s.bytes.len()
    };
    if mode == 14 && n > 0 {
        assert!(headers
            .get("cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("__puus=rotated"));
    }
    let mut response = Json(json!({"code":0,"data":[{"fid":if mode == 17 {json!(123)} else {json!(FID)},"file_name":"test.bin","size":size,
        "md5":"ffffffffffffffffffffffffffffffff","range_size": if mode == 9 && n > 0 { 32768 } else { 262144 },
        "download_url":format!("{}/body",s.base)}]})).into_response();
    if mode == 14 {
        response
            .headers_mut()
            .insert("set-cookie", "__puus=rotated; Path=/".parse().unwrap());
    }
    response
}
async fn body(State(s): State<Arc<Mock>>, headers: HeaderMap) -> Response {
    assert_eq!(headers.get("user-agent").unwrap(), super::api::DESKTOP_UA);
    assert!(
        headers.get("cookie").is_none(),
        "API cookies leaked to loopback CDN"
    );
    assert!(headers.get("authorization").is_none());
    assert_eq!(headers.get("accept-encoding").unwrap(), "identity");
    let range = headers
        .get("range")
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("bytes=")
        .unwrap();
    let (start, end) = range.split_once('-').unwrap();
    let (start, end): (u64, u64) = (start.parse().unwrap(), end.parse().unwrap());
    let n = {
        let mut ranges = s.ranges.lock().unwrap();
        ranges.push((start, end));
        ranges.len()
    };
    let mode = s.mode.load(Ordering::SeqCst);
    let delay = s.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }
    if mode == 8 {
        return StatusCode::NOT_FOUND.into_response();
    }
    if mode == 11 {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    if (mode == 9 || mode == 10) && n == 2 {
        return StatusCode::FORBIDDEN.into_response();
    }
    if mode == 13 {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Mode 20: the CDN fails from the fourth range on (between durable checkpoints).
    if mode == 20 && n >= 4 {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut crc = Crc64::default();
    crc.update(&s.bytes);
    let mut response = Response::builder()
        .status(if mode == 7 { 200 } else { 206 })
        .header(
            "content-range",
            format!(
                "bytes {}-{end}/{}",
                if mode == 1 { start + 1 } else { start },
                s.bytes.len()
            ),
        )
        .header(
            "etag",
            if mode == 5 && n > 1 {
                "\"changed\""
            } else {
                "\"v1\""
            },
        );
    if mode != 2 {
        response = response.header(
            "x-oss-hash-crc64ecma",
            if mode == 3 || (mode == 6 && n > 1) {
                "123".into()
            } else {
                crc.value().to_string()
            },
        );
    }
    if mode == 4 {
        response = response.header("content-encoding", "gzip");
    }
    let mut bytes = s.bytes[start as usize..=end as usize].to_vec();
    if mode == 15 {
        bytes.pop();
    }
    response.body(Body::from(bytes)).unwrap()
}
async fn manager(dir: &Path, f: &Fixture) -> Arc<Manager> {
    Manager::open(dir, QuarkApi::mock(&f.state.base), ACCOUNT.into())
        .await
        .unwrap()
}
async fn wait(
    m: &Manager,
    id: &str,
    predicate: impl Fn(&super::model::TaskView) -> bool,
) -> super::model::TaskView {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let t = m.get(id).await.unwrap();
            if predicate(&t) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("task timed out")
}
async fn terminal(m: &Manager, id: &str) -> super::model::TaskView {
    wait(m, id, |t| {
        matches!(t.status, Status::Completed | Status::Failed)
    })
    .await
}
fn record(root: &Path, id: &str) -> Record {
    serde_json::from_slice(&fs::read(root.join(".quark-work").join(id).join("task.json")).unwrap())
        .unwrap()
}
fn record_path(root: &Path, id: &str) -> PathBuf {
    root.join(".quark-work").join(id).join("task.json")
}

#[test]
fn crc64_xz_vector_and_filename_validation() {
    let mut c = Crc64::default();
    c.update(b"123456789");
    assert_eq!(c.value(), 0x995dc9bbdf1939fa);
    for name in ["../x", "a/b", "a\\b", ".quark-work", "NUL", "COM1.mp4"] {
        assert!(super::model::safe_filename(name).is_err());
    }
    super::model::safe_filename("17集：细节优化.mkv").unwrap();
    // Native storage requires POSIX; keep valid trailing spaces/dots exactly as stored remotely.
    for name in [
        "a.",
        "folder ",
        "video.mp4 ",
        "一.切.如.你.所.见（2026）AMZN DV&HDR ",
    ] {
        super::model::safe_filename(name).unwrap();
    }
}
#[test]
fn redirect_credentials_are_scoped() {
    let a = reqwest::Url::parse("https://a.quark.cn/file").unwrap();
    let b = reqwest::Url::parse("https://b.quark.cn/file").unwrap();
    let c = reqwest::Url::parse("https://example.org/file").unwrap();
    let mut h = reqwest::header::HeaderMap::new();
    h.insert("cookie", "__pus=a; __puus=b".parse().unwrap());
    h.insert("authorization", "Bearer secret".parse().unwrap());
    transfer::redirect_headers(&mut h, &a, &b);
    assert!(h.contains_key("cookie"));
    assert!(!h.contains_key("authorization"));
    transfer::redirect_headers(&mut h, &b, &c);
    assert!(!h.contains_key("cookie"));
    assert!(
        super::api::validate_url(&reqwest::Url::parse("http://example.org/f").unwrap(), false)
            .is_err()
    );
}
#[tokio::test]
async fn opaque_fid_checksum_and_private_checkpoint() {
    let f = fixture(700001).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    let t = terminal(&m, &id).await;
    assert_eq!(t.status, Status::Completed, "{:?}", t.error);
    assert_eq!(t.source.remote_id, FID);
    assert_eq!(
        t.receipt.unwrap().sha256,
        hex::encode(Sha256::digest(&f.state.bytes))
    );
    assert_eq!(
        fs::read(dir.path().join("test.bin")).unwrap(),
        f.state.bytes
    );
    let text = fs::read_to_string(record_path(dir.path(), &id)).unwrap();
    for secret in ["download_url", "http://", "secret=", "cookie"] {
        assert!(!text.contains(secret));
    }
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn empty_file_is_verified_and_published() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert!(f.state.ranges.lock().unwrap().is_empty());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn failure_between_checkpoints_keeps_only_the_synced_prefix() {
    let f = fixture(2_000_000).await;
    f.state.mode.store(20, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    let failed = terminal(&m, &id).await;
    assert_eq!(failed.status, Status::Failed);
    // Ranges 2 and 3 were written but not yet synced: only the first batch is acknowledged,
    // both in the durable record and in what the UI was last told.
    assert_eq!(record(dir.path(), &id).committed, 262144);
    assert_eq!(failed.downloaded_size, 262144);
    let data = dir.path().join(".quark-work").join(&id).join("data.part");
    assert!(fs::metadata(&data).unwrap().len() >= 3 * 262144);
    f.state.mode.store(0, Ordering::SeqCst);
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(
        fs::read(dir.path().join("test.bin")).unwrap(),
        f.state.bytes
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn pause_waits_for_writer_and_resume_keeps_prefix() {
    let f = fixture(2_000_000).await;
    f.state.delay_ms.store(40, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    wait(&m, &id, |t| t.downloaded_size >= 262144).await;
    m.pause(&id).await.unwrap();
    let before = record(dir.path(), &id);
    assert_eq!(before.status, Status::Paused);
    assert!(before.committed > 0 && before.committed < 2_000_000);
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(record(dir.path(), &id).committed, before.committed);
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert!(
        f.state
            .ranges
            .lock()
            .unwrap()
            .iter()
            .filter(|(start, _)| *start == 0)
            .count()
            == 1
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn restart_is_paused_then_explicitly_resumes() {
    let f = fixture(1_000_000).await;
    f.state.delay_ms.store(60, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    wait(&m, &id, |t| t.downloaded_size > 0).await;
    m.shutdown().await.unwrap();
    drop(m);
    let requests = f.state.resolves.load(Ordering::SeqCst);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Paused);
    assert_eq!(requests, f.state.resolves.load(Ordering::SeqCst));
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn queued_task_pause_never_resolves_and_delete_preserves_final() {
    let f = fixture(600000).await;
    f.state.delay_ms.store(70, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let first = m.create(FID.into()).await.unwrap();
    wait(&m, &first, |t| t.status == Status::Downloading).await;
    let second = m.create(FID.into()).await.unwrap();
    m.pause(&second).await.unwrap();
    assert_eq!(m.get(&second).await.unwrap().status, Status::Paused);
    assert_eq!(terminal(&m, &first).await.status, Status::Completed);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 1);
    m.remove(&first).await.unwrap();
    assert_eq!(
        fs::read(dir.path().join("test.bin")).unwrap(),
        f.state.bytes
    );
    assert!(m.get(&first).await.is_err());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn unknown_target_never_overwritten() {
    let f = fixture(1000).await;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("test.bin"), b"keep").unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Failed);
    assert_eq!(fs::read(dir.path().join("test.bin")).unwrap(), b"keep");
    assert!(f.state.ranges.lock().unwrap().is_empty());
    m.shutdown().await.unwrap();
}
async fn rejected(mode: usize, size: usize, expected_committed: u64) {
    let f = fixture(size).await;
    f.state.mode.store(mode, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    let t = terminal(&m, &id).await;
    assert_eq!(t.status, Status::Failed, "mode {mode}");
    assert_eq!(t.downloaded_size, expected_committed, "mode {mode}");
    assert!(!dir.path().join("test.bin").exists());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn incorrect_range_fails_before_commit() {
    rejected(1, 600000, 0).await;
}
#[tokio::test]
async fn missing_crc_cannot_use_api_md5() {
    rejected(2, 600000, 0).await;
}
#[tokio::test]
async fn wrong_content_crc_prevents_publication() {
    rejected(3, 600000, 600000).await;
}
#[tokio::test]
async fn compressed_body_is_rejected() {
    rejected(4, 600000, 0).await;
}
#[tokio::test]
async fn etag_change_cannot_mix_versions() {
    rejected(5, 600000, 262144).await;
}
#[tokio::test]
async fn crc_change_cannot_mix_versions() {
    rejected(6, 600000, 262144).await;
}
#[tokio::test]
async fn ignored_range_cannot_append_full_response() {
    rejected(7, 600000, 0).await;
}
#[tokio::test]
async fn refresh_identity_change_is_rejected() {
    rejected(10, 600000, 262144).await;
}
#[tokio::test]
async fn only_auth_failure_refreshes_and_new_range_limit_applies() {
    let f = fixture(700000).await;
    f.state.mode.store(9, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 2);
    for (start, end) in f.state.ranges.lock().unwrap().iter().skip(2) {
        assert!(end - start + 1 <= 32768);
    }
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn permanent_http_errors_do_not_refresh() {
    for mode in [8, 11] {
        let f = fixture(600000).await;
        f.state.mode.store(mode, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let id = m.create(FID.into()).await.unwrap();
        assert_eq!(terminal(&m, &id).await.status, Status::Failed);
        assert_eq!(f.state.resolves.load(Ordering::SeqCst), 1);
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn auth_refresh_is_bounded() {
    let f = fixture(600000).await;
    f.state.mode.store(13, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Failed);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 3);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn cancellation_interrupts_blocked_api_and_cdn_headers() {
    for mode in [0, 12] {
        let f = fixture(600000).await;
        f.state.mode.store(mode, Ordering::SeqCst);
        if mode == 0 {
            f.state.delay_ms.store(30000, Ordering::SeqCst);
        }
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let id = m.create(FID.into()).await.unwrap();
        if mode == 12 {
            while f.state.resolves.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        } else {
            while f.state.ranges.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        }
        tokio::time::timeout(Duration::from_secs(1), m.pause(&id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m.get(&id).await.unwrap().status, Status::Paused);
        assert_eq!(record(dir.path(), &id).committed, 0);
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn corrupt_metadata_is_preserved_not_reset() {
    let f = fixture(600000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    m.pause(&id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let path = record_path(dir.path(), &id);
    fs::write(&path, b"{broken").unwrap();
    assert!(
        Manager::open(dir.path(), QuarkApi::mock(&f.state.base), ACCOUNT.into())
            .await
            .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), b"{broken");
}
#[tokio::test]
async fn corrupt_prefix_is_not_silently_restarted() {
    let f = fixture(1_000_000).await;
    f.state.delay_ms.store(50, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    wait(&m, &id, |t| t.downloaded_size > 0).await;
    m.pause(&id).await.unwrap();
    let before = record(dir.path(), &id).committed;
    let path = dir.path().join(".quark-work").join(&id).join("data.part");
    let mut data = fs::read(&path).unwrap();
    data[0] ^= 1;
    fs::write(path, &data).unwrap();
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Failed);
    assert_eq!(record(dir.path(), &id).committed, before);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn account_namespace_and_process_lock_are_enforced() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    assert!(
        Manager::open(dir.path(), QuarkApi::mock(&f.state.base), ACCOUNT.into())
            .await
            .is_err()
    );
    let id = m.create(FID.into()).await.unwrap();
    terminal(&m, &id).await;
    m.shutdown().await.unwrap();
    drop(m);
    assert!(Manager::open(
        dir.path(),
        QuarkApi::mock(&f.state.base),
        "quark:other".into()
    )
    .await
    .is_err());
}
#[tokio::test]
async fn publication_recovers_before_and_after_link_without_network() {
    for linked in [false, true] {
        let f = fixture(10000).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let id = m.create(FID.into()).await.unwrap();
        m.pause(&id).await.unwrap();
        m.shutdown().await.unwrap();
        drop(m);
        let store = Store::open(dir.path()).unwrap();
        let mut r = store.load(&id, ACCOUNT).unwrap();
        let cancel = CancellationToken::new();
        let emit = |t: super::model::TaskView| {
            if t.receipt.is_some() && t.status != Status::Completed {
                cancel.cancel();
            }
        };
        assert!(matches!(
            transfer::run(
                &store,
                &QuarkApi::mock(&f.state.base),
                &mut r,
                &cancel,
                &emit
            )
            .await,
            Err(Error::Cancelled)
        ));
        assert!(r.receipt.is_some());
        assert!(!dir.path().join("test.bin").exists());
        if linked {
            fs::hard_link(store.data_path(&id), dir.path().join("test.bin")).unwrap();
            storage::sync_dir(dir.path()).unwrap();
        }
        drop(store);
        let requests = f.state.resolves.load(Ordering::SeqCst);
        let m = manager(dir.path(), &f).await;
        assert_eq!(m.get(&id).await.unwrap().status, Status::Completed);
        assert_eq!(requests, f.state.resolves.load(Ordering::SeqCst));
        m.shutdown().await.unwrap();
    }
}
async fn verification_finished(m: &Manager) -> super::verification::VerificationView {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v = m.verification().await.unwrap();
            if v.state != super::verification::VerificationState::Running {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn restart_checks_completed_files_quickly_and_verification_rehashes_them() {
    let f = fixture(10000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    m.shutdown().await.unwrap();
    drop(m);
    // An in-place edit keeping the length: same inode, same size.
    let path = dir.path().join("test.bin");
    let original = fs::read(&path).unwrap();
    let mut data = original.clone();
    data[0] ^= 1;
    fs::write(&path, data).unwrap();
    let m = manager(dir.path(), &f).await;
    // Startup only checks metadata, so it does not notice (and rereads nothing).
    assert_eq!(m.get(&id).await.unwrap().status, Status::Completed);
    // The on-demand verification rehashes and marks the file failed.
    let started = m.start_verification().await.unwrap();
    assert_eq!(started.total, 1);
    let done = verification_finished(&m).await;
    assert_eq!(done.state, super::verification::VerificationState::Done);
    assert_eq!((done.checked, done.failed, done.unsaved), (1, 1, 0));
    assert_eq!(done.failures, vec!["test.bin".to_string()]);
    let task = m.get(&id).await.unwrap();
    assert_eq!(task.status, Status::Failed);
    let error = task.error.unwrap();
    assert!(error.contains("mismatch"), "{error}");
    assert_eq!(record(dir.path(), &id).status, Status::Failed);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 1);
    // The changed file may hold the user's edits: a retry never deletes it.
    m.resume(&id).await.unwrap();
    let task = terminal(&m, &id).await;
    assert_eq!(task.status, Status::Failed);
    assert!(task.error.unwrap().contains("not this task's publication"));
    assert_ne!(fs::read(&path).unwrap(), original);
    // Once it is moved away, the file is downloaded again.
    fs::remove_file(&path).unwrap();
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 2);
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Completed);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn restart_fails_removed_or_replaced_completed_files_and_retry_downloads_again() {
    let f = fixture(10000).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.bin");
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    let original = fs::read(&path).unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    fs::remove_file(&path).unwrap();
    let m = manager(dir.path(), &f).await;
    let task = m.get(&id).await.unwrap();
    assert_eq!(task.status, Status::Failed);
    assert!(task.error.unwrap().contains("completed target is missing"));
    m.shutdown().await.unwrap();
    drop(m);
    // Another restart neither rereads nor brings back a file the user deleted.
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Failed);
    assert!(!path.exists());
    // The download data was dropped at publication, so a retry downloads the file again.
    let part = dir.path().join(".quark-work").join(&id).join("data.part");
    assert!(!part.exists());
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 2);
    m.shutdown().await.unwrap();
    drop(m);
    // Someone else's file in its place is not this task's publication.
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"other").unwrap();
    let m = manager(dir.path(), &f).await;
    let task = m.get(&id).await.unwrap();
    assert_eq!(task.status, Status::Failed);
    assert!(task.error.unwrap().contains("length differs"));
    // A retry never touches someone else's file.
    m.resume(&id).await.unwrap();
    let task = terminal(&m, &id).await;
    assert_eq!(task.status, Status::Failed);
    assert!(task.error.unwrap().contains("not this task's publication"));
    assert_eq!(fs::read(&path).unwrap(), b"other");
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 2);
    // A copy restored with the original content is accepted without downloading.
    fs::write(&path, &original).unwrap();
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 2);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn restart_drops_download_data_left_by_a_crash_or_an_older_version() {
    let f = fixture(10000).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.bin");
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    let original = fs::read(&path).unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let part = dir.path().join(".quark-work").join(&id).join("data.part");
    fs::hard_link(&path, &part).unwrap();
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Completed);
    assert!(!part.exists());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(f.state.resolves.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn verification_runs_once_at_a_time_can_be_cancelled_and_skips_removed_tasks() {
    let f = fixture(10000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    assert!(m.verification().await.is_none());
    assert!(matches!(
        m.cancel_verification().await,
        Err(Error::NotFound)
    ));
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    // Hold every local-reread permit so the run waits before its first file.
    let held = m.verify.clone().acquire_owned().await.unwrap();
    assert_eq!(m.start_verification().await.unwrap().total, 1);
    assert!(matches!(
        m.start_verification().await,
        Err(Error::Conflict(_))
    ));
    m.cancel_verification().await.unwrap();
    let cancelled = verification_finished(&m).await;
    assert_eq!(
        cancelled.state,
        super::verification::VerificationState::Cancelled
    );
    assert_eq!(cancelled.checked, 0);
    // A task removed while the run waits is skipped, not reported as damaged.
    m.start_verification().await.unwrap();
    m.remove(&id).await.unwrap();
    drop(held);
    let done = verification_finished(&m).await;
    assert_eq!(done.state, super::verification::VerificationState::Done);
    assert_eq!((done.total, done.checked, done.failed), (1, 1, 0));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn private_sessions_and_legacy_records_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    fs::write(&session, b"{}").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&session, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(QuarkApi::load(session).is_err());
    let store = Store::open(dir.path()).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    fs::create_dir(store.task_dir(&id)).unwrap();
    fs::write(
        store.task_dir(&id).join("task.json"),
        br#"{"fs_id":123,"owner_uid":456}"#,
    )
    .unwrap();
    assert!(store.load_all(ACCOUNT).is_err());
}
#[tokio::test]
async fn http_routes_keep_web_auth_and_reject_legacy_dto() {
    let f = fixture(1000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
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
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().nest("/api/v1", super::routes::router(m.clone(), auth).await);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = reqwest::Client::new();
    assert_eq!(
        c.get(format!("{base}/api/v1/downloads"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    assert_eq!(
        c.get(format!("{base}/api/v1/downloads?access_token={token}"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    let response = c
        .post(format!("{base}/api/v1/downloads"))
        .bearer_auth(&token)
        .json(&json!({"fs_id":123,"remote_id":FID}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 422);
    let response = c
        .post(format!("{base}/api/v1/downloads"))
        .bearer_auth(&token)
        .json(&json!({"remote_id":FID}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let id = response.json::<Value>().await.unwrap()["data"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(
        c.post(format!("{base}/api/v1/uploads"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );
    {
        use futures::StreamExt;
        let url = base.replacen("http:", "ws:", 1);
        assert!(tokio_tungstenite::connect_async(format!("{url}/api/v1/ws"))
            .await
            .is_err());
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("{url}/api/v1/ws?access_token={token}"))
                .await
                .unwrap();
        let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        let snapshot: Value = serde_json::from_str(&message).unwrap();
        assert_eq!(snapshot["version"], 1);
        assert_eq!(snapshot["type"], "quark_snapshot");
        assert_eq!(snapshot["tasks"][0]["source"]["remote_id"], FID);
        assert!(!message.contains("cookie"));
        m.shutdown().await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap();
    }
    server.abort();
    m.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "subprocess harness"]
async fn subprocess_worker() {
    let Ok(root) = std::env::var("QUARK_TEST_CHILD_ROOT") else {
        return;
    };
    let api = QuarkApi::mock(&std::env::var("QUARK_TEST_CHILD_API").unwrap());
    let m = Manager::open(Path::new(&root), api, ACCOUNT.into())
        .await
        .unwrap();
    m.create(FID.into()).await.unwrap();
    std::future::pending::<()>().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_releases_ownership_and_recovers_only_durable_prefix() {
    let f = fixture(2_000_000).await;
    f.state.delay_ms.store(70, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "quark::tests::subprocess_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("QUARK_TEST_CHILD_ROOT", dir.path())
            .env("QUARK_TEST_CHILD_API", &f.state.base)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let (id, committed) = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(entries) = fs::read_dir(dir.path().join(".quark-work")) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if uuid::Uuid::parse_str(&name).is_err() {
                        continue;
                    }
                    if let Ok(bytes) = fs::read(entry.path().join("task.json")) {
                        if let Ok(r) = serde_json::from_slice::<Record>(&bytes) {
                            if r.committed > 0 {
                                return (r.id, r.committed);
                            }
                        }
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
    let m = manager(dir.path(), &f).await;
    let t = m.get(&id).await.unwrap();
    assert_eq!(t.status, Status::Paused);
    assert!(t.downloaded_size >= committed);
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn incorrect_length_fails_before_commit() {
    rejected(15, 600000, 0).await;
}
#[tokio::test]
async fn numeric_api_fid_is_rejected() {
    rejected(17, 600000, 0).await;
}
#[tokio::test]
async fn cookie_rotation_is_saved_before_the_next_api_request() {
    let f = fixture(1000).await;
    f.state.mode.store(14, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let raw = json!({"api_base":f.state.base,"cookie":"__pus=test; secret=private","params":{}});
    storage::atomic_json(&path, &raw).unwrap();
    let api = QuarkApi::new(raw, Some(path.clone()), true).unwrap();
    let cancel = CancellationToken::new();
    api.resolve(FID, &cancel).await.unwrap();
    let persisted: Value = serde_json::from_slice(&storage::read_private(&path).unwrap()).unwrap();
    assert!(persisted["cookie"]
        .as_str()
        .unwrap()
        .contains("__puus=rotated"));
    api.resolve(FID, &cancel).await.unwrap();
}
#[tokio::test]
async fn session_file_has_one_owner_across_different_download_roots() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    storage::atomic_json(&path, &json!({"cookie":"__pus=test"})).unwrap();
    let api = QuarkApi::load(path.clone()).unwrap();
    assert!(QuarkApi::load(path.clone()).is_err());
    drop(api);
    QuarkApi::load(path).unwrap();
}
#[tokio::test]
async fn state_save_failure_never_acknowledges_unsaved_bytes() {
    let f = fixture(600000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    m.pause(&id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let store = Store::open(dir.path()).unwrap();
    let mut r = store.load(&id, ACCOUNT).unwrap();
    let emit = |t: super::model::TaskView| {
        if t.received_bytes > 0 && t.downloaded_size == 0 {
            store.fail_next_save();
        }
    };
    let result = transfer::run(
        &store,
        &QuarkApi::mock(&f.state.base),
        &mut r,
        &CancellationToken::new(),
        &emit,
    )
    .await;
    assert!(matches!(result, Err(Error::Storage)));
    assert_eq!(r.committed, 0);
    assert_eq!(store.load(&id, ACCOUNT).unwrap().committed, 0);
    assert!(fs::metadata(store.data_path(&id)).unwrap().len() > 0);
    assert!(!dir.path().join("test.bin").exists());
    transfer::run(
        &store,
        &QuarkApi::mock(&f.state.base),
        &mut r,
        &CancellationToken::new(),
        &|_| {},
    )
    .await
    .unwrap();
    assert_eq!(r.status, Status::Completed);
}
#[tokio::test]
async fn snapshots_and_heartbeats_do_not_write_checkpoint_files() {
    let f = fixture(1000).await;
    f.state.mode.store(12, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    while f.state.resolves.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let path = record_path(dir.path(), &id);
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    for _ in 0..10 {
        m.list().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), before);
    m.shutdown().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn symlink_targets_and_workspace_are_rejected_without_removal() {
    use std::os::unix::fs::symlink;
    let f = fixture(1000).await;
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    symlink(other.path(), dir.path().join(".quark-work")).unwrap();
    assert!(Store::open(dir.path()).is_err());
    fs::remove_file(dir.path().join(".quark-work")).unwrap();
    symlink(other.path().join("missing"), dir.path().join("test.bin")).unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Failed);
    assert!(fs::symlink_metadata(dir.path().join("test.bin"))
        .unwrap()
        .file_type()
        .is_symlink());
    m.shutdown().await.unwrap();
}
#[tokio::test]
#[ignore = "manual browser harness"]
async fn browser_fixture() {
    let Ok(info) = std::env::var("QUARK_UI_INFO") else {
        return;
    };
    let f = fixture(8 * 1024 * 1024).await;
    f.state.delay_ms.store(250, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let frontend = PathBuf::from(std::env::var("QUARK_UI_DIST").unwrap());
    let app = Router::new()
        .nest(
            "/api/v1",
            super::routes::router(m.clone(), auth.clone()).await,
        )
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
        json!({"port":listener.local_addr().unwrap().port(),"root":dir.path()}).to_string(),
    )
    .unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[tokio::test]
async fn explicitly_paused_publication_stays_paused_after_restart() {
    let f = fixture(10000).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create(FID.into()).await.unwrap();
    m.pause(&id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let store = Store::open(dir.path()).unwrap();
    let mut r = store.load(&id, ACCOUNT).unwrap();
    let cancel = CancellationToken::new();
    let emit = |t: super::model::TaskView| {
        if t.receipt.is_some() {
            cancel.cancel();
        }
    };
    assert!(matches!(
        transfer::run(
            &store,
            &QuarkApi::mock(&f.state.base),
            &mut r,
            &cancel,
            &emit
        )
        .await,
        Err(Error::Cancelled)
    ));
    r.status = Status::Paused;
    store.save(&r).unwrap();
    drop(store);
    let requests = f.state.resolves.load(Ordering::SeqCst);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Paused);
    assert!(!dir.path().join("test.bin").exists());
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(requests, f.state.resolves.load(Ordering::SeqCst));
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_download_keeps_the_desktop_context_even_with_saved_browser_headers() {
    let f = fixture(1000).await;
    for download in [json!({}), json!({"User-Agent":"download-agent"})] {
        let api=QuarkApi::new(json!({"api_base":f.state.base,"headers":{"User-Agent":"api-agent"},"download_headers":download}),None,true).unwrap();
        let ticket = api.resolve(FID, &CancellationToken::new()).await.unwrap();
        assert_eq!(
            ticket.headers.get("user-agent").unwrap(),
            super::api::DESKTOP_UA
        );
    }
}
#[tokio::test]
async fn provider_http_error_keeps_its_code_without_exposing_the_response() {
    let f = fixture(1000).await;
    f.state.mode.store(18, Ordering::SeqCst);
    let error = QuarkApi::mock(&f.state.base)
        .resolve(FID, &CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert!(matches!(error, Error::Api(23018)));
    assert!(!error.to_string().contains("private"));
    assert!(f.state.ranges.lock().unwrap().is_empty());
    f.state.mode.store(19, Ordering::SeqCst);
    assert!(matches!(
        QuarkApi::mock(&f.state.base)
            .resolve(FID, &CancellationToken::new())
            .await,
        Err(Error::Http(502))
    ));
}
#[tokio::test]
async fn parallel_download_restart_rechecks_and_keeps_only_the_durable_prefix() {
    let f = fixture(3_000_003).await;
    f.state.delay_ms.store(60, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = Manager::open_with_workers(
        dir.path(),
        QuarkApi::mock(&f.state.base),
        ACCOUNT.into(),
        1,
        5,
    )
    .await
    .unwrap();
    let id = m.create(FID.into()).await.unwrap();
    wait(&m, &id, |t| t.downloaded_size >= 5 * 262144).await;
    m.pause(&id).await.unwrap();
    let before = record(dir.path(), &id);
    assert!(before.committed > 0 && before.committed < before.identity.as_ref().unwrap().size);
    let part = dir.path().join(".quark-work").join(&id).join("data.part");
    assert_eq!(fs::metadata(&part).unwrap().len(), before.committed);
    assert!(!dir.path().join("test.bin").exists());
    m.shutdown().await.unwrap();
    drop(m);
    let requests = f.state.ranges.lock().unwrap().len();
    let m = Manager::open_with_workers(
        dir.path(),
        QuarkApi::mock(&f.state.base),
        ACCOUNT.into(),
        1,
        5,
    )
    .await
    .unwrap();
    assert_eq!(m.get(&id).await.unwrap().downloaded_size, before.committed);
    m.resume(&id).await.unwrap();
    let completed = terminal(&m, &id).await;
    assert_eq!(completed.status, Status::Completed, "{:?}", completed.error);
    assert_eq!(
        fs::read(dir.path().join("test.bin")).unwrap(),
        f.state.bytes
    );
    assert_eq!(
        completed.receipt.unwrap().sha256,
        hex::encode(Sha256::digest(&f.state.bytes))
    );
    assert!(f.state.ranges.lock().unwrap()[requests..]
        .iter()
        .all(|(start, _)| *start >= before.committed));
    m.shutdown().await.unwrap();
}
