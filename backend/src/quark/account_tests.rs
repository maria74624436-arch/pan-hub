use super::*;
use axum::{
    body::Body,
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use std::{
    fs,
    sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
};
use tokio::sync::Notify;

struct Mock {
    base: String,
    polls: AtomicUsize,
    creates: AtomicUsize,
    infos: AtomicUsize,
    members: AtomicUsize,
    status: AtomicI64,
    qr_user_b: AtomicBool,
    qr_invalid: AtomicBool,
    block_data: AtomicBool,
    data_called: AtomicBool,
    data_gate: Notify,
    block_info: AtomicBool,
    info_called: AtomicBool,
    info_gate: Notify,
    marker_changed: AtomicBool,
    detailed: AtomicBool,
    logouts: AtomicUsize,
    logout_failures: AtomicUsize,
    logout_ignored: AtomicBool,
    logout_cookies: std::sync::Mutex<Vec<String>>,
    revoked: std::sync::Mutex<Vec<&'static str>>,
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
async fn fixture() -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = Arc::new(Mock {
        base,
        polls: AtomicUsize::new(0),
        creates: AtomicUsize::new(0),
        infos: AtomicUsize::new(0),
        members: AtomicUsize::new(0),
        status: AtomicI64::new(50004001),
        qr_user_b: AtomicBool::new(false),
        qr_invalid: AtomicBool::new(false),
        block_data: AtomicBool::new(false),
        data_called: AtomicBool::new(false),
        data_gate: Notify::new(),
        block_info: AtomicBool::new(false),
        info_called: AtomicBool::new(false),
        info_gate: Notify::new(),
        marker_changed: AtomicBool::new(false),
        detailed: AtomicBool::new(false),
        logouts: AtomicUsize::new(0),
        logout_failures: AtomicUsize::new(0),
        logout_ignored: AtomicBool::new(false),
        logout_cookies: std::sync::Mutex::new(Vec::new()),
        revoked: std::sync::Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/cas/ajax/getTokenForQrcodeLogin", get(create_qr))
        .route("/cas/ajax/getServiceTicketByQrcodeToken", get(poll_qr))
        .route("/account/info", get(info))
        .route("/account/logout", get(sign_out))
        .route("/1/clouddrive/member", get(member))
        .route("/1/clouddrive/file/download", post(file_ticket))
        .route("/body", get(body))
        .with_state(mock.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { mock, server }
}
async fn create_qr(
    State(m): State<Arc<Mock>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    assert_eq!(q["client_id"], "532");
    assert_eq!(q["v"], "1.2");
    assert!(uuid::Uuid::parse_str(&q["request_id"]).is_ok());
    let n = m.creates.fetch_add(1, Ordering::SeqCst) + 1;
    let mut r = Json(
        json!({"status":2000000,"data":{"members":{"token":format!("private-qr-token-{n}")}}}),
    )
    .into_response();
    r.headers_mut().insert(
        "set-cookie",
        "cas-flow=private-flow-cookie; Path=/".parse().unwrap(),
    );
    r
}
async fn poll_qr(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    m.polls.fetch_add(1, Ordering::SeqCst);
    assert!(q["token"].starts_with("private-qr-token-"));
    assert_eq!(q["client_id"], "532");
    assert!(headers
        .get("cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("cas-flow=private-flow-cookie"));
    let status = m.status.load(Ordering::SeqCst);
    Json(
        json!({"status":status,"data":{"members":{"service_ticket":if m.qr_invalid.load(Ordering::SeqCst){"private-invalid-st"}else if m.qr_user_b.load(Ordering::SeqCst){"private-st-b"}else{"private-st-a"}}}}),
    )
}
fn cookie_user(headers: &HeaderMap) -> Option<&'static str> {
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if cookie.contains("__pus=account-a") {
        Some("a")
    } else if cookie.contains("__pus=account-b") {
        Some("b")
    } else {
        None
    }
}
/// A revoked session stops authenticating until that user signs in again.
fn user(m: &Mock, headers: &HeaderMap) -> Option<&'static str> {
    cookie_user(headers).filter(|who| !m.revoked.lock().unwrap().contains(who))
}
/// Mirrors the official web sign-out: 302 back to the callback, clearing auth cookies.
async fn sign_out(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    m.logouts.fetch_add(1, Ordering::SeqCst);
    assert_eq!(q["callback"], "https://pan.quark.cn/");
    m.logout_cookies.lock().unwrap().push(
        headers
            .get("cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .into(),
    );
    if m.logout_failures
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
    {
        return axum::http::StatusCode::BAD_GATEWAY.into_response();
    }
    if !m.logout_ignored.load(Ordering::SeqCst) {
        if let Some(who) = cookie_user(&headers) {
            m.revoked.lock().unwrap().push(who);
        }
    }
    let mut r = axum::http::StatusCode::FOUND.into_response();
    r.headers_mut()
        .insert("location", "https://pan.quark.cn/".parse().unwrap());
    r.headers_mut()
        .insert("set-cookie", "__pus=; Path=/; Max-Age=0".parse().unwrap());
    r
}
async fn info(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    m.infos.fetch_add(1, Ordering::SeqCst);
    m.info_called.store(true, Ordering::SeqCst);
    if m.block_info.load(Ordering::SeqCst) {
        m.info_gate.notified().await;
    }
    let who = match q.get("st").map(String::as_str) {
        Some("private-st-a") => Some("a"),
        Some("private-st-b") => Some("b"),
        Some(_) => None,
        None => user(&m, &headers),
    };
    if q.contains_key("st") {
        if let Some(who) = who {
            m.revoked.lock().unwrap().retain(|r| *r != who);
        }
    }
    match who {
        Some(who)=>{
            let mut response=Json(json!({"success":true,"code":"OK","data":{"nickname":if who=="a"{"Alice"}else{"Bob"},"mobilekps":"private-mobilekps-never-project","avatarUri":"http://image.quark.cn/mock-avatar.png"}})).into_response();
            response.headers_mut().append("set-cookie",format!("__pus=account-{who}; Path=/").parse().unwrap());
            response.headers_mut().append("set-cookie",format!("__puus=private-session-{who}; Path=/").parse().unwrap());response
        }
        None=>Json(json!({"success":false,"code":"NOT_LOGIN","message":"sensitive-provider-response-must-not-echo"})).into_response(),
    }
}
async fn member(State(m): State<Arc<Mock>>, headers: HeaderMap) -> Json<Value> {
    m.members.fetch_add(1, Ordering::SeqCst);
    match user(&m, &headers) {
        Some(who) => {
            let mut data = json!({"uhx6":if who=="b"||m.marker_changed.load(Ordering::SeqCst){"BBBBBB"}else{"AAAAAA"},"created_at":if who=="a"{1234567890000u64}else{1234567891000u64}});
            if m.detailed.load(Ordering::SeqCst) {
                data["member_type"] = json!(if who == "a" { "NORMAL" } else { "SUPER_VIP" });
                data["super_vip_exp_at"] = json!(1893456000000i64);
                data["total_capacity"] = json!(6601096298496u64);
                data["use_capacity"] = json!(1024);
            }
            Json(json!({"code":0,"data":data}))
        }
        None => Json(json!({"code":31001,"data":null})),
    }
}
async fn file_ticket(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Json<Value> {
    Json(
        json!({"code":0,"data":[{"fid":body["fids"][0],"file_name":"job.bin","size":4,"download_url":format!("{}/body",m.base),"range_size":4,"md5":"ffffffffffffffffffffffffffffffff"}]}),
    )
}
async fn body(State(m): State<Arc<Mock>>) -> Response {
    m.data_called.store(true, Ordering::SeqCst);
    if m.block_data.load(Ordering::SeqCst) {
        m.data_gate.notified().await;
    }
    let mut crc = super::super::transfer::Crc64::default();
    crc.update(b"data");
    Response::builder()
        .status(206)
        .header("content-range", "bytes 0-3/4")
        .header("content-length", "4")
        .header("x-oss-hash-crc64ecma", crc.value().to_string())
        .body(Body::from("data"))
        .unwrap()
}
fn raw(f: &Fixture, cookie: &str) -> Value {
    json!({"api_base":f.mock.base,"cookie":cookie,"headers":{"User-Agent":"Mozilla/5.0","Cookie":cookie},"params":{}})
}
async fn manager(root: &std::path::Path, f: &Fixture, cookie: &str) -> Arc<Manager> {
    Manager::open(
        root,
        QuarkApi::new(raw(f, cookie), None, true).unwrap(),
        "quark:account-tests".into(),
    )
    .await
    .unwrap()
}
async fn persistent(
    root: &std::path::Path,
    session: &std::path::Path,
    f: &Fixture,
    cookie: &str,
) -> Arc<Manager> {
    let value = raw(f, cookie);
    storage::atomic_json(session, &value).unwrap();
    Manager::open(
        root,
        QuarkApi::new(value, Some(session.into()), true).unwrap(),
        "quark:account-tests".into(),
    )
    .await
    .unwrap()
}
async fn ready_qr(m: &Manager, f: &Fixture, who: &str) -> Result<String> {
    let qr = m.begin_account_login("owner".into()).await?;
    f.mock.qr_user_b.store(who == "b", Ordering::SeqCst);
    f.mock.qr_invalid.store(who == "invalid", Ordering::SeqCst);
    f.mock.status.store(2000000, Ordering::SeqCst);
    let view = m.poll_account_login(&qr.id, "owner").await?;
    if view.state != "ready" {
        return Err(Error::AccountRequired);
    }
    Ok(qr.id)
}
async fn qr_sign_in(m: &Manager, f: &Fixture, who: &str) -> Result<AccountView> {
    let id = ready_qr(m, f, who).await?;
    m.apply_account_login(&id, "owner").await?;
    Ok(m.view(None, None))
}
async fn pool_qr_sign_in(
    pool: &super::super::accounts::AccountPool,
    f: &Fixture,
    who: &str,
    expected: Option<&str>,
) -> Result<LoginView> {
    let id = {
        let active = pool.active(expected).await?;
        ready_qr(&active, f, who).await?
    };
    pool.apply_qr(&id, "owner", expected).await
}

async fn wait_data(f: &Fixture) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !f.mock.data_called.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn finish(m: &Manager, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let task = m.get(id).await.unwrap();
            if task.status == super::super::model::Status::Completed {
                return;
            }
            assert_ne!(
                task.status,
                super::super::model::Status::Failed,
                "{:?}",
                task.error
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn missing_session_bootstraps_private_logged_out_state_without_upstream_requests() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    let api = QuarkApi::load_or_initialize(file.clone()).unwrap();
    let m = Manager::open(&dir.path().join("data"), api, "quark:new".into())
        .await
        .unwrap();
    assert_eq!(m.account_status(false).await.unwrap().state, "logged_out");
    assert!(matches!(
        m.create("fid".into()).await,
        Err(Error::AccountRequired)
    ));
    let value: Value = serde_json::from_slice(&storage::read_private(&file).unwrap()).unwrap();
    assert_eq!(value["cookie"], "");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn existing_broken_session_is_never_reinitialized() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    storage::create_json(&file, &json!({"cookie":""})).unwrap();
    fs::write(&file, b"broken").unwrap();
    assert!(QuarkApi::load_or_initialize(file.clone()).is_err());
    assert_eq!(fs::read(file).unwrap(), b"broken");
}
#[tokio::test]
async fn status_verifies_profile_and_pins_server_identity_without_exposing_secrets() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(
        dir.path(),
        &f,
        "__pus=account-a; grey-id.sig=ignored; __kps=untrusted-tracking",
    )
    .await;
    let view = m.account_status(false).await.unwrap();
    assert_eq!(view.state, "logged_in");
    assert_eq!(view.profile.as_ref().unwrap().nickname, "Alice");
    assert!(m.store.account_binding().unwrap().is_some());
    let value = serde_json::to_string(&view).unwrap();
    for secret in [
        "account-a",
        "private-session",
        "mobilekps",
        "untrusted-tracking",
        "AAAAAA",
    ] {
        assert!(!value.contains(secret));
    }
    m.account_status(false).await.unwrap();
    assert_eq!(f.mock.infos.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn malformed_headers_and_duplicate_cookie_names_are_rejected_before_network() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    for value in [
        "__pus=a\r\nX-Header: bad",
        "__pus=a; __pus=b",
        "not-a-cookie",
    ] {
        assert!(cookie_map(value).is_err());
    }
    assert_eq!(f.mock.infos.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn qr_creation_returns_only_an_image_and_local_attempt_id() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let qr = m.begin_account_login("owner".into()).await.unwrap();
    assert_eq!(qr.state, "waiting");
    assert!(qr
        .image_data
        .as_ref()
        .unwrap()
        .starts_with("data:image/svg+xml;base64,"));
    let value = serde_json::to_string(&qr).unwrap();
    assert!(!value.contains("private-qr-token"));
    assert!(!value.contains("private-flow-cookie"));
    assert!(uuid::Uuid::parse_str(&qr.id).is_ok());
    assert_eq!(m.api.account_snapshot().has_session, false);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn polling_reuses_the_cas_cookie_jar_and_throttles_requests() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let qr = m.begin_account_login("owner".into()).await.unwrap();
    assert_eq!(
        m.poll_account_login(&qr.id, "owner").await.unwrap().state,
        "waiting"
    );
    m.poll_account_login(&qr.id, "owner").await.unwrap();
    assert_eq!(f.mock.polls.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn qr_confirmation_installs_cookies_only_after_explicit_apply() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let m = persistent(&dir.path().join("data"), &session, &f, "").await;
    let qr = m.begin_account_login("owner".into()).await.unwrap();
    f.mock.status.store(2000000, Ordering::SeqCst);
    let ready = m.poll_account_login(&qr.id, "owner").await.unwrap();
    assert_eq!(ready.state, "ready");
    assert!(!m.api.account_snapshot().has_session);
    let done = m.apply_account_login(&qr.id, "owner").await.unwrap();
    assert_eq!(done.state, "succeeded");
    assert!(m.api.account_snapshot().has_session);
    let view = m.account_status(false).await.unwrap();
    assert_eq!(view.profile.as_ref().unwrap().nickname, "Alice");
    assert_eq!(
        view.profile.as_ref().unwrap().avatar_url.as_deref(),
        Some("https://image.quark.cn/mock-avatar.png")
    );
    let value = serde_json::to_string(&done).unwrap();
    assert!(!value.contains("private-st-"));
    assert!(!value.contains("private-session"));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn qr_cancel_and_refresh_invalidate_previous_attempts() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let old = m.begin_account_login("owner".into()).await.unwrap();
    let next = m.begin_account_login("owner".into()).await.unwrap();
    assert!(matches!(
        m.poll_account_login(&old.id, "owner").await,
        Err(Error::NotFound)
    ));
    m.cancel_account_login(&next.id, "owner").await.unwrap();
    assert!(matches!(
        m.apply_account_login(&next.id, "owner").await,
        Err(Error::NotFound)
    ));
    assert!(!m.api.account_snapshot().has_session);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn qr_attempts_are_owned_by_the_initiating_web_token() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let qr = m.begin_account_login("one".into()).await.unwrap();
    assert!(matches!(
        m.poll_account_login(&qr.id, "two").await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        m.cancel_account_login(&qr.id, "two").await,
        Err(Error::NotFound)
    ));
    assert!(m.begin_account_login("two".into()).await.is_err());
    assert_eq!(f.mock.polls.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn provider_or_local_expiration_removes_the_qr_and_prevents_apply() {
    for local in [true, false] {
        let f = fixture().await;
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path(), &f, "").await;
        let qr = m.begin_account_login("owner".into()).await.unwrap();
        if local {
            m.login.lock().await.as_mut().unwrap().created =
                Instant::now() - Duration::from_secs(QR_LIFETIME + 1);
        } else {
            f.mock.status.store(50004002, Ordering::SeqCst);
        }
        let view = m.poll_account_login(&qr.id, "owner").await.unwrap();
        assert_eq!(view.state, "expired");
        assert!(view.image_data.is_none());
        assert!(m.apply_account_login(&qr.id, "owner").await.is_err());
        assert!(!m.api.account_snapshot().has_session);
        m.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn refreshed_qr_login_cannot_be_overwritten_by_an_older_attempt() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let qr = m.begin_account_login("owner".into()).await.unwrap();
    qr_sign_in(&m, &f, "b").await.unwrap();
    f.mock.status.store(2000000, Ordering::SeqCst);
    assert!(matches!(
        m.poll_account_login(&qr.id, "owner").await,
        Err(Error::NotFound)
    ));
    assert_eq!(m.api.account_snapshot().profile.unwrap().nickname, "Bob");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn switching_accounts_is_allowed_only_without_existing_tasks() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    let old = m.account_status(false).await.unwrap();
    fs::write(dir.path().join("keep.txt"), b"keep").unwrap();
    let new = qr_sign_in(&m, &f, "b").await.unwrap();
    assert_ne!(
        old.profile.unwrap().fingerprint,
        new.profile.unwrap().fingerprint
    );
    assert_eq!(fs::read(dir.path().join("keep.txt")).unwrap(), b"keep");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn a_different_account_cannot_take_over_paused_checkpoints() {
    let f = fixture().await;
    f.mock.block_data.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let id = m.create("opaque-file".into()).await.unwrap();
    wait_data(&f).await;
    m.pause_all().await.unwrap();
    let binding = m.store.account_binding().unwrap();
    assert!(qr_sign_in(&m, &f, "b").await.is_err());
    assert_eq!(m.store.account_binding().unwrap(), binding);
    assert_eq!(m.api.account_snapshot().profile.unwrap().nickname, "Alice");
    assert_eq!(
        m.get(&id).await.unwrap().status,
        super::super::model::Status::Paused
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn a_confirmed_qr_for_another_account_cannot_take_over_tasks() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let id = m.create("fid".into()).await.unwrap();
    m.pause_all().await.unwrap();
    let qr = m.begin_account_login("owner".into()).await.unwrap();
    f.mock.qr_user_b.store(true, Ordering::SeqCst);
    f.mock.status.store(2000000, Ordering::SeqCst);
    assert_eq!(
        m.poll_account_login(&qr.id, "owner").await.unwrap().state,
        "ready"
    );
    assert!(m.apply_account_login(&qr.id, "owner").await.is_err());
    assert_eq!(m.api.account_snapshot().profile.unwrap().nickname, "Alice");
    assert!(m.get(&id).await.is_ok());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn session_mutation_is_rejected_while_a_download_writer_is_active() {
    let f = fixture().await;
    f.mock.block_data.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    m.create("fid".into()).await.unwrap();
    wait_data(&f).await;
    assert!(qr_sign_in(&m, &f, "a").await.is_err());
    assert!(m.logout_account().await.is_err());
    assert!(m.begin_account_login("owner".into()).await.is_err());
    assert!(m.api.account_snapshot().has_session);
    m.pause_all().await.unwrap();
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn logout_clears_header_fallbacks_and_same_account_can_resume_after_restart() {
    let f = fixture().await;
    f.mock.block_data.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let session = dir.path().join("session.json");
    let m = persistent(&data, &session, &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let id = m.create("fid".into()).await.unwrap();
    wait_data(&f).await;
    m.pause_all().await.unwrap();
    let view = m.logout_account().await.unwrap();
    assert_eq!(view.state, "logged_out");
    let saved: Value = serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap();
    assert_eq!(saved["cookie"], "");
    assert!(!saved["headers"]
        .as_object()
        .unwrap()
        .keys()
        .any(|k| k.eq_ignore_ascii_case("cookie")));
    assert!(matches!(m.resume(&id).await, Err(Error::AccountRequired)));
    m.shutdown().await.unwrap();
    drop(m);
    let value: Value = serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap();
    let m = Manager::open(
        &data,
        QuarkApi::new(value, Some(session.clone()), true).unwrap(),
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    qr_sign_in(&m, &f, "a").await.unwrap();
    f.mock.block_data.store(false, Ordering::SeqCst);
    f.mock.data_gate.notify_waiters();
    m.resume(&id).await.unwrap();
    finish(&m, &id).await;
    assert_eq!(fs::read(data.join("job.bin")).unwrap(), b"data");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn a_slow_account_check_does_not_block_pause_acknowledgement() {
    let f = fixture().await;
    f.mock.block_data.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.create("fid".into()).await.unwrap();
    wait_data(&f).await;
    f.mock.block_info.store(true, Ordering::SeqCst);
    let active = m.clone();
    let check = tokio::spawn(async move { active.account_status(true).await });
    while !f.mock.info_called.load(Ordering::SeqCst) {
        tokio::task::yield_now().await;
    }
    tokio::time::timeout(Duration::from_secs(1), m.pause_all())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.runtime().active_files, 0);
    f.mock.info_gate.notify_waiters();
    assert_eq!(check.await.unwrap().unwrap().state, "logged_in");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn missing_legacy_binding_and_expired_cookie_do_not_allow_checkpoint_adoption() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=invalid").await;
    let id = m.create("fid".into()).await.unwrap();
    m.pause_all().await.unwrap();
    assert!(qr_sign_in(&m, &f, "b").await.is_err());
    assert!(m.get(&id).await.is_ok());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn corrupt_account_binding_is_not_reset_on_startup() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    m.shutdown().await.unwrap();
    drop(m);
    let path = dir.path().join(".quark-work/account.json");
    fs::write(&path, b"broken").unwrap();
    assert!(Manager::open(
        dir.path(),
        QuarkApi::mock(&f.mock.base),
        "quark:account-tests".into()
    )
    .await
    .is_err());
    assert_eq!(fs::read(path).unwrap(), b"broken");
}
#[tokio::test]
async fn login_routes_require_web_auth_scope_tokens_and_never_cache_images() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "").await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig {
            enabled: true,
            mode: crate::web_auth::AuthMode::Password,
        },
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let a = auth
        .token_service
        .generate_token_pair()
        .unwrap()
        .access_token;
    let b = auth
        .token_service
        .generate_token_pair()
        .unwrap()
        .access_token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = super::super::routes::router(m.clone(), auth).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = Client::new();
    assert_eq!(
        c.post(format!("{url}/quark-account/login"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    assert_eq!(f.mock.creates.load(Ordering::SeqCst), 0);
    let response = c
        .post(format!("{url}/quark-account/login"))
        .bearer_auth(&a)
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    let body: Value = response.json().await.unwrap();
    let id = body["data"]["id"].as_str().unwrap();
    assert_eq!(
        c.get(format!("{url}/quark-account/login/{id}"))
            .bearer_auth(&b)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );
    assert_eq!(
        c.post(format!("{url}/quark-account/cookie"))
            .bearer_auth(&a)
            .json(&json!({"cookie":"removed-feature"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );
    for authenticated in [false, true] {
        let request = c
            .post(format!("{url}/quark-account/cookie"))
            .json(&json!({"cookie":"__pus=account-a"}));
        let request = if authenticated {
            request.bearer_auth(&a)
        } else {
            request
        };
        assert_eq!(request.send().await.unwrap().status().as_u16(), 404);
    }
    assert_eq!(
        c.delete(format!("{url}/quark-account/login/{id}"))
            .bearer_auth(&a)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    m.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn expired_cookie_is_reported_and_blocks_new_download_admission() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=invalid").await;
    let view = m.account_status(true).await.unwrap();
    assert_eq!(view.state, "expired");
    assert!(matches!(
        m.create("fid".into()).await,
        Err(Error::AccountRequired)
    ));
    assert!(!serde_json::to_string(&view)
        .unwrap()
        .contains("sensitive-provider"));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn private_save_failure_keeps_the_previous_cookie_and_profile_in_memory() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let m = persistent(&dir.path().join("data"), &session, &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let saved = fs::read(&session).unwrap();
    fs::remove_file(&session).unwrap();
    fs::create_dir(&session).unwrap();
    assert!(qr_sign_in(&m, &f, "b").await.is_err());
    assert_eq!(m.api.account_snapshot().profile.unwrap().nickname, "Alice");
    assert!(m
        .api
        .session
        .lock()
        .await
        .config
        .cookie
        .contains("account-a"));
    fs::remove_dir(&session).unwrap();
    fs::write(&session, saved).unwrap();
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn authenticated_server_identity_changes_fail_closed_when_tasks_exist() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let id = m.create("fid".into()).await.unwrap();
    m.pause_all().await.unwrap();
    *m.account_cache.lock().await = None;
    f.mock.marker_changed.store(true, Ordering::SeqCst);
    assert_eq!(m.account_status(true).await.unwrap().state, "mismatch");
    assert!(m.resume(&id).await.is_err());
    assert_eq!(m.logout_account().await.unwrap().state, "logged_out");
    assert!(m.store.account_binding().unwrap().is_some());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn scan_in_progress_rejects_an_account_install_without_changing_the_session() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f, "__pus=account-a").await;
    m.account_status(false).await.unwrap();
    let _scan = m.scans.lock().await;
    assert!(qr_sign_in(&m, &f, "b").await.is_err());
    assert_eq!(m.api.account_snapshot().profile.unwrap().nickname, "Alice");
    drop(_scan);
    m.shutdown().await.unwrap();
}
#[tokio::test]
#[ignore = "manual account browser fixture"]
async fn account_browser_fixture() {
    let Ok(file) = std::env::var("QUARK_ACCOUNT_UI_INFO") else {
        return;
    };
    let f = fixture().await;
    f.mock.status.store(2000000, Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let m = manager(root.path(), &f, "").await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let frontend = std::path::PathBuf::from(std::env::var("QUARK_ACCOUNT_UI_DIST").unwrap());
    let app = Router::new()
        .nest(
            "/api/v1",
            super::super::routes::router(m, auth.clone()).await,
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
        file,
        json!({"port":listener.local_addr().unwrap().port(),"root":root.path()}).to_string(),
    )
    .unwrap();
    axum::serve(listener, app).await.unwrap();
}

// Multi-account tests reuse authenticated provider fixtures; no real account or SMS is used.
async fn pool_fixture(
    dir: &std::path::Path,
    f: &Fixture,
) -> (Arc<super::super::accounts::AccountPool>, Arc<Manager>) {
    let legacy = persistent(
        &dir.join("legacy"),
        &dir.join("session.json"),
        f,
        "__pus=account-a",
    )
    .await;
    legacy.account_status(false).await.unwrap();
    let pool = super::super::accounts::AccountPool::open(legacy.clone(), &dir.join("accounts"))
        .await
        .unwrap();
    (pool, legacy)
}
fn pool_json(pool: &super::super::accounts::AccountsView) -> Value {
    serde_json::to_value(pool).unwrap()
}

#[tokio::test]
async fn saved_metadata_refresh_and_phone_notes_never_switch_accounts_or_open_download_workspaces()
{
    use super::super::{accounts::AccountPool, storage::Store};
    let f = fixture().await;
    f.mock.detailed.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let note = pool
        .set_phone_note("default", "13800001234", Some("default"))
        .await
        .unwrap();
    assert_eq!(note.phone.unwrap().number, "138****1234");
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(pool
        .active(None)
        .await
        .unwrap()
        .api
        .account_snapshot()
        .profile
        .unwrap()
        .phone
        .is_none());
    pool.switch("default", Some(&b)).await.unwrap();
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let session = dir.path().join("session.json");
    let api = QuarkApi::new(
        serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap(),
        Some(session),
        true,
    )
    .unwrap();
    let legacy = Manager::open(
        &dir.path().join("legacy"),
        api,
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    let pool = AccountPool::open(legacy, &dir.path().join("accounts"))
        .await
        .unwrap();
    let held = Store::open(&dir.path().join("accounts").join(&b).join("downloads")).unwrap();
    let refreshed = pool.refresh_metadata(&b, Some("default")).await.unwrap();
    assert_eq!(refreshed.state, "logged_in");
    assert_eq!(
        refreshed.profile.unwrap().membership.unwrap().member_type,
        details::MemberType::SuperVip
    );
    assert_eq!(pool_json(&pool.list().await)["active_id"], "default");
    let note = pool
        .set_phone_note(&b, "13900005678", Some("default"))
        .await
        .unwrap();
    assert_eq!(note.phone.unwrap().number, "139****5678");
    pool.refresh_metadata(&b, Some("default")).await.unwrap();
    let list = pool_json(&pool.list().await);
    assert_eq!(
        list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == b)
            .unwrap()["profile"]["phone"]["number"],
        "139****5678"
    );
    assert_eq!(
        list["accounts"][0]["profile"]["phone"]["number"],
        "138****1234"
    );
    assert!(matches!(
        pool.set_phone_note(&b, "13900005678", Some("stale")).await,
        Err(Error::Conflict(_))
    ));
    let path = dir.path().join("accounts").join(&b).join("session.json");
    let before = fs::read(&path).unwrap();
    assert!(pool
        .set_phone_note(&b, "bad phone", Some("default"))
        .await
        .is_err());
    assert_eq!(fs::read(path).unwrap(), before);
    drop(held);
    pool.shutdown().await.unwrap();
    drop(pool);
}

#[tokio::test]
async fn periodic_check_marks_unloaded_expired_accounts_without_switching_or_opening_workspaces() {
    use super::super::{accounts::AccountPool, storage::Store};
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    pool.switch("default", Some(&b)).await.unwrap();
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    // Restart so account b is saved but not loaded into a manager.
    let session = dir.path().join("session.json");
    let api = QuarkApi::new(
        serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap(),
        Some(session),
        true,
    )
    .unwrap();
    let legacy = Manager::open(
        &dir.path().join("legacy"),
        api,
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    let pool = AccountPool::open(legacy, &dir.path().join("accounts"))
        .await
        .unwrap();
    let held = Store::open(&dir.path().join("accounts").join(&b).join("downloads")).unwrap();
    let state_of = |list: &Value, id: &str| {
        list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .unwrap()["state"]
            .clone()
    };
    f.mock.revoked.lock().unwrap().push("b");
    pool.check_all_accounts().await;
    let list = pool_json(&pool.list().await);
    assert_eq!(list["active_id"], "default");
    assert_eq!(state_of(&list, &b), "expired");
    assert_eq!(state_of(&list, "default"), "saved");
    // The page-facing alert list carries only the expired account, with a stable first-seen time.
    let alerts = serde_json::to_value(pool.account_alerts().await).unwrap();
    assert!(alerts["checked_at"].is_i64());
    assert_eq!(alerts["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(alerts["alerts"][0]["id"], b.as_str());
    assert_eq!(alerts["alerts"][0]["nickname"], "Bob");
    assert_eq!(alerts["alerts"][0]["active"], false);
    let since = alerts["alerts"][0]["since"].clone();
    assert!(!alerts.to_string().contains("private-session"));
    pool.check_all_accounts().await;
    let again = serde_json::to_value(pool.account_alerts().await).unwrap();
    assert_eq!(again["alerts"][0]["since"], since);
    // A later successful round clears the remembered expiry and the alert.
    f.mock.revoked.lock().unwrap().clear();
    pool.check_all_accounts().await;
    let list = pool_json(&pool.list().await);
    assert_eq!(state_of(&list, &b), "saved");
    let cleared = serde_json::to_value(pool.account_alerts().await).unwrap();
    assert!(cleared["alerts"].as_array().unwrap().is_empty());
    // The probe never kept b's private session lock; switching still works.
    drop(held);
    pool.switch(&b, Some("default")).await.unwrap();
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn newly_verified_legacy_session_can_receive_phone_note_before_relogin() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let legacy = manager(&dir.path().join("legacy"), &f, "__pus=account-a").await;
    let pool = super::super::accounts::AccountPool::open(legacy, &dir.path().join("accounts"))
        .await
        .unwrap();
    assert!(pool_json(&pool.list().await)["accounts"][0]["profile"].is_null());
    assert_eq!(
        pool.refresh_metadata("default", Some("default"))
            .await
            .unwrap()
            .state,
        "logged_in"
    );
    assert_eq!(
        pool.set_phone_note("default", "13800001234", Some("default"))
            .await
            .unwrap()
            .phone
            .unwrap()
            .number,
        "138****1234"
    );
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn pool_download_location_persists_and_routes_new_output_without_moving_existing_files() {
    use super::super::accounts::AccountPool;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("mounted");
    fs::create_dir(&allowed).unwrap();
    fs::write(allowed.join("keep.txt"), b"existing file").unwrap();
    let legacy = persistent(
        &dir.path().join("legacy"),
        &dir.path().join("session.json"),
        &f,
        "__pus=account-a",
    )
    .await;
    legacy.account_status(false).await.unwrap();
    let pool = AccountPool::open_with_locations(
        legacy.clone(),
        &dir.path().join("accounts"),
        Some(&allowed),
        None,
    )
    .await
    .unwrap();
    let result = pool
        .set_download_location(allowed.clone(), Some("default"))
        .await
        .unwrap();
    assert_eq!(result.path, allowed);
    assert!(result.can_change);
    assert!(legacy.closing.load(Ordering::SeqCst));
    let m = pool.active(Some("default")).await.unwrap();
    let id = m
        .create("01234567890123456789012345678901".into())
        .await
        .unwrap();
    finish(&m, &id).await;
    assert_eq!(fs::read(allowed.join("job.bin")).unwrap(), b"data");
    assert!(!dir.path().join("legacy/job.bin").exists());
    drop(m);
    assert!(matches!(
        pool.set_download_location(allowed.join("next"), None).await,
        Err(Error::Conflict(_))
    ));
    assert!(!allowed.join("next").exists());
    assert!(!pool.download_location(None).await.unwrap().can_change);
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let legacy = persistent(
        &dir.path().join("legacy"),
        &dir.path().join("session.json"),
        &f,
        "__pus=account-a",
    )
    .await;
    let pool = AccountPool::open_with_locations(
        legacy,
        &dir.path().join("accounts"),
        Some(&allowed),
        None,
    )
    .await
    .unwrap();
    assert_eq!(pool.download_location(None).await.unwrap().path, allowed);
    assert_eq!(
        pool.active(None)
            .await
            .unwrap()
            .get(&id)
            .await
            .unwrap()
            .status,
        super::super::model::Status::Completed
    );
    assert_eq!(
        fs::read(allowed.join("keep.txt")).unwrap(),
        b"existing file"
    );
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn pool_download_location_rejects_escape_stale_accounts_and_other_account_workspaces() {
    use super::super::accounts::AccountPool;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("mounted");
    fs::create_dir(&allowed).unwrap();
    let (initial, legacy) = pool_fixture(dir.path(), &f).await;
    assert!(initial
        .set_download_location(allowed.clone(), None)
        .await
        .is_err());
    drop(initial);
    let pool = AccountPool::open_with_locations(
        legacy,
        &dir.path().join("accounts"),
        Some(&allowed),
        None,
    )
    .await
    .unwrap();
    for path in [
        dir.path().join("outside"),
        allowed.join("../escape"),
        allowed.join(".quark-work"),
        "relative".into(),
    ] {
        assert!(matches!(
            pool.set_download_location(path, None).await,
            Err(Error::Invalid(_))
        ));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path(), allowed.join("alias")).unwrap();
        assert!(matches!(
            pool.set_download_location(allowed.join("alias/escape"), None)
                .await,
            Err(Error::Invalid(_))
        ));
        assert!(!dir.path().join("escape").exists());
    }
    let foreign = allowed.join("foreign");
    let store = super::super::storage::Store::open(&foreign).unwrap();
    store
        .bind_account("quark:someone-else", &"f".repeat(64))
        .unwrap();
    let before = store.account_binding().unwrap();
    drop(store);
    assert!(matches!(
        pool.set_download_location(foreign.clone(), None).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        super::super::storage::Store::open(&foreign)
            .unwrap()
            .account_binding()
            .unwrap(),
        before
    );
    let a = allowed.join("alice");
    pool.set_download_location(a.clone(), Some("default"))
        .await
        .unwrap();
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(matches!(
        pool.set_download_location(allowed.join("bob"), Some("default"))
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        pool.set_download_location(a.clone(), Some(&b)).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        pool.set_download_location(a.join("nested"), Some(&b)).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        pool.set_download_location(allowed.clone(), Some(&b)).await,
        Err(Error::Conflict(_))
    ));
    let bob = allowed.join("bob");
    pool.set_download_location(bob.clone(), Some(&b))
        .await
        .unwrap();
    pool.switch("default", Some(&b)).await.unwrap();
    assert_eq!(
        pool.download_location(Some("default")).await.unwrap().path,
        a
    );
    pool.switch(&b, Some("default")).await.unwrap();
    assert_eq!(pool.download_location(Some(&b)).await.unwrap().path, bob);
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn download_location_routes_require_auth_and_reject_stale_account_headers() {
    use super::super::accounts::AccountPool;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("mounted");
    fs::create_dir(&allowed).unwrap();
    let (initial, legacy) = pool_fixture(dir.path(), &f).await;
    drop(initial);
    let pool = AccountPool::open_with_locations(
        legacy,
        &dir.path().join("accounts"),
        Some(&allowed),
        None,
    )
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/download-location",
        listener.local_addr().unwrap()
    );
    let app = super::super::routes::pool_router(pool.clone(), auth);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = Client::new();
    assert_eq!(
        client.get(&url).send().await.unwrap().status().as_u16(),
        419
    );
    assert_eq!(
        client
            .put(&url)
            .json(&json!({"path":allowed}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    let response = client
        .get(&url)
        .bearer_auth(&token)
        .header("x-quark-account", "default")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        client
            .put(&url)
            .bearer_auth(&token)
            .header("x-quark-account", "stale")
            .json(&json!({"path":allowed}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        409
    );
    let response = client
        .put(&url)
        .bearer_auth(&token)
        .header("x-quark-account", "default")
        .json(&json!({"path":allowed}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        response.json::<Value>().await.unwrap()["data"]["path"],
        allowed.to_str().unwrap()
    );
    let base = url.trim_end_matches("/download-location");
    for (path, method, body) in [
        (
            "/quark-accounts/default/phone",
            reqwest::Method::PUT,
            json!({"phone":"13800001234"}),
        ),
        (
            "/quark-accounts/default/refresh",
            reqwest::Method::POST,
            json!({}),
        ),
    ] {
        assert_eq!(
            client
                .request(method.clone(), format!("{base}{path}"))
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
                .request(method.clone(), format!("{base}{path}"))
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
        let response = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(&token)
            .header("x-quark-account", "default")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(!response.text().await.unwrap().contains("13800001234"));
    }
    server.abort();
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn pool_saves_both_accounts_and_relogin_deduplicates_by_verified_identity() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let view = pool_json(&pool.list().await);
    let b = view["active_id"].as_str().unwrap();
    assert_ne!(b, "default");
    assert_eq!(view["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(
        legacy.api.account_snapshot().profile.unwrap().nickname,
        "Alice"
    );
    assert_eq!(
        pool.active(Some(b))
            .await
            .unwrap()
            .account_status(false)
            .await
            .unwrap()
            .profile
            .unwrap()
            .nickname,
        "Bob"
    );
    pool_qr_sign_in(&pool, &f, "b", Some(b)).await.unwrap();
    assert_eq!(
        pool_json(&pool.list().await)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    pool.switch("default", Some(b)).await.unwrap();
    assert_eq!(
        pool.active(Some("default"))
            .await
            .unwrap()
            .account_status(false)
            .await
            .unwrap()
            .profile
            .unwrap()
            .nickname,
        "Alice"
    );
    let text = serde_json::to_string(&pool.list().await).unwrap();
    assert!(!text.contains("__pus") && !text.contains("private-session"));
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn member_parallel_budget_does_not_inherit_the_previous_accounts_lower_effective_limit() {
    let f = fixture().await;
    f.mock.detailed.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let value = raw(&f, "__pus=account-a");
    storage::atomic_json(&session, &value).unwrap();
    let api = QuarkApi::new(value, Some(session), true).unwrap();
    let legacy = Manager::open_with_workers(
        &dir.path().join("legacy"),
        api,
        "quark:account-tests".into(),
        5,
        5,
    )
    .await
    .unwrap();
    legacy.account_status(true).await.unwrap();
    assert_eq!(legacy.runtime().file_workers, 3);
    assert_eq!(legacy.runtime().configured_file_workers, 5);
    let allowed = dir.path().join("mounted");
    fs::create_dir(&allowed).unwrap();
    let pool = super::super::accounts::AccountPool::open_with_locations(
        legacy,
        &dir.path().join("accounts"),
        Some(&allowed),
        None,
    )
    .await
    .unwrap();
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    {
        let active = pool.active(Some(&b)).await.unwrap();
        assert_eq!(active.runtime().file_workers, 5);
        assert_eq!(active.runtime().configured_file_workers, 5);
        assert_eq!(active.runtime().range_workers, 5);
    }
    pool.set_download_location(allowed.join("member"), Some(&b))
        .await
        .unwrap();
    assert_eq!(
        pool.active(Some(&b)).await.unwrap().runtime().file_workers,
        5
    );
    pool.switch("default", Some(&b)).await.unwrap();
    assert_eq!(
        pool.active(Some("default"))
            .await
            .unwrap()
            .runtime()
            .file_workers,
        3
    );
    pool.set_download_location(allowed.join("normal"), Some("default"))
        .await
        .unwrap();
    let normal = pool.active(Some("default")).await.unwrap();
    assert_eq!(normal.runtime().file_workers, 3);
    assert_eq!(normal.runtime().configured_file_workers, 5);
    drop(normal);
    pool.switch(&b, Some("default")).await.unwrap();
    assert_eq!(
        pool.active(Some(&b)).await.unwrap().runtime().file_workers,
        5
    );
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn pool_switch_joins_old_writer_and_never_routes_an_old_task_to_the_new_account() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let qr = ready_qr(&legacy, &f, "b").await.unwrap();
    f.mock.block_data.store(true, Ordering::SeqCst);
    let id = legacy.create("opaque-file".into()).await.unwrap();
    wait_data(&f).await;
    pool.apply_qr(&qr, "owner", Some("default")).await.unwrap();
    assert_eq!(
        legacy.get(&id).await.unwrap().status,
        super::super::model::Status::Paused
    );
    assert_eq!(legacy.runtime().active_files, 0);
    let current = pool.active(None).await.unwrap();
    assert!(current.list().await.is_empty());
    assert!(matches!(current.resume(&id).await, Err(Error::NotFound)));
    drop(current);
    assert!(matches!(
        pool.active(Some("default")).await,
        Err(Error::Conflict(_))
    ));
    pool.switch("default", None).await.unwrap();
    f.mock.block_data.store(false, Ordering::SeqCst);
    f.mock.data_gate.notify_waiters();
    legacy.resume(&id).await.unwrap();
    finish(&legacy, &id).await;
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn pool_switch_waits_for_inflight_requests_and_rejects_stale_switches() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _) = pool_fixture(dir.path(), &f).await;
    pool_qr_sign_in(&pool, &f, "b", None).await.unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    let lease = pool.active(Some(&b)).await.unwrap();
    let target = pool.clone();
    let expected = b.clone();
    let switching = tokio::spawn(async move { target.switch("default", Some(&expected)).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!switching.is_finished());
    drop(lease);
    switching.await.unwrap().unwrap();
    assert!(matches!(
        pool.switch(&b, Some(&b)).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(pool_json(&pool.list().await)["active_id"], "default");
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn pool_restart_restores_active_account_and_preserves_legacy_tasks_and_private_modes() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let id = legacy.create("opaque-file".into()).await.unwrap();
    finish(&legacy, &id).await;
    pool_qr_sign_in(&pool, &f, "b", None).await.unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        fs::metadata(dir.path().join("accounts/accounts.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(dir.path().join("accounts").join(&b).join("session.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let api = QuarkApi::new(
        serde_json::from_slice(&storage::read_private(&dir.path().join("session.json")).unwrap())
            .unwrap(),
        Some(dir.path().join("session.json")),
        true,
    )
    .unwrap();
    let legacy = Manager::open(
        &dir.path().join("legacy"),
        api,
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    let pool =
        super::super::accounts::AccountPool::open(legacy.clone(), &dir.path().join("accounts"))
            .await
            .unwrap();
    assert_eq!(pool_json(&pool.list().await)["active_id"], b);
    assert!(pool.active(None).await.unwrap().list().await.is_empty());
    pool.switch("default", Some(&b)).await.unwrap();
    assert_eq!(
        legacy.get(&id).await.unwrap().status,
        super::super::model::Status::Completed
    );
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn pool_invalid_login_unknown_id_and_bad_index_do_not_replace_existing_credentials() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let before = fs::read(dir.path().join("session.json")).unwrap();
    assert!(pool_qr_sign_in(&pool, &f, "invalid", None).await.is_err());
    for id in ["../session.json", "missing", &"f".repeat(64)] {
        assert!(matches!(pool.switch(id, None).await, Err(Error::NotFound)));
    }
    assert_eq!(fs::read(dir.path().join("session.json")).unwrap(), before);
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let file = dir.path().join("accounts/accounts.json");
    fs::write(&file, b"broken").unwrap();
    let legacy = manager(&dir.path().join("legacy"), &f, "__pus=account-a").await;
    assert!(
        super::super::accounts::AccountPool::open(legacy, &dir.path().join("accounts"))
            .await
            .is_err()
    );
    assert_eq!(fs::read(file).unwrap(), b"broken");
}
#[tokio::test]
async fn pool_qr_applies_new_identity_without_discarding_the_previous_account() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let qr = legacy.begin_account_login("owner".into()).await.unwrap();
    f.mock.status.store(2000000, Ordering::SeqCst);
    f.mock.qr_user_b.store(true, Ordering::SeqCst);
    assert_eq!(
        legacy
            .poll_account_login(&qr.id, "owner")
            .await
            .unwrap()
            .state,
        "ready"
    );
    assert!(matches!(
        pool.apply_qr(&qr.id, "other-owner", None).await,
        Err(Error::NotFound)
    ));
    let view = pool
        .apply_qr(&qr.id, "owner", Some("default"))
        .await
        .unwrap();
    assert_eq!(view.state, "succeeded");
    assert_eq!(view.account.unwrap().nickname, "Bob");
    assert_eq!(
        pool_json(&pool.list().await)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        legacy.api.account_snapshot().profile.unwrap().nickname,
        "Alice"
    );
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn first_login_uses_the_existing_empty_root_and_logout_does_not_affect_other_accounts() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(&dir.path().join("legacy"), &f, "").await;
    let pool = super::super::accounts::AccountPool::open(m, &dir.path().join("accounts"))
        .await
        .unwrap();
    pool_qr_sign_in(&pool, &f, "a", None).await.unwrap();
    let view = pool_json(&pool.list().await);
    assert_eq!(view["active_id"], "default");
    assert_eq!(view["accounts"].as_array().unwrap().len(), 1);
    pool_qr_sign_in(&pool, &f, "b", None).await.unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
    pool.active(Some(&b))
        .await
        .unwrap()
        .logout_account()
        .await
        .unwrap();
    pool.switch("default", Some(&b)).await.unwrap();
    assert_eq!(
        pool.active(None)
            .await
            .unwrap()
            .account_status(false)
            .await
            .unwrap()
            .state,
        "logged_in"
    );
    pool.switch(&b, Some("default")).await.unwrap();
    assert_eq!(
        pool.active(None)
            .await
            .unwrap()
            .account_status(false)
            .await
            .unwrap()
            .state,
        "logged_out"
    );
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn pool_http_auth_context_and_private_projection_apply_to_account_switching() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _) = pool_fixture(dir.path(), &f).await;
    pool_qr_sign_in(&pool, &f, "b", None).await.unwrap();
    let b = pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string();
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
    let app = super::super::routes::pool_router(pool.clone(), auth);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = Client::new();
    assert_eq!(
        c.get(format!("{url}/quark-accounts"))
            .send()
            .await
            .unwrap()
            .status(),
        419
    );
    assert_eq!(
        c.post(format!("{url}/quark-accounts/default/switch"))
            .send()
            .await
            .unwrap()
            .status(),
        419
    );
    let response = c
        .get(format!("{url}/quark-accounts"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let text = response.text().await.unwrap();
    assert!(!text.contains("__pus") && !text.contains("session.json"));
    assert_eq!(
        c.get(format!("{url}/downloads"))
            .bearer_auth(&token)
            .header("x-quark-account", "default")
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    let response = c
        .post(format!("{url}/quark-accounts/default/switch"))
        .bearer_auth(&token)
        .header("x-quark-account", &b)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        c.post(format!("{url}/downloads"))
            .bearer_auth(&token)
            .header("x-quark-account", &b)
            .json(&json!({"remote_id":"must-not-reach-provider"}))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert!(pool
        .active(Some("default"))
        .await
        .unwrap()
        .list()
        .await
        .is_empty());
    server.abort();
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn failed_index_commit_keeps_old_account_selected_and_retry_reuses_saved_private_session() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _) = pool_fixture(dir.path(), &f).await;
    let file = dir.path().join("accounts/accounts.json");
    let backup = dir.path().join("index-backup.json");
    fs::rename(&file, &backup).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(pool_qr_sign_in(&pool, &f, "b", None).await.is_err());
    assert_eq!(pool_json(&pool.list().await)["active_id"], "default");
    fs::remove_dir(&file).unwrap();
    fs::rename(backup, &file).unwrap();
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    assert_eq!(
        pool_json(&pool.list().await)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        pool.active(None)
            .await
            .unwrap()
            .account_status(false)
            .await
            .unwrap()
            .profile
            .unwrap()
            .nickname,
        "Bob"
    );
    pool.shutdown().await.unwrap();
}
#[tokio::test]
async fn saved_account_identity_is_pinned_even_without_tasks_and_relogin_repairs_the_existing_slot()
{
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, m) = pool_fixture(dir.path(), &f).await;
    let original = m.store.account_binding().unwrap();
    f.mock.marker_changed.store(true, Ordering::SeqCst);
    *m.account_cache.lock().await = None;
    assert_eq!(m.account_status(true).await.unwrap().state, "mismatch");
    assert_eq!(m.store.account_binding().unwrap(), original);
    let list = pool_json(&pool.list().await);
    assert_eq!(list["accounts"][0]["state"], "mismatch");
    assert_eq!(
        list["accounts"][0]["profile"]["fingerprint"],
        original.unwrap().1
    );
    f.mock.marker_changed.store(false, Ordering::SeqCst);
    pool_qr_sign_in(&pool, &f, "a", Some("default"))
        .await
        .unwrap();
    assert_eq!(
        pool_json(&pool.list().await)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(m.account_status(false).await.unwrap().state, "logged_in");
    pool.shutdown().await.unwrap();
}

// Account removal mirrors the official client's sign-out; no real account is used.
fn task_dirs(work: &std::path::Path) -> Vec<String> {
    fs::read_dir(work)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| uuid::Uuid::parse_str(name).is_ok())
                .collect()
        })
        .unwrap_or_default()
}
async fn signed_in_b(pool: &super::super::accounts::AccountPool, f: &Fixture) -> String {
    pool_qr_sign_in(pool, f, "b", Some("default"))
        .await
        .unwrap();
    pool_json(&pool.list().await)["active_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn removing_an_inactive_account_signs_it_out_at_quark_and_keeps_completed_files() {
    use super::super::account::logout::RemoteLogout;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _legacy) = pool_fixture(dir.path(), &f).await;
    let b = signed_in_b(&pool, &f).await;
    let downloads = dir.path().join("accounts").join(&b).join("downloads");
    {
        let active = pool.active(Some(&b)).await.unwrap();
        let id = active.create("fid".into()).await.unwrap();
        finish(&active, &id).await;
    }
    assert_eq!(task_dirs(&downloads.join(".quark-work")).len(), 1);
    pool.switch("default", Some(&b)).await.unwrap();
    assert!(matches!(
        pool.remove_account(&b, Some(&b)).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        pool.remove_account("f".repeat(64).as_str(), Some("default"))
            .await,
        Err(Error::NotFound)
    ));

    let removed = pool.remove_account(&b, Some("default")).await.unwrap();
    assert_eq!(removed.remote, RemoteLogout::Confirmed);
    assert_eq!(removed.attempts, 1);
    assert!(removed.cleanup_complete);
    // Only b's own credential was sent to the official sign-out.
    let sent = f.mock.logout_cookies.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("__pus=account-b") && !sent[0].contains("account-a"));
    let view = pool_json(&removed.accounts);
    assert_eq!(view["active_id"], "default");
    assert_eq!(view["accounts"].as_array().unwrap().len(), 1);
    assert!(!serde_json::to_string(&removed.accounts)
        .unwrap()
        .contains("__pus"));
    // The finished file stays; checkpoints, binding and the private session are gone.
    assert_eq!(fs::read(downloads.join("job.bin")).unwrap(), b"data");
    assert!(task_dirs(&downloads.join(".quark-work")).is_empty());
    assert!(!downloads.join(".quark-work").join("account.json").exists());
    assert!(!dir
        .path()
        .join("accounts")
        .join(&b)
        .join("session.json")
        .exists());
    // The other account is untouched and still signed in.
    assert_eq!(
        pool.active(Some("default"))
            .await
            .unwrap()
            .account_status(true)
            .await
            .unwrap()
            .state,
        "logged_in"
    );
    // Signing in to b again starts clean in the same directory.
    let again = signed_in_b(&pool, &f).await;
    assert_eq!(again, b);
    assert!(pool.active(Some(&b)).await.unwrap().list().await.is_empty());
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn removing_the_active_account_stops_its_download_retries_sign_out_and_switches() {
    use super::super::account::logout::RemoteLogout;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _legacy) = pool_fixture(dir.path(), &f).await;
    let b = signed_in_b(&pool, &f).await;
    f.mock.block_data.store(true, Ordering::SeqCst);
    pool.active(Some(&b))
        .await
        .unwrap()
        .create("fid".into())
        .await
        .unwrap();
    wait_data(&f).await;
    f.mock.logout_failures.store(2, Ordering::SeqCst);

    let removed = pool.remove_account(&b, Some(&b)).await.unwrap();
    assert_eq!(removed.remote, RemoteLogout::Confirmed);
    assert_eq!(removed.attempts, 3);
    assert_eq!(f.mock.logouts.load(Ordering::SeqCst), 3);
    let view = pool_json(&removed.accounts);
    assert_eq!(view["active_id"], "default");
    assert_eq!(view["accounts"].as_array().unwrap().len(), 1);
    let downloads = dir.path().join("accounts").join(&b).join("downloads");
    assert!(task_dirs(&downloads.join(".quark-work")).is_empty());
    assert!(!downloads.join("job.bin").exists());
    f.mock.block_data.store(false, Ordering::SeqCst);
    f.mock.data_gate.notify_waiters();
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn unconfirmed_sign_out_is_retried_three_times_then_still_removed_locally() {
    use super::super::account::logout::RemoteLogout;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _legacy) = pool_fixture(dir.path(), &f).await;
    let b = signed_in_b(&pool, &f).await;
    // Quark acknowledges the request but the old credential keeps working.
    f.mock.logout_ignored.store(true, Ordering::SeqCst);
    let removed = pool.remove_account(&b, Some(&b)).await.unwrap();
    assert_eq!(removed.remote, RemoteLogout::Unconfirmed);
    assert_eq!(removed.attempts, 4);
    assert_eq!(f.mock.logouts.load(Ordering::SeqCst), 4);
    assert!(removed.message.contains("重试3次"));
    assert_eq!(
        pool_json(&removed.accounts)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!dir
        .path()
        .join("accounts")
        .join(&b)
        .join("session.json")
        .exists());
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn removing_the_default_account_leaves_a_hidden_slot_that_survives_restart() {
    use super::super::{account::logout::RemoteLogout, accounts::AccountPool};
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    {
        let active = pool.active(Some("default")).await.unwrap();
        let id = active.create("fid".into()).await.unwrap();
        finish(&active, &id).await;
    }
    let removed = pool
        .remove_account("default", Some("default"))
        .await
        .unwrap();
    assert_eq!(removed.remote, RemoteLogout::Confirmed);
    let view = pool_json(&removed.accounts);
    assert_eq!(view["active_id"], "default");
    assert!(view["accounts"].as_array().unwrap().is_empty());
    assert!(matches!(
        pool.remove_account("default", Some("default")).await,
        Err(Error::NotFound)
    ));
    let saved: Value =
        serde_json::from_slice(&storage::read_private(&dir.path().join("session.json")).unwrap())
            .unwrap();
    assert_eq!(saved["cookie"], "");
    assert!(saved["account_profile"].is_null());
    assert_eq!(
        fs::read(dir.path().join("legacy").join("job.bin")).unwrap(),
        b"data"
    );
    {
        let active = pool.active(Some("default")).await.unwrap();
        assert!(active.list().await.is_empty());
        assert_eq!(
            active.account_status(true).await.unwrap().state,
            "logged_out"
        );
        assert!(matches!(
            active.create("fid".into()).await,
            Err(Error::AccountRequired)
        ));
    }
    // The next sign-in gets its own slot instead of the pinned default one.
    let b = signed_in_b(&pool, &f).await;
    assert_ne!(b, "default");
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let session = dir.path().join("session.json");
    let api = QuarkApi::new(
        serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap(),
        Some(session),
        true,
    )
    .unwrap();
    let legacy = Manager::open(
        &dir.path().join("legacy"),
        api,
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    let pool = AccountPool::open(legacy, &dir.path().join("accounts"))
        .await
        .unwrap();
    let view = pool_json(&pool.list().await);
    assert_eq!(view["active_id"], b.as_str());
    assert_eq!(view["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(view["accounts"][0]["id"], b.as_str());
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_account_without_credentials_is_removed_without_contacting_quark() {
    use super::super::account::logout::RemoteLogout;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, _legacy) = pool_fixture(dir.path(), &f).await;
    let b = signed_in_b(&pool, &f).await;
    pool.active(Some(&b))
        .await
        .unwrap()
        .logout_account()
        .await
        .unwrap();
    let removed = pool.remove_account(&b, Some(&b)).await.unwrap();
    assert_eq!(removed.remote, RemoteLogout::NotNeeded);
    assert_eq!(f.mock.logouts.load(Ordering::SeqCst), 0);
    assert_eq!(
        pool_json(&removed.accounts)["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    pool.shutdown().await.unwrap();
}

/// A deployment with an external workspace root: accounts share `mounted`.
async fn shared_pool(
    dir: &std::path::Path,
    f: &Fixture,
) -> (Arc<super::super::accounts::AccountPool>, Arc<Manager>) {
    let legacy = persistent(
        &dir.join("legacy"),
        &dir.join("session.json"),
        f,
        "__pus=account-a",
    )
    .await;
    legacy.account_status(false).await.unwrap();
    fs::create_dir_all(dir.join("mounted")).unwrap();
    fs::create_dir_all(dir.join("work")).unwrap();
    let pool = super::super::accounts::AccountPool::open_with_locations(
        legacy.clone(),
        &dir.join("accounts"),
        Some(&dir.join("mounted")),
        Some(&dir.join("work")),
    )
    .await
    .unwrap();
    (pool, legacy)
}
fn shared_preflight(dir: &std::path::Path) -> super::super::preflight::PreflightConfig {
    super::super::preflight::PreflightConfig {
        session: dir.join("session.json"),
        account_key: "quark:account-tests".into(),
        download_root: dir.join("legacy"),
        accounts_root: dir.join("accounts"),
        locations_root: Some(dir.join("mounted")),
        work_root: Some(dir.join("work")),
    }
}
fn active_id(pool: &super::super::accounts::AccountsView) -> String {
    pool_json(pool)["active_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn accounts_share_the_default_directory_with_separate_ledgers_and_no_overwrites() {
    use super::super::model::Status;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("mounted");
    let (pool, legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.download_location(None).await.unwrap().path, shared);
    let first = {
        let m = pool.active(None).await.unwrap();
        let id = m
            .create("01234567890123456789012345678901".into())
            .await
            .unwrap();
        finish(&m, &id).await;
        id
    };
    fs::write(shared.join("keep.txt"), b"keep").unwrap();
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = active_id(&pool.list().await);
    assert_eq!(pool.download_location(Some(&b)).await.unwrap().path, shared);
    {
        let m = pool.active(Some(&b)).await.unwrap();
        assert!(m.list().await.is_empty());
        // The same file name from another account is refused, never replaced.
        let id = m
            .create("01234567890123456789012345678901".into())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while m.get(&id).await.unwrap().status != Status::Failed {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(fs::read(shared.join("job.bin")).unwrap(), b"data");
    assert!(!shared.join(".quark-work").exists());
    assert_eq!(fs::read_dir(dir.path().join("work")).unwrap().count(), 2);
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);

    super::super::preflight::run(&shared_preflight(dir.path())).unwrap();
    let (pool, _legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.active(Some(&b)).await.unwrap().list().await.len(), 1);
    pool.switch("default", Some(&b)).await.unwrap();
    let m = pool.active(Some("default")).await.unwrap();
    assert_eq!(m.list().await.len(), 1);
    assert_eq!(m.get(&first).await.unwrap().status, Status::Completed);
    drop(m);
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn account_with_tasks_keeps_its_private_directory_until_they_are_removed() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("mounted");
    let private = dir.path().join("legacy");
    let (pool, legacy) = pool_fixture(dir.path(), &f).await;
    let id = legacy
        .create("01234567890123456789012345678901".into())
        .await
        .unwrap();
    finish(&legacy, &id).await;
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let (pool, legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.download_location(None).await.unwrap().path, private);
    pool.active(None).await.unwrap().remove(&id).await.unwrap();
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    let (pool, _legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.download_location(None).await.unwrap().path, shared);
    assert_eq!(fs::read(private.join("job.bin")).unwrap(), b"data");
    assert!(!shared.join("job.bin").exists());
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn workspace_named_after_the_root_stays_with_its_account_when_others_join() {
    use super::super::storage::Store;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (shared, work) = (dir.path().join("mounted"), dir.path().join("work"));
    // The layout used before directories could be shared, owned by someone else.
    let store = Store::open_layout(&shared, Some(&work)).unwrap();
    store.bind_account("quark:first", &"f".repeat(64)).unwrap();
    drop(store);
    let old = fs::read_dir(&work).unwrap().next().unwrap().unwrap().path();
    let (pool, _legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.download_location(None).await.unwrap().path, shared);
    assert_eq!(fs::read_dir(&work).unwrap().count(), 2);
    let store = Store::open_shared(&shared, &work, "quark:first").unwrap();
    assert_eq!(fs::read_dir(&work).unwrap().count(), 2);
    assert_eq!(
        store.account_binding().unwrap(),
        Store::read_account_binding(&old).unwrap()
    );
    pool.shutdown().await.unwrap();
}

#[tokio::test]
async fn removed_builtin_account_with_the_shared_directory_restarts_and_signs_in_again() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let (pool, legacy) = shared_pool(dir.path(), &f).await;
    let removed = pool
        .remove_account("default", Some("default"))
        .await
        .unwrap();
    assert!(removed.cleanup_complete);
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    super::super::preflight::run(&shared_preflight(dir.path())).unwrap();
    let session = dir.path().join("session.json");
    let value = serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap();
    let legacy = Manager::open(
        &dir.path().join("legacy"),
        QuarkApi::new(value, Some(session), true).unwrap(),
        "quark:account-tests".into(),
    )
    .await
    .unwrap();
    let pool = super::super::accounts::AccountPool::open_with_locations(
        legacy.clone(),
        &dir.path().join("accounts"),
        Some(&dir.path().join("mounted")),
        Some(&dir.path().join("work")),
    )
    .await
    .unwrap();
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    super::super::preflight::run(&shared_preflight(dir.path())).unwrap();
}

#[tokio::test]
async fn sign_in_falls_back_to_a_private_directory_when_the_shared_one_is_unusable() {
    use super::super::storage::Store;
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("mounted");
    // Another account's workspace from before ledgers moved out of the output root.
    let store = Store::open(&shared).unwrap();
    store.bind_account("quark:other", &"f".repeat(64)).unwrap();
    drop(store);
    let (pool, legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(
        pool.download_location(None).await.unwrap().path,
        dir.path().join("legacy")
    );
    pool_qr_sign_in(&pool, &f, "b", Some("default"))
        .await
        .unwrap();
    let b = active_id(&pool.list().await);
    let private = dir.path().join("accounts").join(&b).join("downloads");
    assert_eq!(
        pool.download_location(Some(&b)).await.unwrap().path,
        private
    );
    assert!(shared.join(".quark-work/account.json").is_file());
    pool.shutdown().await.unwrap();
    drop(pool);
    drop(legacy);
    super::super::preflight::run(&shared_preflight(dir.path())).unwrap();
    // Once that workspace is gone, both accounts move to the shared directory.
    fs::remove_dir_all(shared.join(".quark-work")).unwrap();
    let (pool, _legacy) = shared_pool(dir.path(), &f).await;
    assert_eq!(pool.download_location(Some(&b)).await.unwrap().path, shared);
    assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
    pool.shutdown().await.unwrap();
}
