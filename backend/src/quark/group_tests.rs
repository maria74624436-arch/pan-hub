use super::{
    api::QuarkApi,
    manager::Manager,
    model::Status,
    plan::DirectorySource,
    storage::{self},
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
const A: &str = "11111111111111111111111111111111";
const B: &str = "22222222222222222222222222222222";
struct Mock {
    base: String,
    mode: usize,
    delay: AtomicUsize,
    downloads: AtomicUsize,
    ranges: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    auth: AtomicUsize,
    share_lists: AtomicUsize,
    parent_pages: AtomicUsize,
    requested: Mutex<Vec<String>>,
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
    vec![if fid == A { 31 } else { 79 }; 700000]
}
async fn fixture(mode: usize) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let m = Arc::new(Mock {
        base,
        mode,
        delay: AtomicUsize::new(0),
        downloads: AtomicUsize::new(0),
        ranges: AtomicUsize::new(0),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        auth: AtomicUsize::new(0),
        share_lists: AtomicUsize::new(0),
        parent_pages: AtomicUsize::new(0),
        requested: Mutex::new(vec![]),
    });
    let app = Router::new()
        .route("/1/clouddrive/file/sort", get(listing))
        .route("/1/clouddrive/file/download", post(resolve))
        .route("/1/clouddrive/share/sharepage/token", post(auth))
        .route("/1/clouddrive/share/sharepage/detail", get(listing))
        .route("/1/clouddrive/file/share/download", post(resolve))
        .route("/body/:fid", get(body))
        .with_state(m.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { m, server }
}
fn file(fid: &str, name: &str) -> Value {
    json!({"fid":fid,"file_name":name,"dir":false,"size":700000,"share_fid_token":"private-file-token"})
}
async fn listing(
    State(m): State<Arc<Mock>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if q.contains_key("pwd_id") {
        assert_eq!(q["stoken"], "private-share-token");
        m.share_lists.fetch_add(1, Ordering::SeqCst);
    }
    let parent = &q["pdir_fid"];
    if m.mode == 16 && parent == "root" {
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    let page = q["_page"].parse::<u32>().unwrap();
    if parent == "0" {
        m.parent_pages.fetch_add(1, Ordering::SeqCst);
    }
    let mut items = match parent.as_str() {
        "0" => vec![json!({"fid":"root","file_name":"Collection","dir":true})],
        "root" => vec![
            file(A, "a.bin"),
            json!({"fid":"nested","file_name":"nested","dir":true}),
            json!({"fid":"empty","file_name":"empty","dir":true}),
        ],
        "nested" => vec![file(B, "b.bin")],
        _ => vec![],
    };
    match m.mode {
        17 if parent == "0" => items[0]["file_name"] = json!("Collection "),
        17 if parent == "root" => {
            items[0]["file_name"] = json!("a.bin ");
            items[1]["file_name"] = json!("nested ");
            items[2]["file_name"] = json!("empty.");
        }
        17 if parent == "nested" => items[0]["file_name"] = json!("b.bin."),
        1 if parent == "root" => items[0]["file_name"] = json!("../escape"),
        2 if parent == "root" => items.push(file(B, "A.bin")),
        3 if parent == "root" => {
            items[0]["file_name"] = json!("é.bin");
            items.push(file(B, "e\u{301}.bin"));
        }
        4 if parent == "root" => items.push(json!({"fid":"root","file_name":"cycle","dir":true})),
        5 if parent == "root" => items.push(file(A, "duplicate.bin")),
        6 if parent == "root" => {
            items = (0..100)
                .map(|n| file(&format!("repeat-{n}"), &format!("f{n}.bin")))
                .collect()
        }
        7 if parent == "root" => items[0]["size"] = json!(-1),
        8 if parent == "root" => items.clear(),
        12 if parent == "root" => {
            items = (0..100)
                .map(|n| file(&format!("page-{page}-{n}"), &format!("p{page}-{n}.bin")))
                .collect();
        }
        13 if parent == "root" => items[0]["md5"] = json!("00000000000000000000000000000000"),
        14 if parent == "root" && page == 1 => {
            items = (0..100)
                .map(|n| file(&format!("page-one-{n}"), &format!("f{n}.bin")))
                .collect()
        }
        14 if parent == "root" && page == 2 => items = vec![file(A, "last.bin")],
        15 if parent == "root" => items.push(file(B, ".quark-group-owner")),
        // Mode 23: 1250 files in the selected directory, beyond the former 1000-entry limit.
        23 if parent == "root" => {
            items = (0..if page <= 12 { 100 } else { 50 })
                .map(|n| file(&format!("big-{page}-{n}"), &format!("p{page}-{n}.bin")))
                .collect();
        }
        // Modes 21/22: a parent far beyond the entry limit, with an unsafe sibling name.
        // Mode 21 lists the selected directory on page 12; mode 22 never lists it.
        21 | 22 if parent == "0" => {
            items = (0..100)
                .map(|n| file(&format!("sib-{page}-{n}"), &format!("s{page}-{n}.bin")))
                .collect();
            if page == 1 {
                items[0]["file_name"] = json!("../unsafe sibling");
            }
            if m.mode == 21 && page == 12 {
                items[99] = json!({"fid":"root","file_name":"Collection","dir":true});
            }
        }
        _ => {}
    }
    Json(json!({"code":0,"data":{"list":items}}))
}
async fn auth(State(m): State<Arc<Mock>>, Json(_): Json<Value>) -> Json<Value> {
    m.auth.fetch_add(1, Ordering::SeqCst);
    Json(json!({"code":0,"data":{"stoken":"private-share-token"}}))
}
async fn resolve(State(m): State<Arc<Mock>>, Json(req): Json<Value>) -> Json<Value> {
    let fid = req["fids"][0].as_str().unwrap();
    let earlier = m.downloads.fetch_add(1, Ordering::SeqCst);
    // Mode 18: the first authorization stops being accepted after its first download.
    if m.mode == 18
        && req.get("pwd_id").is_some()
        && earlier >= 1
        && m.auth.load(Ordering::SeqCst) == 1
    {
        return Json(json!({"code":41012,"message":"share token expired"}));
    }
    m.requested.lock().unwrap().push(fid.into());
    if req.get("pwd_id").is_some() {
        assert_eq!(req["stoken"], "private-share-token");
        for token in req["fids_token"].as_array().unwrap() {
            assert_eq!(token, "private-file-token");
        }
    }
    let all: Vec<&str> = req["fids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    // Mode 20: the server refuses multi-file requests.
    if m.mode == 20 && all.len() > 1 {
        return Json(json!({"code":41010,"message":"too many files"}));
    }
    // Mode 19 answers every requested fid (batching); other modes only the first.
    let answered = if m.mode == 19 { all } else { vec![fid] };
    let entry = |fid: &str| json!({"fid":fid,"file_name":if m.mode==17 {if fid==A{"a.bin "}else{"b.bin."}}else if fid==A{"a.bin"}else{"b.bin"},"size":if m.mode==11 && fid==A{700001}else{700000},"md5":"ffffffffffffffffffffffffffffffff","range_size":262144,"download_url":format!("{}/body/{fid}",m.base)});
    Json(json!({"code":0,"data":answered.into_iter().map(entry).collect::<Vec<_>>()}))
}
async fn body(State(m): State<Arc<Mock>>, Path(fid): Path<String>, headers: HeaderMap) -> Response {
    assert!(!headers.contains_key("cookie"));
    m.ranges.fetch_add(1, Ordering::SeqCst);
    let active = m.active.fetch_add(1, Ordering::SeqCst) + 1;
    m.peak.fetch_max(active, Ordering::SeqCst);
    let delay = m.delay.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }
    m.active.fetch_sub(1, Ordering::SeqCst);
    if m.mode == 10 && fid == A {
        return StatusCode::NOT_FOUND.into_response();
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
        .header("etag", "\"group-v1\"")
        .header("x-oss-hash-crc64ecma", crc.value().to_string())
        .body(Body::from(data[start..=end].to_vec()))
        .unwrap()
}
fn source() -> DirectorySource {
    DirectorySource::Personal {
        parent_id: "0".into(),
        remote_id: "root".into(),
    }
}
fn shared() -> DirectorySource {
    DirectorySource::Share {
        url: "https://pan.quark.cn/s/group123".into(),
        path: "Collection".into(),
    }
}
async fn manager(root: &std::path::Path, f: &Fixture) -> Arc<Manager> {
    Manager::open(root, QuarkApi::mock(&f.m.base), "quark:groups".into())
        .await
        .unwrap()
}
async fn wait(m: &Manager, predicate: impl Fn(&[super::model::TaskView]) -> bool) {
    tokio::time::timeout(Duration::from_secs(12), async {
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
async fn rejected(mode: usize) {
    let f = fixture(mode).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    assert!(m.preview_directory(source()).await.is_err());
    assert!(m.list().await.is_empty());
    assert!(!dir.path().join("Collection").exists());
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn preview_is_read_only_and_layout_preserves_empty_directories() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.directories, vec!["empty", "nested"]);
    assert_eq!(
        plan.files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        vec!["a.bin", "nested/b.bin"]
    );
    assert_eq!(plan.total_bytes(), 1400000);
    assert!(m.list().await.is_empty());
    assert!(!dir.path().join("Collection").exists());
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn committed_group_downloads_nested_files_and_keeps_one_active_range() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    assert_eq!(
        fs::read(dir.path().join("Collection/a.bin")).unwrap(),
        bytes(A)
    );
    assert_eq!(
        fs::read(dir.path().join("Collection/nested/b.bin")).unwrap(),
        bytes(B)
    );
    assert!(dir.path().join("Collection/empty").is_dir());
    assert_eq!(f.m.peak.load(Ordering::SeqCst), 1);
    let g = m.list_groups().await.remove(0);
    assert_eq!(g.status, Status::Completed);
    assert_eq!(g.completed_files, 2);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn one_click_directory_download_keeps_trailing_names_and_every_file_for_personal_and_shared_sources(
) {
    for shared_source in [false, true] {
        let f = fixture(17).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let selected = if shared_source {
            let DirectorySource::Share { url, .. } = shared() else {
                unreachable!()
            };
            DirectorySource::Share {
                url,
                path: "Collection ".into(),
            }
        } else {
            source()
        };
        m.download_directory(selected.clone()).await.unwrap();
        done(&m).await;
        assert_eq!(
            fs::read(dir.path().join("Collection /a.bin ")).unwrap(),
            bytes(A)
        );
        assert_eq!(
            fs::read(dir.path().join("Collection /nested /b.bin.")).unwrap(),
            bytes(B)
        );
        assert!(dir.path().join("Collection /empty.").is_dir());
        assert!(!dir.path().join("Collection").exists());
        assert!(!dir.path().join("Collection /a.bin").exists());
        assert_eq!(m.list().await.len(), 2);
        assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
        assert!(matches!(
            m.download_directory(selected).await,
            Err(super::Error::Conflict(_))
        ));
        assert_eq!(m.list_groups().await.len(), 1);
        m.shutdown().await.unwrap();
        drop(m);
        let m = manager(dir.path(), &f).await;
        assert_eq!(m.list().await.len(), 2);
        assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn unsafe_relative_names_are_rejected() {
    rejected(1).await;
}

#[tokio::test]
async fn one_click_directory_route_requires_auth_and_current_account_then_starts_all_children() {
    let f = fixture(0).await;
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
    let url = format!(
        "http://{}/download-groups/directory",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .post(&url)
            .json(&source())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("x-quark-account", "stale")
            .json(&source())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        409
    );
    assert!(m.list().await.is_empty());
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 0);
    let response = client
        .post(&url)
        .bearer_auth(&token)
        .header("x-quark-account", "default")
        .json(&source())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let view: Value = response.json().await.unwrap();
    assert!(super::plan::uuid(view["data"].as_str().unwrap()));
    done(&m).await;
    assert_eq!(m.list().await.len(), 2);
    assert_eq!(m.list_groups().await.len(), 1);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("x-quark-account", "default")
            .json(&source())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        409
    );
    assert_eq!(m.list_groups().await.len(), 1);
    server.abort();
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn external_workspace_creates_clean_outputs_and_recovers_completed_groups() {
    use std::os::unix::fs::MetadataExt;
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    // Ledgers may live on another disk than the outputs (a tmpfs here, where available).
    let other_disk = tempfile::tempdir_in("/dev/shm")
        .or_else(|_| tempfile::tempdir())
        .unwrap();
    let work = other_disk.path().join("metadata");
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        2,
        1,
    )
    .await
    .unwrap();
    m.download_directory(source()).await.unwrap();
    done(&m).await;
    assert!(!output.join(".quark-work").exists());
    assert!(!output.join("Collection/.quark-group-owner").exists());
    assert_eq!(fs::read(output.join("Collection/a.bin")).unwrap(), bytes(A));
    let task = m.list().await[0].clone();
    let final_path = output.join(task.group.as_ref().unwrap().path.clone());
    // Only the finished files are left: no download data and no second link to them.
    assert!(!m.store.data_path(&task.id).exists());
    assert!(!output.join(".quark-partial").exists());
    assert_eq!(fs::metadata(&final_path).unwrap().nlink(), 1);
    m.shutdown().await.unwrap();
    drop(m);
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        2,
        1,
    )
    .await
    .unwrap();
    assert_eq!(m.list().await.len(), 2);
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    assert_eq!(
        fs::read(output.join("Collection/nested/b.bin")).unwrap(),
        bytes(B)
    );
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn legacy_workspace_migration_preserves_partial_downloads_and_verified_ownership() {
    use std::os::unix::fs::MetadataExt;
    let f = fixture(0).await;
    f.m.delay.store(100, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let m = manager(&output, &f).await;
    let group = m.download_directory(source()).await.unwrap();
    wait(&m, |tasks| tasks.iter().any(|t| t.downloaded_size > 0)).await;
    m.pause_all().await.unwrap();
    let before = m.list().await;
    let ids = before.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    let part_inodes = before
        .iter()
        .map(|t| {
            (
                t.id.clone(),
                fs::metadata(m.store.data_path(&t.id)).ok().map(|v| v.ino()),
            )
        })
        .collect::<HashMap<_, _>>();
    assert!(output.join("Collection/.quark-group-owner").is_file());
    assert!(super::storage::Store::open_layout(&output, Some(&work)).is_err());
    assert!(output.join(".quark-work").is_dir());
    m.shutdown().await.unwrap();
    drop(m);
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        2,
        1,
    )
    .await
    .unwrap();
    assert!(!output.join(".quark-work").exists());
    assert!(!output.join("Collection/.quark-group-owner").exists());
    let after = m.list().await;
    assert_eq!(ids, after.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
    for task in after {
        assert_eq!(
            task.downloaded_size,
            before
                .iter()
                .find(|t| t.id == task.id)
                .unwrap()
                .downloaded_size
        );
        assert_eq!(
            fs::metadata(m.store.data_path(&task.id))
                .ok()
                .map(|v| v.ino()),
            part_inodes[&task.id]
        );
    }
    f.m.delay.store(0, Ordering::SeqCst);
    m.resume_group(&group, false).await.unwrap();
    done(&m).await;
    assert_eq!(fs::read(output.join("Collection/a.bin")).unwrap(), bytes(A));
    assert_eq!(
        fs::read(output.join("Collection/nested/b.bin")).unwrap(),
        bytes(B)
    );
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn external_ownership_rejects_replaced_directories_without_adopting_them() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        1,
        1,
    )
    .await
    .unwrap();
    m.download_directory(source()).await.unwrap();
    done(&m).await;
    m.shutdown().await.unwrap();
    drop(m);
    fs::rename(output.join("Collection"), output.join("old-output")).unwrap();
    fs::create_dir(output.join("Collection")).unwrap();
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        1,
        1,
    )
    .await
    .unwrap();
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    m.shutdown().await.unwrap();
    assert!(fs::read_dir(output.join("Collection"))
        .unwrap()
        .next()
        .is_none());
    assert!(output.join("old-output/a.bin").is_file());
}

#[tokio::test]
async fn deleting_a_finished_group_directory_removes_the_group_and_frees_its_checkpoints() {
    for external in [false, true] {
        let f = fixture(0).await;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("downloads");
        let work = dir.path().join("metadata");
        let open = || {
            Manager::open_store(
                super::storage::Store::open_layout(&output, external.then_some(work.as_path()))
                    .unwrap(),
                QuarkApi::mock(&f.m.base),
                "quark:groups".into(),
                1,
                1,
            )
        };
        let m = open().await.unwrap();
        m.download_directory(source()).await.unwrap();
        done(&m).await;
        let parts = m
            .list()
            .await
            .iter()
            .map(|t| m.store.data_path(&t.id))
            .collect::<Vec<_>>();
        assert!(parts.iter().all(|p| !p.exists()));
        m.shutdown().await.unwrap();
        drop(m);
        // The user deletes the finished directory while the service is stopped.
        fs::remove_dir_all(output.join("Collection")).unwrap();

        let m = open().await.unwrap();
        if external {
            // The ledgers may outlive an output disk that is not mounted: nothing is forgotten.
            let tasks = m.list().await;
            assert_eq!(tasks.len(), 2);
            assert!(tasks.iter().all(|t| t.status == Status::Failed));
            let group = m.list_groups().await[0].id.clone();
            m.remove_group(&group).await.unwrap();
        }
        assert!(m.list().await.is_empty());
        assert!(m.list_groups().await.is_empty());
        let downloads = f.m.downloads.load(Ordering::SeqCst);
        // The same directory can be downloaded again as a new group.
        m.download_directory(source()).await.unwrap();
        done(&m).await;
        assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
        assert!(f.m.downloads.load(Ordering::SeqCst) > downloads);
        assert_eq!(fs::read(output.join("Collection/a.bin")).unwrap(), bytes(A));
        m.shutdown().await.unwrap();
        drop(m);
        let m = open().await.unwrap();
        assert_eq!(m.list().await.len(), 2);
        assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
        m.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn unfinished_group_with_deleted_directory_starts_and_keeps_its_partial_downloads() {
    let f = fixture(0).await;
    f.m.delay.store(100, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let open = || {
        Manager::open_store(
            super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
            QuarkApi::mock(&f.m.base),
            "quark:groups".into(),
            1,
            1,
        )
    };
    let m = open().await.unwrap();
    let group = m.download_directory(source()).await.unwrap();
    wait(&m, |tasks| tasks.iter().any(|t| t.downloaded_size > 0)).await;
    m.pause_all().await.unwrap();
    assert!(m.list().await.iter().any(|t| t.status != Status::Completed));
    let partial = m
        .list()
        .await
        .iter()
        .find(|t| t.downloaded_size > 0)
        .map(|t| m.store.data_path(&t.id))
        .unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    fs::remove_dir_all(output.join("Collection")).unwrap();

    let m = open().await.unwrap();
    assert_eq!(m.list().await.len(), 2);
    assert_eq!(m.list_groups().await.len(), 1);
    assert!(partial.is_file());
    assert_eq!(partial.parent().unwrap(), output.join(".quark-partial"));
    // The kept group still owns its name; nothing is recreated or adopted.
    assert!(matches!(
        m.download_directory(source()).await,
        Err(super::Error::Conflict(_))
    ));
    assert!(!output.join("Collection").exists());
    m.remove_group(&group).await.unwrap();
    assert!(m.list().await.is_empty());
    assert!(!output.join(".quark-partial").exists());
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn complete_legacy_groups_migrate_without_copying_or_deleting_body_inodes() {
    use std::os::unix::fs::MetadataExt;
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let m = manager(&output, &f).await;
    m.download_directory(source()).await.unwrap();
    done(&m).await;
    let records = m.list().await;
    let inode = fs::metadata(output.join("Collection/a.bin")).unwrap().ino();
    let downloads = f.m.downloads.load(Ordering::SeqCst);
    m.shutdown().await.unwrap();
    drop(m);
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        1,
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_value(m.list().await).unwrap(),
        serde_json::to_value(records).unwrap()
    );
    assert_eq!(
        fs::metadata(output.join("Collection/a.bin")).unwrap().ino(),
        inode
    );
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), downloads);
    assert!(!output.join(".quark-work").exists());
    assert!(!output.join("Collection/.quark-group-owner").exists());
    m.shutdown().await.unwrap();
    drop(m);
    // An unrelated ownership file is never silently removed just because an xattr exists.
    fs::write(
        output.join("Collection/.quark-group-owner"),
        b"keep unrelated evidence",
    )
    .unwrap();
    let m = Manager::open_store(
        super::storage::Store::open_layout(&output, Some(&work)).unwrap(),
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        1,
        1,
    )
    .await
    .unwrap();
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    m.shutdown().await.unwrap();
    assert_eq!(
        fs::read(output.join("Collection/.quark-group-owner")).unwrap(),
        b"keep unrelated evidence"
    );
}

#[test]
fn duplicate_workspaces_are_rejected_without_merging_or_discarding_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let store = super::storage::Store::open(&output).unwrap();
    drop(store);
    let store = super::storage::Store::open_layout(&output, Some(&work)).unwrap();
    drop(store);
    fs::create_dir(output.join(".quark-work")).unwrap();
    fs::write(output.join(".quark-work/unknown"), b"keep").unwrap();
    assert!(super::storage::Store::open_layout(&output, Some(&work)).is_err());
    assert_eq!(
        fs::read(output.join(".quark-work/unknown")).unwrap(),
        b"keep"
    );
    assert_eq!(fs::read_dir(work).unwrap().count(), 1);
}
#[tokio::test]
async fn case_collisions_are_rejected() {
    rejected(2).await;
}
#[tokio::test]
async fn unicode_normalization_collisions_are_rejected() {
    rejected(3).await;
}
#[tokio::test]
async fn directory_cycles_are_rejected() {
    rejected(4).await;
}
#[tokio::test]
async fn duplicate_remote_ids_are_rejected() {
    rejected(5).await;
}
#[tokio::test]
async fn repeated_pages_are_rejected() {
    rejected(6).await;
}
#[tokio::test]
async fn invalid_sizes_are_rejected() {
    rejected(7).await;
}
#[tokio::test]
async fn entry_budget_bounds_large_trees() {
    rejected(12).await;
}
#[tokio::test]
async fn large_parent_does_not_count_against_the_entry_limit() {
    let f = fixture(21).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.root_name, "Collection");
    assert_eq!(plan.directories, vec!["empty", "nested"]);
    assert_eq!(plan.files.len(), 2);
    // Paging stops at the page that lists the selected directory.
    assert_eq!(f.m.parent_pages.load(Ordering::SeqCst), 12);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn parent_lookup_is_bounded_when_selection_is_missing() {
    let f = fixture(22).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let err = m.preview_directory(source()).await.unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
    assert_eq!(f.m.parent_pages.load(Ordering::SeqCst), 100);
    assert!(m.list().await.is_empty());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn shared_directories_beyond_a_thousand_entries_are_planned() {
    let f = fixture(23).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.start_scan(shared()).await.unwrap();
    let job = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let job = m.scan_job(&id).await.unwrap();
            if job.state != super::groups::ScanState::Scanning {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        job.state,
        super::groups::ScanState::Ready,
        "{:?}",
        job.error
    );
    assert_eq!(job.plan.unwrap().total_files, 1250);
    // Share root, Collection's 13 pages: the walk stays far inside its page budget.
    assert_eq!(f.m.share_lists.load(Ordering::SeqCst), 14);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn ownership_marker_name_is_reserved() {
    rejected(15).await;
}
#[tokio::test]
async fn pagination_collects_the_last_page() {
    let f = fixture(14).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert_eq!(plan.files.len(), 101);
    assert!(plan.files.iter().any(|f| f.path == "last.bin"));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn destination_conflicts_are_checked_again_on_commit() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    fs::create_dir(dir.path().join("collection")).unwrap();
    assert!(m.create_group(&plan.id).await.is_err());
    assert!(m.list().await.is_empty());
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn group_pause_cancels_queued_children_before_joining() {
    let f = fixture(0).await;
    f.m.delay.store(60, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| tasks.iter().any(|t| t.downloaded_size > 0)).await;
    m.pause_group(&plan.id).await.unwrap();
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    let n = f.m.downloads.load(Ordering::SeqCst);
    // One transferring child plus one resolved ahead (file workers = 1); nothing further queued.
    assert_eq!(n, 2);
    let sizes = m
        .list()
        .await
        .iter()
        .map(|t| (t.id.clone(), t.downloaded_size))
        .collect::<HashMap<_, _>>();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        sizes,
        m.list()
            .await
            .iter()
            .map(|t| (t.id.clone(), t.downloaded_size))
            .collect()
    );
    m.resume_group(&plan.id, false).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn group_restart_restores_the_same_children_without_rescanning() {
    let f = fixture(0).await;
    f.m.delay.store(40, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| tasks.iter().any(|t| t.downloaded_size > 0)).await;
    m.pause_group(&plan.id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert_eq!(
        m.group_tasks(&plan.id, super::groups::StatusFilter::All, 0, 100)
            .await
            .unwrap()
            .items
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>(),
        plan.files
            .iter()
            .map(|f| f.task_id.clone())
            .collect::<Vec<_>>()
    );
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    m.resume_group(&plan.id, false).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn shared_directory_binds_each_exact_child_reference() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(shared()).await.unwrap();
    assert_eq!(
        plan.files[1].source.share.as_ref().unwrap().path,
        "Collection/nested/b.bin"
    );
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    // The scan's authorization and listings are reused by every child download.
    assert_eq!(f.m.auth.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn shared_children_reuse_authorization_ancestors_and_parent_listings() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(shared()).await.unwrap();
    // Scan: share root + Collection + nested + empty.
    assert_eq!(f.m.share_lists.load(Ordering::SeqCst), 4);
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    // The scan's listings (with file tokens) serve both children: no walk, no re-listing.
    // Without the cache every child walks from the share root (2 + 3 more listings).
    assert_eq!(f.m.share_lists.load(Ordering::SeqCst), 4);
    assert_eq!(f.m.auth.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn stale_cached_share_authorization_falls_back_to_a_fresh_walk() {
    let f = fixture(18).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(shared()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    let tasks = m.list().await;
    assert!(
        tasks.iter().all(|t| t.status == Status::Completed),
        "{:?}",
        tasks.iter().map(|t| &t.error).collect::<Vec<_>>()
    );
    assert_eq!(f.m.auth.load(Ordering::SeqCst), 2);
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 3);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn one_download_request_resolves_the_files_queued_behind_it() {
    for shared_source in [false, true] {
        let f = fixture(19).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let selected = if shared_source { shared() } else { source() };
        let plan = m.preview_directory(selected).await.unwrap();
        m.create_group(&plan.id).await.unwrap();
        done(&m).await;
        assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
        assert_eq!(
            fs::read(dir.path().join("Collection/a.bin")).unwrap(),
            bytes(A)
        );
        assert_eq!(
            fs::read(dir.path().join("Collection/nested/b.bin")).unwrap(),
            bytes(B)
        );
        // a.bin's request carried b.bin too; b.bin used that ticket without another request.
        assert_eq!(
            f.m.downloads.load(Ordering::SeqCst),
            1,
            "shared={shared_source}"
        );
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn rejected_batch_falls_back_to_single_file_resolution() {
    let f = fixture(20).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    let tasks = m.list().await;
    assert!(
        tasks.iter().all(|t| t.status == Status::Completed),
        "{:?}",
        tasks.iter().map(|t| &t.error).collect::<Vec<_>>()
    );
    // Refused batch (a+b), then a alone, then b alone.
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 3);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn ordinary_file_failure_is_isolated() {
    let f = fixture(10).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    let tasks = m.list().await;
    assert_eq!(
        tasks.iter().filter(|t| t.status == Status::Failed).count(),
        1
    );
    assert_eq!(
        tasks
            .iter()
            .filter(|t| t.status == Status::Completed)
            .count(),
        1
    );
    assert_eq!(m.list_groups().await[0].failed_files, 1);
    m.resume_group(&plan.id, false).await.unwrap();
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 2);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn planned_identity_changes_fail_before_writing() {
    for mode in [11, 13] {
        let f = fixture(mode).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let plan = m.preview_directory(source()).await.unwrap();
        m.create_group(&plan.id).await.unwrap();
        done(&m).await;
        let tasks = m.list().await;
        let a = tasks.iter().find(|t| t.source.remote_id == A).unwrap();
        assert_eq!(a.status, Status::Failed);
        assert_eq!(a.downloaded_size, 0);
        assert!(!dir.path().join("Collection/a.bin").exists());
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn group_delete_preserves_all_outputs_and_rejects_individual_removal() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    assert!(m.remove(&plan.files[0].task_id).await.is_err());
    m.remove_group(&plan.id).await.unwrap();
    assert!(m.list().await.is_empty());
    assert!(m.list_groups().await.is_empty());
    assert_eq!(
        fs::read(dir.path().join("Collection/nested/b.bin")).unwrap(),
        bytes(B)
    );
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert!(m.list().await.is_empty());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn empty_directory_group_is_still_durable() {
    let f = fixture(8).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    assert!(plan.files.is_empty());
    m.create_group(&plan.id).await.unwrap();
    assert_eq!(m.list_groups().await[0].status, Status::Completed);
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.list_groups().await.len(), 1);
    assert!(dir.path().join("Collection").is_dir());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn missing_or_corrupt_child_records_never_reset_the_group() {
    for missing in [true, false] {
        let f = fixture(0).await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f).await;
        let plan = m.preview_directory(source()).await.unwrap();
        m.create_group(&plan.id).await.unwrap();
        m.pause_group(&plan.id).await.unwrap();
        m.shutdown().await.unwrap();
        drop(m);
        let path = dir
            .path()
            .join(".quark-work/groups")
            .join(&plan.id)
            .join("tasks")
            .join(&plan.files[0].task_id)
            .join("task.json");
        if missing {
            fs::remove_file(&path).unwrap();
        } else {
            fs::write(&path, b"broken").unwrap();
        }
        assert!(
            Manager::open(dir.path(), QuarkApi::mock(&f.m.base), "quark:groups".into())
                .await
                .is_err()
        );
        if !missing {
            assert_eq!(fs::read(&path).unwrap(), b"broken");
        }
    }
}
#[tokio::test]
async fn group_plan_fingerprint_detects_metadata_edits() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    m.pause_group(&plan.id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let path = dir
        .path()
        .join(".quark-work/groups")
        .join(&plan.id)
        .join("group.json");
    let mut v: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    v["created_at"] = json!(1);
    storage::atomic_json(&path, &v).unwrap();
    assert!(
        Manager::open(dir.path(), QuarkApi::mock(&f.m.base), "quark:groups".into())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn interrupted_group_commit_never_exposes_partial_tasks() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.store.fail_next_group_commit();
    assert!(m.create_group(&plan.id).await.is_err());
    assert!(m.list().await.is_empty());
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert!(m.list().await.is_empty());
    assert!(m.list_groups().await.is_empty());
    assert!(dir.path().join("Collection/.quark-group-owner").is_file());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn preview_ids_are_single_use_and_expire() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.previews.lock().await.get_mut(&plan.id).unwrap().expires = std::time::Instant::now();
    assert!(m.create_group(&plan.id).await.is_err());
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    assert!(m.create_group(&plan.id).await.is_err());
    m.shutdown().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn output_symlink_cannot_escape_the_owned_tree() {
    use std::os::unix::fs::symlink;
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    m.pause_group(&plan.id).await.unwrap();
    fs::remove_dir(dir.path().join("Collection/nested")).unwrap();
    symlink(outside.path(), dir.path().join("Collection/nested")).unwrap();
    m.resume_group(&plan.id, false).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().any(|t| t.status == Status::Failed));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn copied_ownership_marker_does_not_adopt_an_unknown_directory() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    m.pause_group(&plan.id).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    fs::rename(dir.path().join("Collection"), dir.path().join("old-output")).unwrap();
    fs::create_dir(dir.path().join("Collection")).unwrap();
    fs::copy(
        dir.path().join("old-output/.quark-group-owner"),
        dir.path().join("Collection/.quark-group-owner"),
    )
    .unwrap();
    assert!(
        Manager::open(dir.path(), QuarkApi::mock(&f.m.base), "quark:groups".into())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn metadata_write_failure_stops_queued_group_files() {
    let f = fixture(0).await;
    f.m.delay.store(80, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    while f.m.ranges.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    m.store.fail_next_save();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    // The transferring child plus at most the one resolved ahead of it.
    assert!(f.m.downloads.load(Ordering::SeqCst) <= 2);
    assert!(!dir.path().join("Collection/a.bin").exists());
    assert!(!dir.path().join("Collection/nested/b.bin").exists());
    m.resume_group(&plan.id, true).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn group_http_commit_rejects_client_supplied_file_lists() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = super::routes::router(m.clone(), auth).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = reqwest::Client::new();
    let v: Value = c
        .post(format!("{url}/directory-plans"))
        .json(&source())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = v["data"]["id"].as_str().unwrap();
    assert_eq!(
        c.post(format!("{url}/download-groups"))
            .json(&json!({"plan_id":id,"files":[{"path":"../../outside"}]}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        422
    );
    let v: Value = c
        .post(format!("{url}/download-groups"))
        .json(&json!({"plan_id":id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["data"], id);
    done(&m).await;
    let v: Value = c
        .get(format!("{url}/download-groups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["data"][0]["completed_files"], 2);
    m.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn individual_pause_keeps_the_other_child_running() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    m.pause(&plan.files[0].task_id).await.unwrap();
    wait(&m, |tasks| {
        tasks.iter().any(|t| t.status == Status::Completed)
    })
    .await;
    assert_eq!(
        m.get(&plan.files[0].task_id).await.unwrap().status,
        Status::Paused
    );
    m.resume(&plan.files[0].task_id).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn group_resume_skips_already_completed_children() {
    let f = fixture(0).await;
    f.m.delay.store(60, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    wait(&m, |tasks| {
        tasks.iter().any(|t| t.status == Status::Completed)
    })
    .await;
    m.pause_group(&plan.id).await.unwrap();
    let completed = m
        .list()
        .await
        .into_iter()
        .find(|t| t.status == Status::Completed)
        .unwrap();
    m.resume_group(&plan.id, false).await.unwrap();
    done(&m).await;
    assert_eq!(
        f.m.requested
            .lock()
            .unwrap()
            .iter()
            .filter(|id| **id == completed.source.remote_id)
            .count(),
        1
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn completed_group_revalidates_without_resolving_files() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    m.shutdown().await.unwrap();
    drop(m);
    let requests = f.m.downloads.load(Ordering::SeqCst);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.list_groups().await[0].status, Status::Completed);
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), requests);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn completed_files_missing_together_are_not_written_off_and_can_be_retried() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    done(&m).await;
    m.shutdown().await.unwrap();
    drop(m);
    let requests = f.m.downloads.load(Ordering::SeqCst);
    let outputs = [
        dir.path().join("Collection/a.bin"),
        dir.path().join("Collection/nested/b.bin"),
    ];
    let spare = tempfile::tempdir().unwrap();
    let hide = |keep: bool| {
        for (n, path) in outputs.iter().enumerate() {
            if keep {
                fs::hard_link(path, spare.path().join(n.to_string())).unwrap();
            }
            fs::remove_file(path).unwrap();
        }
    };
    let ledgers = |m: &Manager, tasks: &[super::model::TaskView]| {
        tasks
            .iter()
            .map(|t| m.store.load(&t.id, "quark:groups").unwrap().status)
            .collect::<Vec<_>>()
    };
    // Every completed file vanishing at once looks like unmounted storage: shown as failed,
    // but the ledgers stay completed.
    hide(true);
    let m = manager(dir.path(), &f).await;
    let tasks = m.list().await;
    assert!(tasks.iter().all(|t| t.status == Status::Failed));
    assert!(tasks
        .iter()
        .all(|t| t.error.as_deref().unwrap().contains("not saved")));
    assert!(ledgers(&m, &tasks).iter().all(|s| *s == Status::Completed));
    m.shutdown().await.unwrap();
    drop(m);
    // Once the storage is back, a restart restores them without any retry.
    for (n, path) in outputs.iter().enumerate() {
        fs::hard_link(spare.path().join(n.to_string()), path).unwrap();
    }
    let m = manager(dir.path(), &f).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
    drop(m);
    // They can also be retried while shown as failed: they are downloaded again.
    hide(false);
    let m = manager(dir.path(), &f).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    m.resume_group(&plan.id, true).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    assert!(outputs.iter().all(|p| p.is_file()));
    assert!(f.m.downloads.load(Ordering::SeqCst) > requests);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn group_resume_does_not_start_workers_before_state_saves_succeed() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
    m.pause_group(&plan.id).await.unwrap();
    let before = f.m.downloads.load(Ordering::SeqCst);
    m.store.fail_next_save();
    assert!(m.resume_group(&plan.id, false).await.is_err());
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(before, f.m.downloads.load(Ordering::SeqCst));
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    m.shutdown().await.unwrap();
}
#[tokio::test]
#[ignore = "group subprocess harness"]
async fn group_subprocess_worker() {
    let Ok(root) = std::env::var("QUARK_GROUP_CHILD_ROOT") else {
        return;
    };
    let api = QuarkApi::mock(&std::env::var("QUARK_GROUP_CHILD_API").unwrap());
    let m = Manager::open(std::path::Path::new(&root), api, "quark:groups".into())
        .await
        .unwrap();
    let plan = m.preview_directory(source()).await.unwrap();
    m.create_group(&plan.id).await.unwrap();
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
async fn sigkill_recovers_the_complete_group_and_only_durable_bytes() {
    let f = fixture(0).await;
    f.m.delay.store(60, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "quark::group_tests::group_subprocess_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("QUARK_GROUP_CHILD_ROOT", dir.path())
            .env("QUARK_GROUP_CHILD_API", &f.m.base)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let group_id = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(groups) = fs::read_dir(dir.path().join(".quark-work/groups")) {
                for group in groups.flatten() {
                    let name = group.file_name().to_string_lossy().into_owned();
                    if !super::plan::uuid(&name) {
                        continue;
                    }
                    if let Ok(tasks) = fs::read_dir(group.path().join("tasks")) {
                        for task in tasks.flatten() {
                            if let Ok(bytes) = fs::read(task.path().join("task.json")) {
                                if let Ok(record) =
                                    serde_json::from_slice::<super::model::Record>(&bytes)
                                {
                                    if record.committed > 0 {
                                        return name;
                                    }
                                }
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
    assert_eq!(m.list_groups().await[0].id, group_id);
    assert_eq!(m.list().await.len(), 2);
    assert!(m.list().await.iter().all(|t| t.status == Status::Paused));
    m.resume_group(&group_id, false).await.unwrap();
    done(&m).await;
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    m.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "manual directory browser fixture"]
async fn directory_browser_fixture() {
    let Ok(info) = std::env::var("QUARK_GROUP_UI_INFO") else {
        return;
    };
    let f = fixture(0).await;
    f.m.delay.store(1000, Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let m = manager(root.path(), &f).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let frontend = std::path::PathBuf::from(std::env::var("QUARK_GROUP_UI_DIST").unwrap());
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
async fn registering_group_children_cannot_appear_completed() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let plan = m.preview_directory(source()).await.unwrap();
    let view = super::groups::GroupView::new(&plan, &HashMap::new());
    assert_ne!(view.status, Status::Completed);
    assert_eq!(view.completed_files, 0);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn directory_preview_deadline_drops_blocked_requests_and_releases_the_api_lock() {
    let f = fixture(16).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    assert!(m
        .preview_directory_with_timeout(source(), Duration::from_millis(80))
        .await
        .is_err());
    let items = tokio::time::timeout(
        Duration::from_secs(1),
        m.api
            .list("0", 1, &tokio_util::sync::CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(items.len(), 1);
    assert!(m.list().await.is_empty());
    assert!(!dir.path().join("Collection").exists());
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn shared_directory_name_reused_by_another_account_does_not_block_the_first_ledger() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let open = |key: &'static str| {
        let store = super::storage::Store::open_shared(&output, &work, key).unwrap();
        Manager::open_store(store, QuarkApi::mock(&f.m.base), key.into(), 1, 1)
    };
    let first = open("quark:first").await.unwrap();
    first.download_directory(source()).await.unwrap();
    done(&first).await;
    first.shutdown().await.unwrap();
    drop(first);
    let second = open("quark:second").await.unwrap();
    // An existing directory of another account is never adopted.
    assert!(second.download_directory(source()).await.is_err());
    fs::remove_dir_all(output.join("Collection")).unwrap();
    second.download_directory(source()).await.unwrap();
    done(&second).await;

    let first = open("quark:first").await.unwrap();
    assert!(first
        .list()
        .await
        .iter()
        .all(|t| t.status == Status::Failed));
    let group = first.list_groups().await[0].id.clone();
    first.remove_group(&group).await.unwrap();
    assert_eq!(fs::read(output.join("Collection/a.bin")).unwrap(), bytes(A));
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

#[tokio::test]
async fn unmounted_output_disk_never_loses_completed_groups() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let open = || {
        Manager::open_store(
            super::storage::Store::open_shared(&output, &work, "quark:groups").unwrap(),
            QuarkApi::mock(&f.m.base),
            "quark:groups".into(),
            1,
            1,
        )
    };
    let m = open().await.unwrap();
    m.download_directory(source()).await.unwrap();
    done(&m).await;
    m.shutdown().await.unwrap();
    drop(m);
    let requests = f.m.downloads.load(Ordering::SeqCst);
    // The disk is not mounted: an empty mount point is all there is.
    fs::rename(&output, dir.path().join("disk")).unwrap();
    fs::create_dir(&output).unwrap();
    let m = open().await.unwrap();
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    m.shutdown().await.unwrap();
    drop(m);
    fs::remove_dir_all(&output).unwrap();
    fs::rename(dir.path().join("disk"), &output).unwrap();
    let m = open().await.unwrap();
    assert_eq!(m.list().await.len(), 2);
    assert!(m.list().await.iter().all(|t| t.status == Status::Completed));
    assert_eq!(f.m.downloads.load(Ordering::SeqCst), requests);
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn file_that_took_a_deleted_groups_name_does_not_block_the_ledger() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let work = dir.path().join("metadata");
    let open = || {
        Manager::open_store(
            super::storage::Store::open_shared(&output, &work, "quark:groups").unwrap(),
            QuarkApi::mock(&f.m.base),
            "quark:groups".into(),
            1,
            1,
        )
    };
    let m = open().await.unwrap();
    m.download_directory(source()).await.unwrap();
    done(&m).await;
    m.shutdown().await.unwrap();
    drop(m);
    fs::remove_dir_all(output.join("Collection")).unwrap();
    fs::write(output.join("Collection"), b"someone else").unwrap();
    let m = open().await.unwrap();
    assert!(m.list().await.iter().all(|t| t.status == Status::Failed));
    let group = m.list_groups().await[0].id.clone();
    m.remove_group(&group).await.unwrap();
    assert_eq!(
        fs::read(output.join("Collection")).unwrap(),
        b"someone else"
    );
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn partial_data_in_a_ledger_on_another_disk_is_moved_and_published() {
    let f = fixture(0).await;
    f.m.delay.store(100, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("downloads");
    let other_disk = tempfile::tempdir_in("/dev/shm")
        .or_else(|_| tempfile::tempdir())
        .unwrap();
    let work = other_disk.path().join("metadata");
    let store = super::storage::Store::open_shared(&output, &work, "quark:groups").unwrap();
    let m = Manager::open_store(
        store,
        QuarkApi::mock(&f.m.base),
        "quark:groups".into(),
        1,
        1,
    )
    .await
    .unwrap();
    let group = m.download_directory(source()).await.unwrap();
    wait(&m, |tasks| tasks.iter().any(|t| t.downloaded_size > 0)).await;
    m.pause_all().await.unwrap();
    // Recreate the older layout: the data sits in the ledger directory.
    let mut moved = 0;
    for task in m.list().await {
        let partial = m.store.data_path(&task.id);
        if partial.is_file() {
            let old = m.store.task_dir(&task.id).join("data.part");
            fs::copy(&partial, &old).unwrap();
            fs::remove_file(&partial).unwrap();
            moved += 1;
        }
    }
    assert!(moved > 0);
    f.m.delay.store(0, Ordering::SeqCst);
    m.resume_group(&group, false).await.unwrap();
    done(&m).await;
    assert_eq!(fs::read(output.join("Collection/a.bin")).unwrap(), bytes(A));
    assert_eq!(
        fs::read(output.join("Collection/nested/b.bin")).unwrap(),
        bytes(B)
    );
    assert!(!output.join(".quark-partial").exists());
    for task in m.list().await {
        assert!(!m.store.task_dir(&task.id).join("data.part").exists());
    }
    m.shutdown().await.unwrap();
}

#[test]
fn accounts_sharing_a_root_never_remove_the_partial_directory_under_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::thread::scope(|scope| {
        for key in ["quark:a", "quark:b", "quark:c"] {
            let store =
                super::storage::Store::open_shared(&dir.path().join("out"), &work, key).unwrap();
            scope.spawn(move || {
                let id = uuid::Uuid::new_v4().to_string();
                for _ in 0..200 {
                    drop(store.create_data(&id).unwrap());
                    store.remove_data(&id).unwrap();
                }
            });
        }
    });
    assert!(!dir.path().join("out/.quark-partial").exists());
}
