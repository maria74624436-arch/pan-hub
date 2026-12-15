use super::*;
use axum::{
    body::Body,
    extract::{Form, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use std::{
    fs,
    sync::atomic::{AtomicI64, AtomicUsize, Ordering},
};
use tokio::sync::Notify;
const PHONE: &str = "13800000000";
struct Mock {
    base: String,
    sends: AtomicUsize,
    commits: AtomicUsize,
    configs: AtomicUsize,
    status: AtomicI64,
    commit_status: AtomicI64,
    slider_once: std::sync::atomic::AtomicBool,
    block: std::sync::atomic::AtomicBool,
    called: std::sync::atomic::AtomicBool,
    gate: Notify,
    expected_user_agent: std::sync::Mutex<String>,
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
const HTML:&str="<html><input name='client_id' value='532'><script>var captchaConfig={prefix:'gd0da3',sceneId:'1ml1ondj',slideSceneId:'y9x7vx0s',region:'cn'};</script></html>";
async fn fixture() -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = Arc::new(Mock {
        base: format!("http://{}", listener.local_addr().unwrap()),
        sends: AtomicUsize::new(0),
        commits: AtomicUsize::new(0),
        configs: AtomicUsize::new(0),
        status: AtomicI64::new(2000000),
        commit_status: AtomicI64::new(20000),
        slider_once: std::sync::atomic::AtomicBool::new(false),
        block: std::sync::atomic::AtomicBool::new(false),
        called: std::sync::atomic::AtomicBool::new(false),
        gate: Notify::new(),
        expected_user_agent: std::sync::Mutex::new("Mozilla/5.0".into()),
    });
    let app = Router::new()
        .route("/cas/custom/login", get(config))
        .route("/cas/custom/login/sendSmsCode", post(send))
        .route("/cas/custom/login/commit", post(commit))
        .route("/account/info", get(info))
        .route("/1/clouddrive/member", get(member))
        .with_state(m.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { m, server }
}
async fn config(State(m): State<Arc<Mock>>, Query(q): Query<BTreeMap<String, String>>) -> Response {
    assert_eq!(q["custom_login_type"], "mobile");
    assert_eq!(q["client_id"], "532");
    m.configs.fetch_add(1, Ordering::SeqCst);
    let mut r = Response::new(Body::from(HTML));
    r.headers_mut().insert(
        "set-cookie",
        "sms-flow=private-flow; Path=/".parse().unwrap(),
    );
    r
}
async fn send(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Json<Value> {
    assert_eq!(q["custom_login_type"], "mobile");
    assert_eq!(
        headers.get("user-agent").unwrap().to_str().unwrap(),
        *m.expected_user_agent.lock().unwrap()
    );
    assert!(headers
        .get("cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("sms-flow=private-flow"));
    assert_eq!(form["login_name"], PHONE);
    assert_eq!(form["client_id"], "532");
    assert_eq!(form["scene"], "nvc_login");
    assert!(!form["captcha_data"].is_empty());
    m.sends.fetch_add(1, Ordering::SeqCst);
    m.called.store(true, Ordering::SeqCst);
    if m.block.load(Ordering::SeqCst) {
        m.gate.notified().await;
    }
    Json(
        json!({"status":if m.slider_once.swap(false,Ordering::SeqCst){20180001}else{m.status.load(Ordering::SeqCst)},"message":"private-provider-message-with-phone-must-not-echo","data":{"token":"private-risk-token"}}),
    )
}
async fn commit(
    State(m): State<Arc<Mock>>,
    headers: HeaderMap,
    Form(form): Form<BTreeMap<String, String>>,
) -> Json<Value> {
    assert_eq!(
        headers.get("user-agent").unwrap().to_str().unwrap(),
        *m.expected_user_agent.lock().unwrap()
    );
    assert!(headers
        .get("cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("sms-flow=private-flow"));
    assert_eq!(form["login_name"], PHONE);
    assert_eq!(form["sms_code"], "1234");
    assert_eq!(form["transmission_mode"], "pm");
    assert_eq!(form["nc_appkey"], "CF_APP_uc_usercenter");
    assert_eq!(form["captcha_data"], "private-captcha-proof");
    m.commits.fetch_add(1, Ordering::SeqCst);
    Json(
        json!({"status":m.commit_status.load(Ordering::SeqCst),"data":"private-sms-ticket","message":"secret"}),
    )
}
async fn info(Query(q): Query<BTreeMap<String, String>>) -> Response {
    assert_eq!(q["st"], "private-sms-ticket");
    let mut r =
        Json(json!({"success":true,"code":"OK","data":{"nickname":"SmsUser"}})).into_response();
    r.headers_mut()
        .append("set-cookie", "__pus=sms-user; Path=/".parse().unwrap());
    r.headers_mut().append(
        "set-cookie",
        "__puus=private-user-session; Path=/".parse().unwrap(),
    );
    r
}
async fn member(headers: HeaderMap) -> Json<Value> {
    assert!(headers
        .get("cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("__pus=sms-user"));
    Json(json!({"code":0,"data":{"uhx6":"SMS123","created_at":1234567890000u64}}))
}
async fn manager(root: &std::path::Path, f: &Fixture) -> Arc<Manager> {
    Manager::open(
        root,
        QuarkApi::new(json!({"api_base":f.m.base,"cookie":""}), None, true).unwrap(),
        "quark:sms-tests".into(),
    )
    .await
    .unwrap()
}
async fn prepare(m: &Manager) -> SmsView {
    m.prepare_sms_login("owner".into(), PHONE.into())
        .await
        .unwrap()
}
async fn send_code(m: &Manager, id: &str) -> SmsView {
    m.send_sms_login(id, "owner", "private-captcha-proof".into())
        .await
        .unwrap()
}
async fn clear_rate(m: &Manager) {
    let mut rate = m.sms_rate.lock().await;
    rate.last_send = None;
}
#[test]
fn validates_phone_and_status_without_accepting_extra_country_codes() {
    for p in [
        "",
        "123",
        "+8613800000000",
        "1380000000a",
        "13800000000\n",
        " 13800000000",
        "23800000000",
    ] {
        assert!(valid_phone(p).is_err());
    }
    valid_phone(PHONE).unwrap();
    assert_eq!(code(&json!({"status":"20000"})).unwrap(), 20000);
    assert!(code(&json!({"status":"bad"})).is_err());
}
#[tokio::test]
async fn preparation_never_sends_an_sms_and_uses_masked_phone() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    assert_eq!(view.state, "prepared");
    assert_eq!(view.masked_phone, "138****0000");
    assert_eq!(view.captcha.scene_id, "1ml1ondj");
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 0);
    assert!(!serde_json::to_string(&view).unwrap().contains(PHONE));
    assert!(!m.api.account_snapshot().has_session);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn invalid_phone_fails_without_fetching_provider_configuration() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    assert!(m
        .prepare_sms_login("owner".into(), "bad".into())
        .await
        .is_err());
    assert_eq!(f.m.configs.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn sms_send_and_commit_use_the_verification_browsers_user_agent() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    *f.m.expected_user_agent.lock().unwrap() = "verification-browser/158".into();
    m.sms.lock().await.as_mut().unwrap().transport.user_agent = "verification-browser/158".into();
    assert_eq!(send_code(&m, &view.id).await.state, "sent");
    assert_eq!(
        m.commit_sms_login(&view.id, "owner", "1234".into())
            .await
            .unwrap()
            .state,
        "ready"
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn sends_only_with_a_nonempty_security_proof_and_same_cas_session() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    assert!(m
        .send_sms_login(&view.id, "owner", String::new())
        .await
        .is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 0);
    assert_eq!(send_code(&m, &view.id).await.state, "sent");
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    assert!(m
        .send_sms_login(&view.id, "owner", "second-proof".into())
        .await
        .is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn send_cooldown_cannot_be_bypassed_by_recreating_the_login_attempt() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let old = prepare(&m).await;
    // A fresh attempt with no prior send reports zero wait, independent of any client clock.
    assert_eq!(old.resend_in, 0);
    let sent = send_code(&m, &old.id).await;
    assert!((58..=60).contains(&sent.resend_in), "{}", sent.resend_in);
    let same = prepare(&m).await;
    assert_eq!(same.id, old.id);
    assert!((58..=60).contains(&same.resend_in));
    m.cancel_sms_login(&old.id, "owner").await.unwrap();
    let next = prepare(&m).await;
    assert!(next.resend_at > chrono::Utc::now().timestamp());
    assert!((58..=60).contains(&next.resend_in));
    assert!(m
        .send_sms_login(&next.id, "owner", "proof".into())
        .await
        .is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn provider_risk_asks_for_real_slide_verification_without_replaying_the_request() {
    let f = fixture().await;
    f.m.status.store(20180001, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    let result = send_code(&m, &view.id).await;
    assert_eq!(result.state, "captcha_required");
    assert_eq!(result.captcha.scene_id, "y9x7vx0s");
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    let json = serde_json::to_string(&result).unwrap();
    assert!(!json.contains("private-risk-token"));
    assert!(!json.contains("private-provider"));
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn successful_code_verification_waits_for_explicit_apply_and_saves_no_full_phone_or_code() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.json");
    let raw = json!({"api_base":f.m.base,"cookie":""});
    storage::atomic_json(&session, &raw).unwrap();
    let m = Manager::open(
        &dir.path().join("data"),
        QuarkApi::new(raw, Some(session.clone()), true).unwrap(),
        "quark:sms-tests".into(),
    )
    .await
    .unwrap();
    let view = prepare(&m).await;
    send_code(&m, &view.id).await;
    let ready = m
        .commit_sms_login(&view.id, "owner", "1234".into())
        .await
        .unwrap();
    assert_eq!(ready.state, "ready");
    assert_eq!(
        ready
            .account
            .as_ref()
            .unwrap()
            .phone
            .as_ref()
            .unwrap()
            .number,
        view.masked_phone
    );
    assert!(!m.api.account_snapshot().has_session);
    assert_eq!(
        m.apply_sms_login(&view.id, "owner").await.unwrap().state,
        "succeeded"
    );
    assert!(m.api.account_snapshot().has_session);
    let text = fs::read_to_string(session).unwrap();
    for secret in [
        PHONE,
        "1234",
        "private-sms-ticket",
        "private-captcha-proof",
        "sms-flow",
    ] {
        assert!(!text.contains(secret));
    }
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn wrong_code_never_becomes_a_logged_in_account() {
    let f = fixture().await;
    f.m.commit_status.store(50002001, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    send_code(&m, &view.id).await;
    let result = m
        .commit_sms_login(&view.id, "owner", "1234".into())
        .await
        .unwrap();
    assert_eq!(result.state, "sent");
    assert!(result.message.is_some());
    assert!(m.apply_sms_login(&view.id, "owner").await.is_err());
    assert!(!m.api.account_snapshot().has_session);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn codes_require_successful_send_and_have_a_local_attempt_budget() {
    let f = fixture().await;
    f.m.commit_status.store(50002001, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    assert!(m
        .commit_sms_login(&view.id, "owner", "1234".into())
        .await
        .is_err());
    send_code(&m, &view.id).await;
    for _ in 0..5 {
        m.commit_sms_login(&view.id, "owner", "1234".into())
            .await
            .unwrap();
    }
    assert!(m
        .commit_sms_login(&view.id, "owner", "1234".into())
        .await
        .is_err());
    assert_eq!(f.m.commits.load(Ordering::SeqCst), 5);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn attempt_owner_phone_and_expiration_cannot_be_changed_by_the_client() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let view = prepare(&m).await;
    assert!(matches!(
        m.send_sms_login(&view.id, "other", "proof".into()).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        m.commit_sms_login(&view.id, "other", "1234".into()).await,
        Err(Error::NotFound)
    ));
    assert!(m
        .prepare_sms_login("other".into(), PHONE.into())
        .await
        .is_err());
    m.sms.lock().await.as_mut().unwrap().created = Instant::now() - Duration::from_secs(601);
    assert!(m
        .send_sms_login(&view.id, "owner", "proof".into())
        .await
        .is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn cancellation_and_phone_change_make_old_codes_unusable() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let old = prepare(&m).await;
    send_code(&m, &old.id).await;
    m.cancel_sms_login(&old.id, "owner").await.unwrap();
    assert!(matches!(
        m.commit_sms_login(&old.id, "owner", "1234".into()).await,
        Err(Error::NotFound)
    ));
    let next = m
        .prepare_sms_login("owner".into(), "13900000000".into())
        .await
        .unwrap();
    assert_ne!(old.id, next.id);
    assert_eq!(next.masked_phone, "139****0000");
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn global_send_budget_survives_cancelling_attempts() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    for _ in 0..5 {
        clear_rate(&m).await;
        let v = prepare(&m).await;
        send_code(&m, &v.id).await;
        m.cancel_sms_login(&v.id, "owner").await.unwrap();
    }
    clear_rate(&m).await;
    let v = prepare(&m).await;
    assert!(m
        .send_sms_login(&v.id, "owner", "proof".into())
        .await
        .is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 5);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn concurrent_duplicate_sends_never_send_two_messages() {
    let f = fixture().await;
    f.m.block.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let v = prepare(&m).await;
    let a = m.clone();
    let id = v.id.clone();
    let first =
        tokio::spawn(async move { a.send_sms_login(&id, "owner", "first-proof".into()).await });
    while !f.m.called.load(Ordering::SeqCst) {
        tokio::task::yield_now().await;
    }
    let b = m.clone();
    let id = v.id.clone();
    let second =
        tokio::spawn(async move { b.send_sms_login(&id, "owner", "second-proof".into()).await });
    f.m.gate.notify_waiters();
    first.await.unwrap().unwrap();
    assert!(second.await.unwrap().is_err());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn sms_routes_require_site_auth_and_reject_extra_phone_or_ticket_fields() {
    let f = fixture().await;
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
    let a = auth
        .token_service
        .generate_token_pair()
        .unwrap()
        .access_token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = super::super::super::routes::router(m.clone(), auth).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let c = Client::new();
    assert_eq!(
        c.post(format!("{base}/quark-account/sms"))
            .json(&json!({"phone":PHONE}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    let r = c
        .post(format!("{base}/quark-account/sms"))
        .bearer_auth(&a)
        .json(&json!({"phone":PHONE}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get("cache-control").unwrap(), "no-store");
    let v: Value = r.json().await.unwrap();
    let id = v["data"]["id"].as_str().unwrap();
    assert_eq!(
        c.post(format!("{base}/quark-account/sms/{id}/send"))
            .bearer_auth(&a)
            .json(&json!({"captcha_data":"proof","phone":"another"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        422
    );
    assert_eq!(
        c.post(format!("{base}/quark-account/sms/{id}/commit"))
            .bearer_auth(&a)
            .json(&json!({"code":"1234","service_ticket":"untrusted"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        422
    );
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn sms_login_cannot_take_over_another_accounts_pending_tasks() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let old = AccountProfile {
        fingerprint: "a".repeat(64),
        nickname: "Original".into(),
        verified_at: chrono::Utc::now().timestamp(),
        membership: None,
        phone: None,
        avatar_url: None,
    };
    m.api
        .install_account(VerifiedSession {
            cookie: "__pus=original; __puus=original-session".into(),
            profile: old,
        })
        .await
        .unwrap();
    let task = m.create("original-fid".into()).await.unwrap();
    m.pause_all().await.unwrap();
    let attempt = prepare(&m).await;
    send_code(&m, &attempt.id).await;
    m.commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .unwrap();
    assert!(m.apply_sms_login(&attempt.id, "owner").await.is_err());
    assert_eq!(
        m.api.account_snapshot().profile.unwrap().nickname,
        "Original"
    );
    assert!(m.get(&task).await.is_ok());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn sms_apply_retains_the_verified_candidate_until_writers_and_scans_are_idle() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let attempt = prepare(&m).await;
    send_code(&m, &attempt.id).await;
    m.commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .unwrap();
    let scan = m.scans.lock().await;
    assert!(m.apply_sms_login(&attempt.id, "owner").await.is_err());
    assert!(!m.api.account_snapshot().has_session);
    drop(scan);
    assert_eq!(
        m.apply_sms_login(&attempt.id, "owner").await.unwrap().state,
        "succeeded"
    );
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn expiring_a_verified_sms_candidate_prevents_late_apply() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let attempt = prepare(&m).await;
    send_code(&m, &attempt.id).await;
    m.commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .unwrap();
    m.sms.lock().await.as_mut().unwrap().created = Instant::now() - Duration::from_secs(601);
    assert!(m.apply_sms_login(&attempt.id, "owner").await.is_err());
    assert!(!m.api.account_snapshot().has_session);
    m.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "manual SMS browser fixture"]
async fn sms_browser_fixture() {
    let Ok(info) = std::env::var("QUARK_SMS_UI_INFO") else {
        return;
    };
    let f = fixture().await;
    if std::env::var("QUARK_SLIDER_UI").is_ok() {
        f.m.slider_once.store(true, Ordering::SeqCst);
    }
    let root = tempfile::tempdir().unwrap();
    let m = manager(root.path(), &f).await;
    let auth = Arc::new(crate::web_auth::WebAuthState::new(
        crate::web_auth::WebAuthConfig::default(),
        crate::web_auth::AuthCredentials::default(),
        None,
        Arc::new(crate::web_auth::AuthStore::new_in_memory()),
    ));
    let frontend = std::path::PathBuf::from(std::env::var("QUARK_SMS_UI_DIST").unwrap());
    let app = Router::new()
        .nest(
            "/api/v1",
            super::super::super::routes::router(m, auth.clone()).await,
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
        json!({"port":listener.local_addr().unwrap().port(),"root":root.path()}).to_string(),
    )
    .unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[tokio::test]
async fn code_submission_security_requirement_keeps_the_same_session_and_stops_login() {
    let f = fixture().await;
    f.m.commit_status.store(20180001, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    let attempt = prepare(&m).await;
    send_code(&m, &attempt.id).await;
    let view = m
        .commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .unwrap();
    assert_eq!(view.id, attempt.id);
    assert_eq!(view.state, "captcha_required");
    assert_eq!(view.captcha.scene_id, "y9x7vx0s");
    assert!(m.sms.lock().await.as_ref().unwrap().captcha_data.is_empty());
    assert_eq!(f.m.sends.load(Ordering::SeqCst), 1);
    assert!(!m.api.account_snapshot().has_session);
    assert!(m.apply_sms_login(&attempt.id, "owner").await.is_err());
    assert!(m
        .commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .is_err());
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn pool_sms_apply_keeps_original_account_tasks_and_shares_the_sms_rate_budget() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(&dir.path().join("legacy"), &f).await;
    m.api
        .install_account(VerifiedSession {
            cookie: "__pus=original; __puus=original-session".into(),
            profile: AccountProfile {
                fingerprint: "a".repeat(64),
                nickname: "Original".into(),
                verified_at: chrono::Utc::now().timestamp(),
                membership: None,
                phone: None,
                avatar_url: None,
            },
        })
        .await
        .unwrap();
    let task = m.create("original-fid".into()).await.unwrap();
    m.pause_all().await.unwrap();
    let pool = crate::quark::accounts::AccountPool::open(m.clone(), &dir.path().join("accounts"))
        .await
        .unwrap();
    let attempt = prepare(&m).await;
    send_code(&m, &attempt.id).await;
    m.commit_sms_login(&attempt.id, "owner", "1234".into())
        .await
        .unwrap();
    assert!(matches!(
        pool.apply_sms(&attempt.id, "another-owner", None).await,
        Err(Error::NotFound)
    ));
    let applied = pool
        .apply_sms(&attempt.id, "owner", Some("default"))
        .await
        .unwrap();
    assert_eq!(applied.state, "succeeded");
    assert_eq!(
        m.api.account_snapshot().profile.unwrap().nickname,
        "Original"
    );
    assert!(m.get(&task).await.is_ok());
    let active = pool.active(None).await.unwrap();
    assert!(active.list().await.is_empty());
    assert!(Arc::ptr_eq(&active.sms_rate, &m.sms_rate));
    assert!(
        active
            .prepare_sms_login("owner".into(), "13900000000".into())
            .await
            .unwrap()
            .resend_at
            > chrono::Utc::now().timestamp()
    );
    drop(active);
    pool.shutdown().await.unwrap();
}
