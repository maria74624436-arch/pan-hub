use super::{
    api::QuarkApi,
    manager::Manager,
    share_links::{CreateShare, Protection, ShareState},
    Error,
};
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use tokio::sync::Mutex;
struct Mock {
    mode: AtomicUsize,
    creates: Mutex<Vec<Value>>,
    polls: AtomicUsize,
    revokes: AtomicUsize,
    commands: Mutex<Vec<Value>>,
}
struct Fixture {
    base: String,
    mock: Arc<Mock>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
async fn fixture() -> Fixture {
    let mock = Arc::new(Mock {
        mode: AtomicUsize::new(0),
        creates: Mutex::new(Vec::new()),
        polls: AtomicUsize::new(0),
        revokes: AtomicUsize::new(0),
        commands: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/1/clouddrive/share", post(create))
        .route("/1/clouddrive/task", get(task))
        .route("/1/clouddrive/share/password", post(password))
        .route("/1/clouddrive/share/delete", post(revoke))
        .route("/utoken/v2/create", post(create_command))
        .route("/utoken/v2/parse", post(parse_command))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture { base, mock, server }
}
async fn create(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Response {
    m.creates.lock().await.push(body);
    let n = m.creates.lock().await.len();
    match m.mode.load(Ordering::SeqCst) {
        1 => Json(json!({"code":41029,"message":"private-provider-reason"})).into_response(),
        2 => (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"code":0,"data":null})),
        )
            .into_response(),
        _ => Json(json!({"code":0,"data":{"task_id":format!("task-{n}")}})).into_response(),
    }
}
async fn task(
    State(m): State<Arc<Mock>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let n = query["task_id"].strip_prefix("task-").unwrap();
    let poll = m.polls.fetch_add(1, Ordering::SeqCst);
    let status = match m.mode.load(Ordering::SeqCst) {
        4 => 3,
        6 => 1,
        _ => {
            if poll == 0 {
                1
            } else {
                2
            }
        }
    };
    Json(json!({"code":0,"data":{"status":status,"share_id":format!("share-{n}")}}))
}
async fn password(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Json<Value> {
    let n = body["share_id"]
        .as_str()
        .unwrap()
        .strip_prefix("share-")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let bodies = m.creates.lock().await;
    let request = &bodies[n - 1];
    let mut response = json!({"share_url":"https://pan.quark.cn/s/test123","url_type":request["url_type"],"expired_type":request["expired_type"],"passcode":request["passcode"],"expired_at":1893456000000i64});
    if m.mode.load(Ordering::SeqCst) == 3 {
        response["passcode"] = json!("WRNG");
    }
    if m.mode.load(Ordering::SeqCst) == 5 {
        response["share_url"] = json!("https://evil.example/s/test123");
    }
    Json(json!({"code":0,"data":response}))
}
async fn revoke(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["share_ids"].as_array().unwrap().len(), 1);
    assert!(body["share_ids"][0].as_str().unwrap().starts_with("share-"));
    m.revokes.fetch_add(1, Ordering::SeqCst);
    Json(json!({"code":0}))
}
fn request(protection: Protection, expiry: u8) -> CreateShare {
    CreateShare {
        request_id: uuid::Uuid::new_v4().to_string(),
        fids: vec!["file-id".into(), "folder-id".into()],
        title: "分享测试".into(),
        expired_type: expiry,
        passcode: if protection == Protection::Custom {
            Some("Ab12".into())
        } else {
            None
        },
        protection,
    }
}
async fn manager(path: &std::path::Path, f: &Fixture) -> Arc<Manager> {
    let mut api = QuarkApi::mock(&f.base);
    Arc::get_mut(&mut api).unwrap().utoken_test = Some((
        format!("{}/utoken/v2", f.base),
        b"synthetic-command-key".to_vec(),
    ));
    Manager::open(path, api, "quark:share-tests".into())
        .await
        .unwrap()
}
async fn create_command(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Response {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    assert_eq!(body["app"], "QUARKNETDISK");
    assert_eq!(body["businessCode"], "quark_cloud_disk");
    assert_eq!(body["shareCode"], "quark_cloud_disk");
    assert_eq!(body["androidUrl"], body["iOSUrl"]);
    assert_eq!(
        body["dialogTitle"],
        m.creates.lock().await.last().unwrap()["title"]
    );
    assert_eq!(body["expiredTimestamp"], "");
    let mut fields: std::collections::BTreeMap<String, String> =
        serde_json::from_value(body.clone()).unwrap();
    let expected = fields.remove("sign").unwrap();
    let timestamp = fields.remove("timestamp").unwrap();
    let mut mac = Hmac::<Sha1>::new_from_slice(b"synthetic-command-key").unwrap();
    for value in fields.values() {
        mac.update(value.as_bytes());
    }
    mac.update(timestamp.as_bytes());
    assert_eq!(
        expected,
        format!("4e3e{}", hex::encode(mac.finalize().into_bytes()))
    );
    let mut commands = m.commands.lock().await;
    commands.push(body);
    let n = commands.len();
    match m.mode.load(Ordering::SeqCst) {
        7 => Json(json!({"code":"SERVICE_BUSY"})).into_response(),
        9 => Json(json!({"code":"OK","data":{"value":"not-a-command"}})).into_response(),
        _ => Json(json!({"code":"OK","data":{"value":format!("~testcommand{n}~:/")}}))
            .into_response(),
    }
}
async fn parse_command(State(m): State<Arc<Mock>>, Json(body): Json<Value>) -> Json<Value> {
    let n = body["shareSecret"]
        .as_str()
        .unwrap()
        .strip_prefix("testcommand")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let commands = m.commands.lock().await;
    let url = match m.mode.load(Ordering::SeqCst) {
        8 => "https://pan.quark.cn/s/foreign",
        10 => "https://pan.quark.cn/s/test123?pwd=WRNG",
        _ => commands[n - 1]["androidUrl"].as_str().unwrap(),
    };
    Json(json!({"code":"OK","data":{"androidUrl":url}}))
}
#[tokio::test]
async fn share_modes_expirations_and_safe_retries_follow_official_task_flow() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    for protection in [Protection::Public, Protection::Random, Protection::Custom] {
        for expiry in 1..=4 {
            let req = request(protection.clone(), expiry);
            let n = f.mock.creates.lock().await.len();
            let start = m.create_share_link(req.clone()).await.unwrap();
            assert!(matches!(start.state, ShareState::Pending));
            m.create_share_link(req.clone()).await.unwrap();
            assert_eq!(f.mock.creates.lock().await.len(), n + 1);
            let mut view = m.share_link_status(&start.id).await.unwrap();
            if view.state == ShareState::Pending {
                view = m.share_link_status(&start.id).await.unwrap();
            }
            assert!(matches!(view.state, ShareState::Completed));
            let value = view.result.unwrap();
            assert!(value.command.as_ref().unwrap().starts_with("/~testcommand"));
            assert!(value.text.contains(value.command.as_ref().unwrap()));
            assert_eq!(value.expired_type, expiry);
            assert_eq!(value.expires_at, Some(1893456000));
            if protection == Protection::Public {
                assert!(value.passcode.is_none());
                assert!(!value.text.contains("提取码"));
            } else {
                let code = value.passcode.unwrap();
                assert_eq!(code.len(), 4);
                assert!(code.bytes().all(|c| c.is_ascii_alphanumeric()));
                assert!(value.text.contains(&format!("提取码：{code}")));
                if protection == Protection::Custom {
                    assert_eq!(code, "Ab12");
                }
            }
            let mut changed = req.clone();
            changed.title = "different".into();
            assert!(matches!(
                m.create_share_link(changed).await,
                Err(Error::Conflict(_))
            ));
            m.create_share_link(req).await.unwrap();
            assert_eq!(f.mock.creates.lock().await.len(), n + 1);
            assert!(matches!(
                m.revoke_share_link(&start.id).await.unwrap().state,
                ShareState::Revoked
            ));
            m.revoke_share_link(&start.id).await.unwrap();
        }
    }
    assert_eq!(f.mock.revokes.load(Ordering::SeqCst), 12);
    assert!(m.list().await.is_empty());
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn command_failure_retries_only_the_command_and_preserves_the_existing_share() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    for mode in [7, 8, 9, 10] {
        f.mock.mode.store(mode, Ordering::SeqCst);
        let start = m
            .create_share_link(request(Protection::Custom, 2))
            .await
            .unwrap();
        let mut view = m.share_link_status(&start.id).await.unwrap();
        if view.state == ShareState::Pending {
            view = m.share_link_status(&start.id).await.unwrap();
        }
        assert!(matches!(view.state, ShareState::CommandFailed));
        assert!(view.result.as_ref().unwrap().command.is_none());
        assert!(view.can_revoke);
        let creates = f.mock.creates.lock().await.len();
        let commands = f.mock.commands.lock().await.len();
        f.mock.mode.store(0, Ordering::SeqCst);
        let retry = m.share_link_status(&start.id).await.unwrap();
        assert!(matches!(retry.state, ShareState::Completed));
        assert!(retry.result.unwrap().command.is_some());
        assert_eq!(f.mock.creates.lock().await.len(), creates);
        assert_eq!(f.mock.commands.lock().await.len(), commands + 1);
        m.share_link_status(&start.id).await.unwrap();
        assert_eq!(f.mock.commands.lock().await.len(), commands + 1);
        m.revoke_share_link(&start.id).await.unwrap();
    }
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn invalid_options_and_other_account_handles_never_reach_the_provider() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(&dir.path().join("a"), &f).await;
    let other = manager(&dir.path().join("b"), &f).await;
    for mutation in 0..6 {
        let mut req = request(Protection::Custom, 4);
        match mutation {
            0 => req.fids.clear(),
            1 => req.fids = vec!["0".into()],
            2 => req.fids = vec!["a".into(), "a".into()],
            3 => req.expired_type = 5,
            4 => req.passcode = Some("long-password".into()),
            _ => req.title = "\n".into(),
        };
        assert!(m.create_share_link(req).await.is_err());
    }
    assert!(f.mock.creates.lock().await.is_empty());
    let view = m
        .create_share_link(request(Protection::Random, 4))
        .await
        .unwrap();
    assert!(matches!(
        other.share_link_status(&view.id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        other.revoke_share_link(&view.id).await,
        Err(Error::NotFound)
    ));
    assert_eq!(f.mock.polls.load(Ordering::SeqCst), 0);
    assert_eq!(f.mock.revokes.load(Ordering::SeqCst), 0);
    m.shutdown().await.unwrap();
    other.shutdown().await.unwrap();
}
#[tokio::test]
async fn ambiguous_create_and_provider_errors_never_retry_the_creation_post() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    for mode in [1, 2] {
        f.mock.mode.store(mode, Ordering::SeqCst);
        let req = request(Protection::Custom, 2);
        let view = m.create_share_link(req.clone()).await.unwrap();
        if mode == 1 {
            assert!(matches!(view.state, ShareState::Failed));
            assert!(!view.message.unwrap().contains("private-provider"));
        } else {
            assert!(matches!(view.state, ShareState::Unconfirmed));
        }
        let count = f.mock.creates.lock().await.len();
        m.create_share_link(req).await.unwrap();
        assert_eq!(f.mock.creates.lock().await.len(), count);
    }
    m.shutdown().await.unwrap();
}
#[tokio::test]
async fn mismatched_password_or_foreign_links_are_not_presented_as_success() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path(), &f).await;
    for mode in [3, 4, 5] {
        f.mock.mode.store(mode, Ordering::SeqCst);
        let start = m
            .create_share_link(request(Protection::Custom, 2))
            .await
            .unwrap();
        let mut view = m.share_link_status(&start.id).await.unwrap();
        if view.state == ShareState::Pending {
            view = m.share_link_status(&start.id).await.unwrap();
        }
        assert!(matches!(view.state, ShareState::Failed));
        assert!(view.result.is_none());
        assert!(view.can_revoke);
        m.revoke_share_link(&start.id).await.unwrap();
    }
    m.shutdown().await.unwrap();
}

#[tokio::test]
async fn share_routes_require_auth_current_account_and_no_store() {
    let f = fixture().await;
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = super::routes::pool_router(pool.clone(), auth);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    let id = uuid::Uuid::new_v4().to_string();
    let body = json!({"request_id":id,"fids":["folder"],"title":"test","expired_type":2,"protection":"custom","passcode":"Ab12"});
    assert_eq!(
        client
            .post(format!("{base}/share-links"))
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
            .post(format!("{base}/share-links"))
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
    assert!(f.mock.creates.lock().await.is_empty());
    let response = client
        .post(format!("{base}/share-links"))
        .bearer_auth(&token)
        .header("x-quark-account", "default")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    for _ in 0..2 {
        let response = client
            .get(format!("{base}/share-links/{id}"))
            .bearer_auth(&token)
            .header("x-quark-account", "default")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
    assert_eq!(
        client
            .delete(format!("{base}/share-links/{id}"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        419
    );
    let response = client
        .delete(format!("{base}/share-links/{id}"))
        .bearer_auth(&token)
        .header("x-quark-account", "default")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(m.list().await.is_empty());
    server.abort();
    pool.shutdown().await.unwrap();
}
