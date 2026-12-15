//! Server-side directory scan (`scan.rs`, `plan::plan_from_scan`) and the large-group paths:
//! background scan jobs, batched ledgers, paged group children and slim live snapshots.
use super::{
    api::QuarkApi,
    groups::{visible_tasks, ScanState, StatusFilter},
    manager::Manager,
    model::Status,
    plan::DirectorySource,
    transfer::Crc64,
};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const SIZE: usize = 4099;
// Scan modes.
const NORMAL: usize = 0;
const REJECTED: usize = 1; // the scan API answers a non-zero code
const FAILED: usize = 2; // the scan task ends with status 3
const OUTSIDE: usize = 3; // an entry's ID chain does not start at the selected directory
const TWO_PATHS: usize = 4; // one directory ID under two names
const REPEATED: usize = 5; // the same file twice
const FOREIGN_HOST: usize = 6; // a batch URL off Quark storage
const TOO_MANY: usize = 7; // 6 x 1000 files, never finishing
const ENDLESS: usize = 8; // never finishes
const MANY: usize = 9; // 40 files in one directory, for queue/batch tests
const MIDWAY: usize = 11; // fails after publishing its first batch
const LARGE: usize = 10;
const FLAKY: usize = 13; // f2's body fails twice with 503, then succeeds
const BROKEN: usize = 14; // f2's body always fails with 503
const MISSING: usize = 15; // f2's body is 404
const FLAKY_MID: usize = 16; // 1 KiB ranges; f2's second range fails once
const WIDE: usize = 12; // scan rejected; listing fallback over 20 sibling directories
                        // 5000 files in 50 directories, 5 batches

