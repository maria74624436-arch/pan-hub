use super::{
    api::{QuarkApi, DESKTOP_UA},
    manager::Manager,
    model::{ShareRef, Status},
    transfer::Crc64,
};
use axum::{
    body::Body,
    extract::{Query, State},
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
        Arc,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const FID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
struct Mock {
    base: String,
    bytes: Vec<u8>,
    mode: usize,
    auth: AtomicUsize,
    downloads: AtomicUsize,
    personal: AtomicUsize,
    ranges: AtomicUsize,
    delay: AtomicUsize,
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
async fn fixture(mode: usize) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = Arc::new(Mock {
        base,
        bytes: (0..600000).map(|n| (n % 251) as u8).collect(),
        mode,
        auth: AtomicUsize::new(0),
        downloads: AtomicUsize::new(0),
        personal: AtomicUsize::new(0),
        ranges: AtomicUsize::new(0),
        delay: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/1/clouddrive/share/sharepage/token", post(authorize))
        .route("/1/clouddrive/share/sharepage/detail", get(detail))
        .route("/1/clouddrive/file/share/download", post(download))
        .route("/1/clouddrive/file/download", post(personal))
        .route("/body", get(body))
        .with_state(mock.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { mock, server }
}
async fn authorize(State(m): State<Arc<Mock>>, Json(req): Json<Value>) -> Response {
    assert_eq!(req["pwd_id"], "test123");
    assert_eq!(req["support_visit_limit_private_share"], true);
    if m.mode == 10 {
        assert_eq!(req["passcode"], "private-passcode");
    }
    if m.mode == 20 && req["passcode"] != "Ab12" {
        return Json(json!({"code":41008,"data":null})).into_response();
    }
    let n = m.auth.fetch_add(1, Ordering::SeqCst) + 1;
    if m.mode == 11 {
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    if m.mode == 8 {
        return Json(json!({"code":0,"data":{}})).into_response();
    }
    if m.mode == 12 {
        return Json(json!({"code":41019,"data":null,"message":"do not expose stoken-secret"}))
            .into_response();
    }
    Json(json!({"code":0,"data":{"stoken":format!("stoken-secret-{n}")}})).into_response()
}
fn file(m: &Mock) -> Value {
    json!({"fid":if m.mode==2 && m.auth.load(Ordering::SeqCst)>1 {OTHER}else{FID},"file_name":"file.bin","size":m.bytes.len(),"dir":false,"share_fid_token":"file-token-secret"})
}
async fn detail(
    State(m): State<Arc<Mock>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    assert_eq!(
        q["stoken"],
        format!("stoken-secret-{}", m.auth.load(Ordering::SeqCst))
    );
    let parent = &q["pdir_fid"];
    let page = q["_page"].parse::<u32>().unwrap();
    let mut items = if parent == "0" {
        vec![json!({"fid":"dir","file_name":"folder","dir":true})]
    } else {
        vec![file(&m)]
    };
    match m.mode {
        3 if parent == "dir" => {
            items.push(json!({"fid":OTHER,"file_name":"file.bin","size":m.bytes.len(),"dir":false,"share_fid_token":"another"}));
        }
        4 if parent == "dir" => {
            items=(0..100).map(|n|json!({"fid":format!("repeated-{n}"),"file_name":format!("other-{n}"),"dir":false})).collect();
        }
        5 if parent == "dir" && page == 1 => {
            items=(0..100).map(|n|json!({"fid":format!("page-one-{n}"),"file_name":format!("other-{n}"),"dir":false})).collect();
        }
        6 if parent == "dir" => {
            items[0].as_object_mut().unwrap().remove("share_fid_token");
        }
        7 if parent == "0" => {
            items[0]["dir"] = json!(false);
        }
        9 if parent == "dir" => {
            items[0]["fid"] = json!(123);
        }
        14 if parent == "dir" => {
            items[0]["size"] = json!(m.bytes.len() + 1);
        }
        15 if parent == "dir" => {
            items=(0..100).map(|n|json!({"fid":format!("page-{page}-{n}"),"file_name":format!("other-{n}"),"dir":false})).collect();
        }
        16 if parent == "dir" && page == 1 => {
            items=(0..99).map(|n|json!({"fid":format!("page-one-{n}"),"file_name":format!("other-{n}"),"dir":false})).collect();
            items.push(file(&m));
        }
        16 if parent == "dir" && page == 2 => {
            items[0]["fid"] = json!(OTHER);
        }
        13 if parent == "dir" => {
            items[0]["file_name"] = json!("different.bin");
        }
        _ => {}
    }
    Json(json!({"code":0,"data":{"list":items}}))
}
async fn download(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers.get("user-agent").unwrap(), DESKTOP_UA);
    assert_eq!(
        req["stoken"],
        format!("stoken-secret-{}", m.auth.load(Ordering::SeqCst))
    );
    assert_eq!(req["fids_token"][0], "file-token-secret");
    m.downloads.fetch_add(1, Ordering::SeqCst);
    Json(
        json!({"code":0,"data":[{"fid":req["fids"][0],"file_name":"file.bin","size":m.bytes.len(),"range_size":262144,"md5":"ffffffffffffffffffffffffffffffff","download_url":format!("{}/body",m.base)}]}),
    )
}
async fn personal(State(m): State<Arc<Mock>>) -> StatusCode {
    m.personal.fetch_add(1, Ordering::SeqCst);
    StatusCode::INTERNAL_SERVER_ERROR
}
async fn body(State(m): State<Arc<Mock>>, headers: HeaderMap) -> Response {
    assert_eq!(headers.get("user-agent").unwrap(), DESKTOP_UA);
    assert!(!headers.contains_key("cookie"));
    let n = m.ranges.fetch_add(1, Ordering::SeqCst) + 1;
    if matches!(m.mode, 1 | 2) && n == 2 {
        return StatusCode::FORBIDDEN.into_response();
    }
    let delay = m.delay.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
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
    let mut crc = Crc64::default();
    crc.update(&m.bytes);
    Response::builder()
        .status(206)
        .header(
            "content-range",
            format!("bytes {start}-{end}/{}", m.bytes.len()),
        )
        .header("x-oss-hash-crc64ecma", crc.value().to_string())
        .header("etag", "\"share-v1\"")
        .body(Body::from(m.bytes[start..=end].to_vec()))
        .unwrap()
}
fn share() -> ShareRef {
    ShareRef {
        url: "https://pan.quark.cn/s/test123".into(),
        path: "folder/file.bin".into(),
    }
}
fn api(f: &Fixture) -> Arc<QuarkApi> {
    QuarkApi::mock(&f.mock.base)
}
async fn manager(dir: &std::path::Path, f: &Fixture) -> Arc<Manager> {
    Manager::open(dir, api(f), "quark:test".into())
        .await
        .unwrap()
}
async fn wait(
    m: &Manager,
    id: &str,
    predicate: impl Fn(&super::model::TaskView) -> bool,
) -> super::model::TaskView {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let t = m.get(id).await.unwrap();
            if predicate(&t) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
async fn terminal(m: &Manager, id: &str) -> super::model::TaskView {
    wait(m, id, |t| {
        matches!(t.status, Status::Failed | Status::Completed)
    })
    .await
}
async fn rejected(mode: usize) -> super::model::TaskView {
    let f = fixture(mode).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    let t = terminal(&m, &id).await;
    assert_eq!(t.status, Status::Failed);
    assert_eq!(f.mock.personal.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join("file.bin").exists());
    m.shutdown().await.unwrap();
    t
}
#[test]
fn canonical_share_reference_has_no_credentials_or_unsafe_path() {
    for url in [
        "https://pan.quark.cn/s/test123?pwd=secret",
        "http://pan.quark.cn/s/test123",
        "https://example.org/s/test123",
        "https://pan.quark.cn/s/test123/",
        "https://pan.quark.cn/s/",
        "https://user@pan.quark.cn/s/test123",
    ] {
        let mut s = share();
        s.url = url.into();
        assert!(s.pwd_id().is_err());
    }
    for path in ["", "/file", "file/", "a//b", "a/../b", "a/./b", "a\\b"] {
        let mut s = share();
        s.path = path.into();
        assert!(s.pwd_id().is_err());
    }
    share().pwd_id().unwrap();
}
#[tokio::test]
async fn shared_file_has_durable_reference_and_no_permission_tokens() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    let t = terminal(&m, &id).await;
    assert_eq!(t.status, Status::Completed, "{:?}", t.error);
    assert_eq!(t.source.remote_id, FID);
    assert_eq!(t.source.share, Some(share()));
    let text =
        fs::read_to_string(dir.path().join(".quark-work").join(&id).join("task.json")).unwrap();
    assert!(text.contains("\"version\":2"));
    for secret in [
        "stoken-secret",
        "file-token-secret",
        "passcode",
        "download_url",
    ] {
        assert!(!text.contains(secret));
    }
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 1);
    assert_eq!(f.mock.personal.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Completed);
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn expired_share_link_reauthorizes_without_personal_fallback() {
    let f = fixture(1).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 2);
    assert_eq!(f.mock.downloads.load(Ordering::SeqCst), 2);
    assert_eq!(f.mock.personal.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn changed_shared_fid_cannot_resume() {
    let t = rejected(2).await;
    assert_eq!(t.downloaded_size, 262144);
}
#[tokio::test]
async fn duplicate_share_names_are_ambiguous() {
    rejected(3).await;
}
#[tokio::test]
async fn repeated_page_is_rejected() {
    rejected(4).await;
}
#[tokio::test]
async fn missing_file_permission_token_is_rejected() {
    rejected(6).await;
}
#[tokio::test]
async fn intermediate_file_cannot_be_a_directory() {
    rejected(7).await;
}
#[tokio::test]
async fn missing_share_authorization_is_rejected() {
    rejected(8).await;
}
#[tokio::test]
async fn share_fid_must_be_a_string() {
    rejected(9).await;
}
#[tokio::test]
async fn api_failure_does_not_echo_share_tokens() {
    let t = rejected(12).await;
    assert!(!t.error.unwrap().contains("stoken-secret"));
}
#[tokio::test]
async fn missing_exact_path_is_not_guessed() {
    rejected(13).await;
}
#[tokio::test]
async fn exact_path_searches_past_a_full_page() {
    let f = fixture(5).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn directory_leaf_cannot_create_a_file_download() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let mut s = share();
    s.path = "folder".into();
    let id = m.create_share(s).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Failed);
    assert_eq!(f.mock.downloads.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn passcode_is_loaded_only_from_private_session() {
    let f = fixture(10).await;
    let dir = tempfile::tempdir().unwrap();
    let api = QuarkApi::new(
        json!({"api_base":f.mock.base,"cookie":"__pus=test","share_passcodes":{"test123":"private-passcode"}}),
        None,
        true,
    )
    .unwrap();
    let m = Manager::open(dir.path(), api, "quark:test".into())
        .await
        .unwrap();
    let id = m.create_share(share()).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    let text =
        fs::read_to_string(dir.path().join(".quark-work").join(&id).join("task.json")).unwrap();
    assert!(!text.contains("private-passcode"));
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn command_passcode_is_persisted_only_after_successful_share_authorization() {
    let f = fixture(10).await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let raw = json!({"api_base":f.mock.base,"cookie":"__pus=test","share_passcodes":{"previous":"old-code"}});
    super::storage::atomic_json(&session, &raw).unwrap();
    let api = QuarkApi::new(raw, Some(session.clone()), true).unwrap();
    api.authorize_command_share("test123", "private-passcode", &CancellationToken::new())
        .await
        .unwrap();
    let saved: Value =
        serde_json::from_slice(&super::storage::read_private(&session).unwrap()).unwrap();
    assert_eq!(saved["share_passcodes"]["test123"], "private-passcode");
    assert_eq!(saved["share_passcodes"]["previous"], "old-code");
    drop(api);
    let failing = fixture(12).await;
    let raw = json!({"api_base":failing.mock.base,"cookie":"__pus=test","share_passcodes":{"test123":"keep"}});
    super::storage::atomic_json(&session, &raw).unwrap();
    let before = fs::read(&session).unwrap();
    let api = QuarkApi::new(raw, Some(session.clone()), true).unwrap();
    assert!(api
        .authorize_command_share("test123", "do-not-save", &CancellationToken::new())
        .await
        .is_err());
    assert_eq!(fs::read(session).unwrap(), before);
}

#[tokio::test]
async fn command_resolution_route_requires_web_auth_and_current_account() {
    let f = fixture(0).await;
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(dir.path(), &f).await;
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
    let app = super::routes::router(manager.clone(), auth).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/share-command/resolve",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .post(&url)
            .json(&json!({"command":"/~abcdef~:/"}))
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
            .json(&json!({"command":"/~abcdef~:/"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        409
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("x-quark-account", "default")
            .json(&json!({"command":"JuJV"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        400
    );
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 0);
    let base = url.trim_end_matches("/share-command/resolve");
    for (path, body) in [
        ("/shares/recognize", json!({"text":"Ab12"})),
        (
            "/shares/browse",
            json!({"url":"https://pan.quark.cn/s/test123","path":"../outside"}),
        ),
    ] {
        assert_eq!(
            client
                .post(format!("{base}{path}"))
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            419
        );
        assert_eq!(
            client
                .post(format!("{base}{path}"))
                .bearer_auth(&token)
                .header("x-quark-account", "stale")
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            409
        );
        assert_eq!(
            client
                .post(format!("{base}{path}"))
                .bearer_auth(&token)
                .header("x-quark-account", "default")
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            400
        );
    }
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 0);
    server.abort();
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn imported_share_browses_without_downloading_then_uses_the_existing_download_engine() {
    use super::share_import::{BrowseRequest, RecognizeRequest};
    let f = fixture(20).await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let raw = json!({"api_base":f.mock.base,"cookie":"__pus=test"});
    super::storage::atomic_json(&session, &raw).unwrap();
    let api = QuarkApi::new(raw, Some(session.clone()), true).unwrap();
    let cancel = CancellationToken::new();
    let failed = api
        .recognize_shares(
            RecognizeRequest {
                text: "https://pan.quark.cn/s/test123".into(),
                passcode: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert!(failed.shares[0].error.as_ref().unwrap().contains("提取码"));
    assert!(
        serde_json::from_slice::<Value>(&fs::read(&session).unwrap())
            .unwrap()
            .get("share_passcodes")
            .is_none()
    );
    let parsed = api
        .recognize_shares(
            RecognizeRequest {
                text: "分享\n链接：https://pan.quark.cn/s/test123?pwd=Ab12\n提取码：Ab12".into(),
                passcode: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert!(parsed.shares[0].error.is_none());
    assert!(parsed.shares[0].has_passcode);
    let public = serde_json::to_string(&parsed).unwrap();
    assert!(!public.contains("Ab12"));
    assert!(!public.contains("stoken"));
    let root = api
        .browse_share(
            BrowseRequest {
                url: share().url,
                path: String::new(),
                page: 1,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(root.entries[0].path, "folder");
    assert!(root.entries[0].is_dir);
    let folder = api
        .browse_share(
            BrowseRequest {
                url: share().url,
                path: "folder".into(),
                page: 1,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(folder.entries[0].path, "folder/file.bin");
    assert!(!folder.entries[0].is_dir);
    assert_eq!(f.mock.downloads.load(Ordering::SeqCst), 0);
    assert_eq!(f.mock.ranges.load(Ordering::SeqCst), 0);
    for path in ["../outside", "folder/../outside"] {
        assert!(api
            .browse_share(
                BrowseRequest {
                    url: share().url,
                    path: path.into(),
                    page: 1
                },
                &cancel
            )
            .await
            .is_err());
    }
    drop(api);
    let raw = serde_json::from_slice(&super::storage::read_private(&session).unwrap()).unwrap();
    let api = QuarkApi::new(raw, Some(session), true).unwrap();
    let manager = Manager::open(&dir.path().join("downloads"), api, "quark:test".into())
        .await
        .unwrap();
    let id = manager.create_share(share()).await.unwrap();
    assert_eq!(terminal(&manager, &id).await.status, Status::Completed);
    assert_eq!(
        fs::read(dir.path().join("downloads/file.bin")).unwrap(),
        f.mock.bytes
    );
    let record = fs::read_to_string(
        dir.path()
            .join("downloads/.quark-work")
            .join(&id)
            .join("task.json"),
    )
    .unwrap();
    assert!(!record.contains("Ab12"));
    assert!(!record.contains("stoken-secret"));
    assert_eq!(f.mock.personal.load(Ordering::SeqCst), 0);
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn blocked_share_authorization_can_be_paused() {
    let f = fixture(11).await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    while f.mock.auth.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    tokio::time::timeout(Duration::from_secs(1), m.pause(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.get(&id).await.unwrap().status, Status::Paused);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn share_restart_reauthorizes_and_keeps_committed_prefix() {
    let f = fixture(0).await;
    f.mock.delay.store(50, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let id = m.create_share(share()).await.unwrap();
    wait(&m, &id, |t| t.downloaded_size > 0).await;
    m.pause(&id).await.unwrap();
    let committed = m.get(&id).await.unwrap().downloaded_size;
    assert!(committed < 600000);
    m.shutdown().await.unwrap();
    drop(m);
    let m = manager(dir.path(), &f).await;
    assert_eq!(m.get(&id).await.unwrap().status, Status::Paused);
    m.resume(&id).await.unwrap();
    assert_eq!(terminal(&m, &id).await.status, Status::Completed);
    assert_eq!(f.mock.auth.load(Ordering::SeqCst), 2);
    assert_eq!(f.mock.personal.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn share_http_dto_rejects_secrets_and_arbitrary_context() {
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
    let url = format!("http://{}/downloads/share", listener.local_addr().unwrap());
    let app = super::routes::router(m.clone(), auth).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = reqwest::Client::new();
    for extra in ["passcode", "stoken", "fid", "download_url", "session_path"] {
        let mut body = json!({"url":share().url,"path":share().path});
        body[extra] = json!("untrusted");
        assert_eq!(
            c.post(&url)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            422
        );
    }
    assert!(m.list().await.is_empty());
    let response = c.post(&url).json(&share()).send().await.unwrap();
    assert!(response.status().is_success());
    let v: Value = response.json().await.unwrap();
    let id = v["data"].as_str().unwrap();
    assert_eq!(terminal(&m, id).await.status, Status::Completed);
    m.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn listed_and_resolved_share_sizes_must_match() {
    rejected(14).await;
}
#[tokio::test]
async fn share_search_has_a_page_budget() {
    rejected(15).await;
}
#[tokio::test]
async fn first_match_is_not_accepted_before_checking_later_pages() {
    rejected(16).await;
}