struct Mock {
    base: String,
    mode: usize,
    creates: AtomicUsize,
    lists_fetched: AtomicUsize,
    sort_calls: Mutex<HashMap<String, usize>>,
    list_cookie: Mutex<Option<String>>,
    names: Mutex<HashMap<String, String>>,
    delay: AtomicUsize,
    listing_active: AtomicUsize,
    listing_peak: AtomicUsize,
    listing_seq: AtomicUsize,
    body_hits: Mutex<HashMap<String, usize>>,
}
struct Fixture {
    m: Arc<Mock>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
fn bytes(fid: &str) -> Vec<u8> {
    vec![fid.bytes().last().unwrap(); SIZE]
}
/// A scan entry for file `fid` named `name`, inside the chain `dirs` of (fid, name) below root.
fn entry(fid: &str, name: &str, dirs: &[(&str, &str)]) -> Value {
    let mut path = String::from("/Collection/");
    let mut ids = String::from("/root/");
    for (id, dir) in dirs {
        path.push_str(dir);
        path.push('/');
        ids.push_str(id);
        ids.push('/');
    }
    let pdir = dirs.last().map(|d| d.0).unwrap_or("root");
    json!({"fid":fid,"file_name":name,"pdir_fid":pdir,"file_type":1,"size":SIZE,
           "md5":"AAAAAAAAAAAAAAAAAAAAAA==","relative_path":path,"relative_path_fid":ids,
           "relative_path_file_list":[],"file_name_py":name})
}
fn batches(mode: usize) -> Vec<Vec<Value>> {
    match mode {
        OUTSIDE => {
            let mut e = entry("f1", "a.bin", &[]);
            e["relative_path_fid"] = json!("/elsewhere/");
            e["pdir_fid"] = json!("elsewhere");
            vec![vec![e]]
        }
        TWO_PATHS => vec![vec![
            entry("f1", "a.bin", &[("d1", "one")]),
            entry("f2", "b.bin", &[("d1", "two")]),
        ]],
        REPEATED => vec![vec![entry("f1", "a.bin", &[]), entry("f1", "b.bin", &[])]],
        TOO_MANY => (0..6)
            .map(|b| {
                (0..1000)
                    .map(|n| entry(&format!("f{b}x{n}"), &format!("{b}-{n}.bin"), &[]))
                    .collect()
            })
            .collect(),
        LARGE => (0..5)
            .map(|b| {
                (0..1000)
                    .map(|n| {
                        let d = (b * 1000 + n) % 50;
                        let (id, name) = (format!("dir{d}"), format!("folder-{d}"));
                        entry(
                            &format!("L{b}x{n}"),
                            &format!("{b}-{n}.bin"),
                            &[(&id, &name)],
                        )
                    })
                    .collect()
            })
            .collect(),
        MANY => vec![(0..40)
            .map(|n| {
                entry(
                    &format!("m{n:02}"),
                    &format!("m{n:02}.bin"),
                    &[("dm", "many")],
                )
            })
            .collect()],
        _ => vec![
            vec![
                entry("f1", "a.bin", &[]),
                entry("f2", "b.bin", &[("d1", "nested")]),
            ],
            vec![entry("f3", "c.bin", &[("d2", "deep"), ("d3", "x")])],
        ],
    }
}
async fn fixture(mode: usize) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut names = HashMap::new();
    for batch in batches(mode) {
        for e in batch {
            names.insert(
                e["fid"].as_str().unwrap().to_owned(),
                e["file_name"].as_str().unwrap().to_owned(),
            );
        }
    }
    let m = Arc::new(Mock {
        base,
        mode,
        creates: AtomicUsize::new(0),
        lists_fetched: AtomicUsize::new(0),
        sort_calls: Mutex::new(HashMap::new()),
        list_cookie: Mutex::new(None),
        names: Mutex::new(names),
        delay: AtomicUsize::new(0),
        listing_active: AtomicUsize::new(0),
        listing_peak: AtomicUsize::new(0),
        listing_seq: AtomicUsize::new(0),
        body_hits: Mutex::new(HashMap::new()),
    });
    let app = Router::new()
        .route("/1/clouddrive/file/sort", get(sort))
        .route("/1/clouddrive/download/list", post(create_scan))
        .route("/1/clouddrive/task", get(task))
        .route("/scanlist/:n", get(scan_list))
        .route("/1/clouddrive/file/download", post(resolve))
        .route("/body/:fid", get(body))
        .with_state(m.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { m, server }
}
async fn sort(State(m): State<Arc<Mock>>, Query(q): Query<HashMap<String, String>>) -> Response {
    let parent = q["pdir_fid"].clone();
    *m.sort_calls
        .lock()
        .unwrap()
        .entry(parent.clone())
        .or_default() += 1;
    if m.mode == WIDE {
        let active = m.listing_active.fetch_add(1, Ordering::SeqCst) + 1;
        m.listing_peak.fetch_max(active, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(40)).await;
        m.listing_active.fetch_sub(1, Ordering::SeqCst);
        let items: Vec<Value> = match parent.as_str() {
            "0" => vec![json!({"fid":"root","file_name":"Collection","dir":true})],
            "root" => (0..20)
                .map(|n| json!({"fid":format!("w{n}"),"file_name":format!("dir{n}"),"dir":true}))
                .collect(),
            dir => {
                vec![json!({"fid":format!("f{dir}"),"file_name":"f.bin","dir":false,"size":SIZE})]
            }
        };
        let seq = m.listing_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut response = Json(json!({"code":0,"data":{"list":items}})).into_response();
        response.headers_mut().insert(
            "set-cookie",
            format!("__puus=rot{seq}; Path=/").parse().unwrap(),
        );
        return response;
    }
    let items = match parent.as_str() {
        "0" => vec![json!({"fid":"root","file_name":"Collection","dir":true})],
        // Only used by the listing fallback.
        "root" => vec![
            json!({"fid":"f1","file_name":"a.bin","dir":false,"size":SIZE}),
            json!({"fid":"e1","file_name":"empty","dir":true}),
        ],
        _ => vec![],
    };
    Json(json!({"code":0,"data":{"list":items}})).into_response()
}
async fn create_scan(State(m): State<Arc<Mock>>, Json(req): Json<Value>) -> Json<Value> {
    m.creates.fetch_add(1, Ordering::SeqCst);
    assert_eq!(req["include_fids"], json!(["root"]));
    assert_eq!(req["scene"], "mobile_cloudlist");
    if m.mode == REJECTED || m.mode == WIDE {
        return Json(json!({"code":41001,"message":"not allowed"}));
    }
    Json(json!({"code":0,"data":{"task_id":"scan-task"}}))
}
async fn task(State(m): State<Arc<Mock>>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(q["task_id"], "scan-task");
    let retry: usize = q["retry_index"].parse().unwrap();
    let total = batches(m.mode).len();
    // Batch i is published at poll i; the task finishes one poll after the last batch.
    let published = (retry + 1).min(total);
    let status = match m.mode {
        FAILED => 3,
        MIDWAY if retry >= 1 => 3,
        TOO_MANY | ENDLESS => 1,
        _ if retry >= total => 2,
        _ => 1,
    };
    let urls: Vec<String> = (0..published)
        .map(|i| {
            if m.mode == FOREIGN_HOST {
                format!("https://storage.example.com/list/{i}")
            } else {
                format!("{}/scanlist/{i}", m.base)
            }
        })
        .collect();
    Json(json!({"code":0,"data":{"status":status,"task_id":"scan-task","download_url_list":urls}}))
}
async fn scan_list(
    State(m): State<Arc<Mock>>,
    Path(n): Path<usize>,
    headers: HeaderMap,
) -> Json<Value> {
    m.lists_fetched.fetch_add(1, Ordering::SeqCst);
    *m.list_cookie.lock().unwrap() = headers
        .get("cookie")
        .map(|v| v.to_str().unwrap().to_owned());
    Json(Value::Array(batches(m.mode)[n].clone()))
}
async fn resolve(State(m): State<Arc<Mock>>, Json(req): Json<Value>) -> Json<Value> {
    let delay = m.delay.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }
    let names = m.names.lock().unwrap();
    let data: Vec<Value> = req["fids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let fid = f.as_str().unwrap();
            json!({"fid":fid,"file_name":names[fid],"size":SIZE,
                   "md5":"ffffffffffffffffffffffffffffffff","range_size":if m.mode == FLAKY_MID { 1024 } else { 262144 },
                   "download_url":format!("{}/body/{fid}",m.base)})
        })
        .collect();
    Json(json!({"code":0,"data":data}))
}
async fn body(State(m): State<Arc<Mock>>, Path(fid): Path<String>, headers: HeaderMap) -> Response {
    let hits = {
        let mut all = m.body_hits.lock().unwrap();
        let hits = all.entry(fid.clone()).or_default();
        *hits += 1;
        *hits
    };
    if fid == "f2" {
        let failing = match m.mode {
            FLAKY => hits <= 2,
            FLAKY_MID => hits == 2,
            BROKEN => true,
            _ => false,
        };
        if failing {
            return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if m.mode == MISSING {
            return axum::http::StatusCode::NOT_FOUND.into_response();
        }
    }
    let range = headers
        .get("range")
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("bytes=")
        .unwrap();
    let (start, end) = range.split_once('-').unwrap();
    let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
    let data = bytes(&fid);
    let mut crc = Crc64::default();
    crc.update(&data);
    Response::builder()
        .status(206)
        .header(
            "content-range",
            format!("bytes {start}-{end}/{}", data.len()),
        )
        .header("etag", "\"scan-v1\"")
        .header("x-oss-hash-crc64ecma", crc.value().to_string())
        .body(Body::from(data[start..=end].to_vec()))
        .unwrap()
        .into_response()
}
fn source() -> DirectorySource {
    DirectorySource::Personal {
        parent_id: "0".into(),
        remote_id: "root".into(),
    }
}
async fn manager(root: &std::path::Path, f: &Fixture) -> Arc<Manager> {
    Manager::open(root, QuarkApi::mock(&f.m.base), "quark:scan".into())
        .await
        .unwrap()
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
async fn job_state(m: &Manager, id: &str, state: ScanState) -> super::groups::ScanJobView {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let job = m.scan_job(id).await.unwrap();
            if job.state == state {
                return job;
            }
            assert_eq!(job.state, ScanState::Scanning, "{:?}", job.error);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn scan_plans_nested_files_from_batches_without_listing_the_tree() {
    let f = fixture(NORMAL).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.root_name, "Collection");
    assert_eq!(plan.directories, vec!["deep", "nested", "deep/x"]);
    let paths: Vec<_> = plan.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.bin", "deep/x/c.bin", "nested/b.bin"]);
    // The scan's MD5 is not the download API's identity hash.
    assert!(plan.files.iter().all(|f| f.api_md5.is_none()));
    assert_eq!(f.m.creates.load(Ordering::SeqCst), 1);
    assert_eq!(f.m.lists_fetched.load(Ordering::SeqCst), 2);
    // Only the parent is listed (to confirm the selection); the tree itself is not walked.
    let calls = f.m.sort_calls.lock().unwrap().clone();
    assert_eq!(calls.get("0"), Some(&1));
    assert_eq!(calls.get("root"), None);
    // Batches are on loopback here; only the rotating session cookie is ever forwarded.
    assert_eq!(
        f.m.list_cookie.lock().unwrap().as_deref(),
        Some("__pus=test")
    );
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn unavailable_scan_falls_back_to_listing() {
    for mode in [REJECTED, FAILED] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let plan = m.preview_directory(source()).await.unwrap();
        // The listing keeps empty directories, which the scan cannot report.
        assert_eq!(plan.directories, vec!["empty"]);
        assert_eq!(plan.files.len(), 1);
        let calls = f.m.sort_calls.lock().unwrap().clone();
        assert_eq!(calls.get("0"), Some(&1), "mode {mode}: parent listed once");
        assert_eq!(calls.get("root"), Some(&1));
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_scan_failing_midway_is_an_error_not_a_fallback() {
    let f = fixture(MIDWAY).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let err = m.preview_directory(source()).await.unwrap_err();
    assert_eq!(err.to_string(), "protocol: directory scan failed");
    assert_eq!(f.m.lists_fetched.load(Ordering::SeqCst), 1);
    assert_eq!(f.m.sort_calls.lock().unwrap().get("root"), None);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn listing_walk_lists_sibling_directories_concurrently_and_keeps_rotated_cookies() {
    let f = fixture(WIDE).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.files.len(), 20);
    assert_eq!(plan.directories.len(), 20);
    let peak = f.m.listing_peak.load(Ordering::SeqCst);
    assert!(
        (2..=super::plan::LIST_CONCURRENCY).contains(&peak),
        "peak {peak}"
    );
    // Every listing rotated __puus; the session holds one of them, never the original.
    let cookie = m.api.session.lock().await.config.cookie.clone();
    assert!(cookie.contains("__puus=rot"), "{cookie}");
    assert!(cookie.contains("__pus=test"), "{cookie}");
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_scans_are_rejected_before_any_task_exists() {
    for mode in [OUTSIDE, TWO_PATHS, REPEATED, FOREIGN_HOST] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let err = m.preview_directory(source()).await.unwrap_err();
        assert!(
            matches!(err, super::Error::Protocol(_)),
            "mode {mode}: {err}"
        );
        assert!(m.list().await.is_empty());
        assert!(!dir.path().join("Collection").exists());
        if mode == FOREIGN_HOST {
            assert_eq!(f.m.lists_fetched.load(Ordering::SeqCst), 0);
        }
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn scan_stops_as_soon_as_the_file_limit_is_exceeded() {
    let f = fixture(TOO_MANY).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let err = m.preview_directory(source()).await.unwrap_err();
    assert!(err.to_string().contains("5000-file limit"), "{err}");
    // The scan never finishes; the limit ends it after the sixth batch.
    assert_eq!(f.m.lists_fetched.load(Ordering::SeqCst), 6);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn scan_job_reports_progress_then_its_plan_downloads() {
    let f = fixture(NORMAL).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.start_scan(source()).await.unwrap();
    let job = job_state(&m, &id, ScanState::Ready).await;
    assert_eq!(job.files, 3);
    assert_eq!(job.lists, 2);
    let summary = job.plan.unwrap();
    assert_eq!(
        (
            summary.total_files,
            summary.total_directories,
            summary.total_bytes
        ),
        (3, 3, 3 * SIZE as u64)
    );
    assert_eq!(summary.root_name, "Collection");
    let group = m.create_group(&summary.plan_id).await.unwrap();
    wait(&m, |tasks| {
        tasks.len() == 3 && tasks.iter().all(|t| t.status == Status::Completed)
    })
    .await;
    assert_eq!(
        fs::read(dir.path().join("Collection/deep/x/c.bin")).unwrap(),
        bytes("f3")
    );
    // Children are paged in plan order; completed ones leave the live snapshot.
    let page = m
        .group_tasks(&group, StatusFilter::Completed, 1, 1)
        .await
        .unwrap();
    assert_eq!((page.total, page.items.len()), (3, 1));
    assert_eq!(
        page.items[0].group.as_ref().unwrap().path,
        "Collection/deep/x/c.bin"
    );
    assert!(visible_tasks(m.list().await).is_empty());
    // Statuses the live snapshot omits are paged across groups and standalone tasks.
    let all_done = m.task_page(StatusFilter::Completed, 0, 2).await.unwrap();
    assert_eq!((all_done.total, all_done.items.len()), (3, 2));
    assert_eq!(
        all_done.items[0].group.as_ref().unwrap().path,
        "Collection/a.bin"
    );
    assert_eq!(
        m.task_page(StatusFilter::Paused, 0, 100)
            .await
            .unwrap()
            .total,
        0
    );
    let summary = &m.list_groups().await[0];
    assert_eq!((summary.total_files, summary.completed_files), (3, 3));
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn scan_jobs_run_one_at_a_time_and_can_be_cancelled() {
    let f = fixture(ENDLESS).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.start_scan(source()).await.unwrap();
    assert!(matches!(
        m.start_scan(source()).await,
        Err(super::Error::Conflict(_))
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while m.scan_job(&id).await.unwrap().files == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    m.cancel_scan(&id).await.unwrap();
    let job = job_state(&m, &id, ScanState::Cancelled).await;
    assert!(job.plan.is_none());
    // A finished job no longer blocks the next scan.
    let next = m.start_scan(source()).await.unwrap();
    m.cancel_scan(&next).await.unwrap();
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn queued_children_pause_durably_in_one_batch_and_resume() {
    let f = fixture(MANY).await;
    f.m.delay.store(30, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.files.len(), 40);
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| {
        tasks.iter().any(|t| t.status == Status::Downloading)
    })
    .await;
    m.pause_group(&plan.id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    let tasks = m.list().await;
    assert_eq!(tasks.len(), 40);
    assert!(tasks
        .iter()
        .all(|t| matches!(t.status, Status::Paused | Status::Completed)));
    let paused = m
        .group_tasks(&plan.id, StatusFilter::Paused, 0, 200)
        .await
        .unwrap();
    assert!(paused.total > 0);
    // Live snapshots carry neither paused nor completed children.
    assert!(visible_tasks(tasks).is_empty());
    f.m.delay.store(0, Ordering::SeqCst);
    m.resume_group(&plan.id, false).await.unwrap();
    wait(&m, |tasks| {
        tasks.iter().all(|t| t.status == Status::Completed)
    })
    .await;
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn pause_persists_queued_children_without_restart() {
    let f = fixture(MANY).await;
    f.m.delay.store(30, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| {
        tasks.iter().any(|t| t.status == Status::Downloading)
    })
    .await;
    m.pause_group(&plan.id).await.unwrap();
    for file in &plan.files {
        let record = m.store.load(&file.task_id, "quark:scan").unwrap();
        assert!(
            matches!(record.status, Status::Paused | Status::Completed),
            "{:?}",
            record.status
        );
    }
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn scan_routes_confirm_page_and_slim_the_task_list() {
    let f = fixture(NORMAL).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(&dir.path().join("downloads"), &f).await;
    let pool = super::accounts::AccountPool::open(m.clone(), &dir.path().join("accounts"))
        .await
        .unwrap();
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
    let app = super::routes::pool_router(pool.clone(), auth);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    let call = |method: reqwest::Method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(&token)
            .header("x-quark-account", "default")
    };
    let started: Value = call(reqwest::Method::POST, "/download-groups/scans")
        .json(&source())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job = started["data"].as_str().unwrap().to_owned();
    let ready = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let view: Value = call(
                reqwest::Method::GET,
                &format!("/download-groups/scans/{job}"),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
            if view["data"]["state"] == "ready" {
                return view["data"].clone();
            }
            assert_eq!(view["data"]["state"], "scanning");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(ready["plan"]["total_files"], 3);
    let created: Value = call(reqwest::Method::POST, "/download-groups")
        .json(&json!({"plan_id": ready["plan"]["plan_id"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let group = created["data"].as_str().unwrap().to_owned();
    wait(&m, |tasks| {
        tasks.len() == 3 && tasks.iter().all(|t| t.status == Status::Completed)
    })
    .await;
    let page: Value = call(
        reqwest::Method::GET,
        &format!("/download-groups/{group}/tasks?status=completed&offset=0&limit=2"),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(page["data"]["total"], 3);
    assert_eq!(page["data"]["items"].as_array().unwrap().len(), 2);
    let listed: Value = call(reqwest::Method::GET, "/downloads")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["data"], json!([]));
    let completed: Value = call(
        reqwest::Method::GET,
        "/download-tasks?status=completed&offset=0&limit=100",
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(completed["data"]["total"], 3);
    assert_eq!(completed["data"]["items"].as_array().unwrap().len(), 3);
    let groups: Value = call(reqwest::Method::GET, "/download-groups")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(groups["data"][0]["completed_files"], 3);
    assert!(groups["data"][0].get("task_ids").is_none());
    server.abort();
    pool.shutdown().await.unwrap();
}

/// Manual scale check: `cargo test --lib large_group -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn large_group_stays_responsive() {
    let f = fixture(LARGE).await;
    f.m.delay.store(50, Ordering::SeqCst);
    let dir =
        tempfile::tempdir_in(std::env::var("SCALE_DIR").unwrap_or_else(|_| "/tmp".into())).unwrap();
    let m = manager(dir.path(), &f).await;
    let t = std::time::Instant::now();
    let plan = m.preview_directory(source()).await.unwrap();
    println!(
        "plan: files={} dirs={} {:?}",
        plan.files.len(),
        plan.directories.len(),
        t.elapsed()
    );
    let t = std::time::Instant::now();
    m.create_group(&plan.id).await.unwrap();
    println!("create_group: {:?}", t.elapsed());
    wait(&m, |tasks| {
        tasks.iter().any(|t| t.status == Status::Downloading)
    })
    .await;
    let t = std::time::Instant::now();
    let tasks = m.list().await;
    let groups = m.list_groups_from(&tasks);
    let visible = visible_tasks(tasks);
    let snapshot = json!({"tasks": visible, "groups": groups}).to_string();
    println!(
        "snapshot: {} bytes, {} visible tasks, built in {:?}",
        snapshot.len(),
        visible.len(),
        t.elapsed()
    );
    let t = std::time::Instant::now();
    let page = m
        .group_tasks(&plan.id, StatusFilter::All, 4900, 100)
        .await
        .unwrap();
    println!(
        "group page: total={} items={} {:?}",
        page.total,
        page.items.len(),
        t.elapsed()
    );
    let t = std::time::Instant::now();
    m.pause_group(&plan.id).await.unwrap();
    println!("pause_group: {:?}", t.elapsed());
    m.shutdown().await.unwrap();
    drop(m);
    let t = std::time::Instant::now();
    let m = manager(dir.path(), &f).await;
    println!("reopen: {:?} tasks={}", t.elapsed(), m.list().await.len());
    let t = std::time::Instant::now();
    f.m.delay.store(0, Ordering::SeqCst);
    m.resume_group(&plan.id, false).await.unwrap();
    println!("resume_group: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    m.pause_group(&plan.id).await.unwrap();
    m.remove_group(&plan.id).await.unwrap();
    println!("pause+remove_group: {:?}", t.elapsed());
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn transient_download_failures_retry_from_the_checkpoint() {
    for (mode, hits, outcome) in [
        (FLAKY, 3, Status::Completed),
        (BROKEN, 4, Status::Failed),
        (MISSING, 1, Status::Failed),
    ] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let plan = m.preview_directory(source()).await.unwrap();
        m.create_group(&plan.id).await.unwrap();
        wait(&m, |tasks| {
            tasks.len() == 3
                && tasks
                    .iter()
                    .all(|t| matches!(t.status, Status::Completed | Status::Failed))
        })
        .await;
        let tasks = m.list().await;
        let f2 = tasks.iter().find(|t| t.source.remote_id == "f2").unwrap();
        assert_eq!(f2.status, outcome, "mode {mode}: {:?}", f2.error);
        assert_eq!(f.m.body_hits.lock().unwrap()["f2"], hits, "mode {mode}");
        // Other files are unaffected by one file's failures.
        assert_eq!(
            tasks
                .iter()
                .filter(|t| t.status == Status::Completed)
                .count(),
            if outcome == Status::Completed { 3 } else { 2 }
        );
        if mode == BROKEN {
            assert_eq!(f2.error.as_deref(), Some("HTTP 503"));
        }
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_retry_resumes_after_the_committed_ranges() {
    let f = fixture(FLAKY_MID).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| {
        tasks.len() == 3 && tasks.iter().all(|t| t.status == Status::Completed)
    })
    .await;
    // Five 1 KiB ranges plus the one failure: the first range is not fetched again.
    assert_eq!(f.m.body_hits.lock().unwrap()["f2"], 6);
    assert_eq!(
        fs::read(dir.path().join("Collection/nested/b.bin")).unwrap(),
        bytes("f2")
    );
    m.shutdown().await.unwrap();
}
