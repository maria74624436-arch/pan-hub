use super::{
    accounts::{AccountPool, ActiveAccount},
    model::ShareRef,
    Error, Result,
};
use crate::web_auth::{web_auth_middleware, WebAuthState};
use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        Path, Query, State,
    },
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn expected_account(headers: &axum::http::HeaderMap) -> Result<Option<&str>> {
    headers
        .get("x-quark-account")
        .map(|h| {
            h.to_str()
                .map_err(|_| Error::Invalid("invalid account header".into()))
        })
        .transpose()
}
#[async_trait::async_trait]
impl axum::extract::FromRequestParts<Arc<AccountPool>> for ActiveAccount {
    type Rejection = Error;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        pool: &Arc<AccountPool>,
    ) -> Result<Self> {
        pool.active(expected_account(&parts.headers)?).await
    }
}
async fn accounts(State(pool): State<Arc<AccountPool>>) -> Response {
    no_store(ok(pool.list().await))
}
async fn account_alerts(State(pool): State<Arc<AccountPool>>) -> Response {
    no_store(ok(pool.account_alerts().await))
}
async fn refresh_account_metadata(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        pool.refresh_metadata(&id, expected_account(&headers)?),
    )
    .await
    .map_err(|_| Error::Protocol("账号资料刷新超时，请稍后重试".into()))??;
    Ok(no_store(ok(result)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PhoneNote {
    phone: String,
}
async fn set_account_phone(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<PhoneNote>,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .set_phone_note(&id, &req.phone, expected_account(&headers)?)
        .await?)))
}
async fn switch_account(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .switch(&id, expected_account(&headers)?)
        .await?)))
}
async fn remove_account(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .remove_account(&id, expected_account(&headers)?)
        .await?)))
}
async fn download_location(
    State(pool): State<Arc<AccountPool>>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .download_location(expected_account(&headers)?)
        .await?)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetDownloadLocation {
    path: std::path::PathBuf,
}
async fn set_download_location(
    State(pool): State<Arc<AccountPool>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<SetDownloadLocation>,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .set_download_location(req.path, expected_account(&headers)?)
        .await?)))
}
#[derive(Serialize)]
struct Envelope<T> {
    code: u16,
    message: String,
    data: T,
}
fn ok<T: Serialize>(data: T) -> Json<Envelope<T>> {
    Json(Envelope {
        code: 0,
        message: String::new(),
        data,
    })
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match &self {
            Error::Invalid(_) => 400,
            Error::NotFound => 404,
            Error::AccountRequired => 401,
            Error::Conflict(_) => 409,
            _ => 500,
        };
        (
            axum::http::StatusCode::from_u16(status).unwrap(),
            Json(json!({"code":status,"message":self.to_string(),"error":self})),
        )
            .into_response()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    remote_id: String,
}
async fn create(m: ActiveAccount, Json(req): Json<Create>) -> Result<impl IntoResponse> {
    Ok(ok(m.create(req.remote_id).await?))
}
async fn create_share(m: ActiveAccount, Json(req): Json<ShareRef>) -> Result<impl IntoResponse> {
    Ok(ok(m.create_share(req).await?))
}
async fn create_share_link(
    m: ActiveAccount,
    Json(req): Json<super::share_links::CreateShare>,
) -> Result<Response> {
    Ok(no_store(ok(m.create_share_link(req).await?)))
}
async fn share_link_status(m: ActiveAccount, Path(id): Path<String>) -> Result<Response> {
    Ok(no_store(ok(m.share_link_status(&id).await?)))
}
async fn revoke_share_link(m: ActiveAccount, Path(id): Path<String>) -> Result<Response> {
    Ok(no_store(ok(m.revoke_share_link(&id).await?)))
}
async fn recognize_shares(
    m: ActiveAccount,
    Json(req): Json<super::share_import::RecognizeRequest>,
) -> Result<Response> {
    let operation = async {
        let _scan = m.scans.lock().await;
        if m.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        m.api
            .recognize_shares(req, &m.shutting_down.child_token())
            .await
    };
    let result = tokio::time::timeout(Duration::from_secs(90), operation)
        .await
        .map_err(|_| Error::Protocol("识别超时，请减少分享数量后重试".into()))??;
    Ok(no_store(ok(result)))
}
async fn browse_share(
    m: ActiveAccount,
    Json(req): Json<super::share_import::BrowseRequest>,
) -> Result<Response> {
    let operation = async {
        let _scan = m.scans.lock().await;
        if m.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        m.api
            .browse_share(req, &m.shutting_down.child_token())
            .await
    };
    let result = tokio::time::timeout(Duration::from_secs(90), operation)
        .await
        .map_err(|_| Error::Protocol("读取分享目录超时，请重试".into()))??;
    Ok(no_store(ok(result)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveCommand {
    command: String,
}
async fn resolve_command(m: ActiveAccount, Json(req): Json<ResolveCommand>) -> Result<Response> {
    let operation = async {
        let _scan = m.scans.lock().await;
        if m.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        m.api
            .resolve_command(&req.command, &m.shutting_down.child_token())
            .await
    };
    let result = tokio::time::timeout(Duration::from_secs(35), operation)
        .await
        .map_err(|_| Error::Protocol("口令解析超时，请稍后重试".into()))??;
    Ok(no_store(ok(result)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitGroup {
    plan_id: String,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ResumeGroup {
    #[serde(default)]
    retry_failed: bool,
}
async fn preview_group(
    m: ActiveAccount,
    Json(source): Json<super::plan::DirectorySource>,
) -> Result<impl IntoResponse> {
    Ok(ok(m.preview_directory(source).await?))
}
async fn create_group(m: ActiveAccount, Json(req): Json<CommitGroup>) -> Result<impl IntoResponse> {
    Ok(ok(m.create_group(&req.plan_id).await?))
}
async fn download_directory(
    m: ActiveAccount,
    Json(source): Json<super::plan::DirectorySource>,
) -> Result<impl IntoResponse> {
    Ok(ok(m.download_directory(source).await?))
}
async fn list_groups(m: ActiveAccount) -> impl IntoResponse {
    ok(m.list_groups().await)
}
async fn start_scan(
    m: ActiveAccount,
    Json(source): Json<super::plan::DirectorySource>,
) -> Result<impl IntoResponse> {
    Ok(ok(m.manager().start_scan(source).await?))
}
async fn scan_job(m: ActiveAccount, Path(id): Path<String>) -> Result<Response> {
    Ok(no_store(ok(m.scan_job(&id).await?)))
}
async fn cancel_scan(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.cancel_scan(&id).await?;
    Ok(ok("cancelled"))
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct GroupTaskQuery {
    #[serde(default)]
    status: super::groups::StatusFilter,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_group_page")]
    limit: usize,
}
fn default_group_page() -> usize {
    100
}
async fn verification(m: ActiveAccount) -> Response {
    no_store(ok(m.verification().await))
}
async fn start_verification(m: ActiveAccount) -> Result<Response> {
    Ok(no_store(ok(m.manager().start_verification().await?)))
}
async fn cancel_verification(m: ActiveAccount) -> Result<impl IntoResponse> {
    m.cancel_verification().await?;
    Ok(ok("cancelled"))
}
async fn task_page(m: ActiveAccount, Query(q): Query<GroupTaskQuery>) -> Result<Response> {
    Ok(no_store(ok(m
        .task_page(q.status, q.offset, q.limit)
        .await?)))
}
async fn group_tasks(
    m: ActiveAccount,
    Path(id): Path<String>,
    Query(q): Query<GroupTaskQuery>,
) -> Result<Response> {
    Ok(no_store(ok(m
        .group_tasks(&id, q.status, q.offset, q.limit)
        .await?)))
}
async fn pause_group(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.pause_group(&id).await?;
    Ok(ok("paused"))
}
async fn resume_group(
    m: ActiveAccount,
    Path(id): Path<String>,
    Json(req): Json<ResumeGroup>,
) -> Result<impl IntoResponse> {
    m.resume_group(&id, req.retry_failed).await?;
    Ok(ok("queued"))
}
async fn remove_group(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.remove_group(&id).await?;
    Ok(ok("group removed; outputs preserved"))
}
#[derive(Deserialize, Default)]
struct AccountQuery {
    #[serde(default)]
    force: bool,
}
fn no_store<T: IntoResponse>(value: T) -> Response {
    let mut response = value.into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
fn login_owner(user: crate::web_auth::OptionalAuthenticatedUser) -> String {
    user.0
        .map(|u| u.claims.jti)
        .unwrap_or_else(|| "local-web-auth-disabled".into())
}
async fn account_status(m: ActiveAccount, Query(q): Query<AccountQuery>) -> Result<Response> {
    Ok(no_store(ok(m.account_status(q.force).await?)))
}
async fn account_logout(m: ActiveAccount) -> Result<Response> {
    Ok(no_store(ok(m.logout_account().await?)))
}
async fn login_begin(
    m: ActiveAccount,
    user: crate::web_auth::OptionalAuthenticatedUser,
) -> Result<Response> {
    Ok(no_store(ok(m
        .begin_account_login(login_owner(user))
        .await?)))
}
async fn login_poll(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
) -> Result<Response> {
    Ok(no_store(ok(m
        .poll_account_login(&id, &login_owner(user))
        .await?)))
}
async fn login_apply(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .apply_qr(&id, &login_owner(user), expected_account(&headers)?)
        .await?)))
}
async fn login_cancel(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
) -> Result<Response> {
    m.cancel_account_login(&id, &login_owner(user)).await?;
    Ok(no_store(ok("cancelled")))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmsPrepare {
    phone: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmsSend {
    captcha_data: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmsCommit {
    code: String,
}
async fn sms_prepare(
    m: ActiveAccount,
    user: crate::web_auth::OptionalAuthenticatedUser,
    Json(req): Json<SmsPrepare>,
) -> Result<Response> {
    Ok(no_store(ok(m
        .prepare_sms_login(login_owner(user), req.phone)
        .await?)))
}
async fn sms_solve(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
) -> Result<Response> {
    Ok(no_store(ok(
        serde_json::json!({"captcha_data":m.solve_sms_challenge(&id,&login_owner(user)).await?}),
    )))
}
async fn sms_send(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
    Json(req): Json<SmsSend>,
) -> Result<Response> {
    Ok(no_store(ok(m
        .send_sms_login(&id, &login_owner(user), req.captcha_data)
        .await?)))
}
async fn sms_commit(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
    Json(req): Json<SmsCommit>,
) -> Result<Response> {
    Ok(no_store(ok(m
        .commit_sms_login(&id, &login_owner(user), req.code)
        .await?)))
}
async fn sms_apply(
    State(pool): State<Arc<AccountPool>>,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    Ok(no_store(ok(pool
        .apply_sms(&id, &login_owner(user), expected_account(&headers)?)
        .await?)))
}
async fn sms_cancel(
    m: ActiveAccount,
    Path(id): Path<String>,
    user: crate::web_auth::OptionalAuthenticatedUser,
) -> Result<Response> {
    m.cancel_sms_login(&id, &login_owner(user)).await?;
    Ok(no_store(ok("cancelled")))
}
async fn runtime(m: ActiveAccount) -> impl IntoResponse {
    ok(m.runtime())
}
async fn list(m: ActiveAccount) -> impl IntoResponse {
    ok(super::groups::visible_tasks(m.list().await))
}
async fn one(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    Ok(ok(m.get(&id).await?))
}
async fn pause_all(m: ActiveAccount) -> Result<impl IntoResponse> {
    m.pause_all().await?;
    Ok(ok("paused"))
}
async fn pause(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.pause(&id).await?;
    Ok(ok("paused"))
}
async fn resume(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.resume(&id).await?;
    Ok(ok("queued"))
}
async fn remove(m: ActiveAccount, Path(id): Path<String>) -> Result<impl IntoResponse> {
    m.remove(&id).await?;
    Ok(ok("removed; local file preserved"))
}
#[derive(Deserialize)]
struct Listing {
    #[serde(default = "root")]
    parent: String,
    #[serde(default = "first")]
    page: u32,
}
fn root() -> String {
    "0".into()
}
fn first() -> u32 {
    1
}
async fn files(m: ActiveAccount, Query(q): Query<Listing>) -> Result<impl IntoResponse> {
    m.ensure_account_ready()?;
    Ok(ok(m
        .api
        .list(&q.parent, q.page, &m.shutting_down.child_token())
        .await?))
}
#[derive(Deserialize, Default)]
struct SocketQuery {
    account_id: Option<String>,
}
async fn socket(
    m: ActiveAccount,
    State(pool): State<Arc<AccountPool>>,
    Query(q): Query<SocketQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response> {
    if q.account_id.as_deref().is_some_and(|id| id != m.id()) {
        return Err(Error::Conflict("当前账号已切换，请刷新页面后重试".into()));
    }
    let mut changes = pool.changed.subscribe();
    let manager = m.manager();
    drop(m);
    let m = manager;
    Ok(ws.on_upgrade(move |mut socket| async move {
        const COALESCE_WINDOW: Duration = Duration::from_millis(150);
        let mut events = m.events.subscribe();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
        let mut last_sent: Option<tokio::time::Instant> = None;
        let mut dirty = false;
        let flush_timer = tokio::time::sleep(COALESCE_WINDOW);
        tokio::pin!(flush_timer);
        loop {
            // Send current projections with 150ms coalescing; never use WS as a durability ACK.
            let should_send = tokio::select! {
                _ = m.shutting_down.cancelled() => break,
                _ = changes.changed() => { let _ = socket.send(Message::Close(None)).await; break; },
                _ = heartbeat.tick() => true,
                _ = &mut flush_timer, if dirty => true,
                event = events.recv() => {
                    if matches!(event, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                    let ready_now = last_sent
                        .map(|t| t.elapsed() >= COALESCE_WINDOW)
                        .unwrap_or(true);
                    if ready_now {
                        true
                    } else {
                        if !dirty {
                            dirty = true;
                            let next_flush = last_sent.unwrap() + COALESCE_WINDOW;
                            flush_timer.as_mut().reset(next_flush);
                        }
                        false
                    }
                }
                message = socket.recv() => {
                    match message {
                        Some(Ok(Message::Ping(bytes))) => {
                            if socket.send(Message::Pong(bytes)).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => {}
                    }
                    false
                }
            };
            if !should_send {
                continue;
            }
            dirty = false;
            last_sent = Some(tokio::time::Instant::now());
            let tasks = m.list().await;
            let groups = m.list_groups_from(&tasks);
            let tasks = super::groups::visible_tasks(tasks);
            let message = json!({
                "version": 1,
                "type": "quark_snapshot",
                "tasks": tasks,
                "groups": groups,
                "runtime": m.runtime()
            });
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(message.to_string()))).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    }).into_response())
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_matches(|c| c == '[' || c == ']');
    bare.eq_ignore_ascii_case("localhost") || bare == "127.0.0.1" || bare == "::1"
}

fn host_only(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(origin_host) = url.host_str() else {
        return false;
    };
    let origin_authority = match url.port() {
        Some(port) => format!("{origin_host}:{port}"),
        None => origin_host.to_string(),
    };
    if origin_authority.eq_ignore_ascii_case(host) {
        return true;
    }
    // Allow local dev proxy (e.g. localhost:5173 -> 127.0.0.1:18888) on loopback interfaces.
    is_loopback_host(origin_host) && is_loopback_host(host_only(host))
}

/// Lightweight same-origin CSRF guard for browser requests once page-level Web auth is disabled.
async fn same_origin_guard(
    request: axum::http::Request<axum::body::Body>,
    next: middleware::Next,
) -> Response {
    let is_ws = request
        .headers()
        .get(axum::http::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let is_mutating = matches!(
        *request.method(),
        axum::http::Method::POST
            | axum::http::Method::PUT
            | axum::http::Method::DELETE
            | axum::http::Method::PATCH
    );
    if is_mutating || is_ws {
        if let Some(site) = request
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
        {
            if site.eq_ignore_ascii_case("cross-site") {
                return (
                    axum::http::StatusCode::FORBIDDEN,
                    Json(json!({"code": 403, "message": "禁止跨站请求"})),
                )
                    .into_response();
            }
        }
        if let Some(origin) = request
            .headers()
            .get(axum::http::header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        {
            let target_host = request
                .headers()
                .get("x-forwarded-host")
                .or_else(|| request.headers().get(axum::http::header::HOST))
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if target_host.is_empty() || !origin_matches_host(origin, target_host) {
                return (
                    axum::http::StatusCode::FORBIDDEN,
                    Json(json!({"code": 403, "message": "禁止跨站请求"})),
                )
                    .into_response();
            }
        }
    }
    next.run(request).await
}

/// Only adapted routes are mounted. Legacy upload/transfer/sync handlers are unreachable.
pub fn pool_router(pool: Arc<AccountPool>, web_auth: Arc<WebAuthState>) -> Router {
    Router::new()
        .route("/quark-accounts", get(accounts))
        .route("/quark-account-alerts", get(account_alerts))
        .route(
            "/quark-accounts/:id/refresh",
            post(refresh_account_metadata),
        )
        .route(
            "/quark-accounts/:id/phone",
            axum::routing::put(set_account_phone),
        )
        .route("/quark-accounts/:id/switch", post(switch_account))
        .route("/quark-accounts/:id", axum::routing::delete(remove_account))
        .route("/downloads", get(list).post(create))
        .route("/quark-account", get(account_status))
        .route("/quark-account/sms", post(sms_prepare))
        .route("/quark-account/sms/:id", axum::routing::delete(sms_cancel))
        .route("/quark-account/sms/:id/send", post(sms_send))
        .route("/quark-account/sms/:id/solve", post(sms_solve))
        .route("/quark-account/sms/:id/commit", post(sms_commit))
        .route("/quark-account/sms/:id/apply", post(sms_apply))
        .route("/quark-account/logout", post(account_logout))
        .route("/quark-account/login", post(login_begin))
        .route(
            "/quark-account/login/:id",
            get(login_poll).delete(login_cancel),
        )
        .route("/quark-account/login/:id/apply", post(login_apply))
        .route("/download-runtime", get(runtime))
        .route(
            "/download-location",
            get(download_location).put(set_download_location),
        )
        .route("/downloads/pause-all", post(pause_all))
        .route("/downloads/share", post(create_share))
        .route("/shares/recognize", post(recognize_shares))
        .route("/share-links", post(create_share_link))
        .route(
            "/share-links/:id",
            get(share_link_status).delete(revoke_share_link),
        )
        .route("/shares/browse", post(browse_share))
        .route("/share-command/resolve", post(resolve_command))
        .route("/directory-plans", post(preview_group))
        .route("/download-groups", get(list_groups).post(create_group))
        .route("/download-groups/directory", post(download_directory))
        .route("/download-groups/scans", post(start_scan))
        .route(
            "/download-groups/scans/:id",
            get(scan_job).delete(cancel_scan),
        )
        .route("/download-groups/:id/tasks", get(group_tasks))
        .route("/download-tasks", get(task_page))
        .route(
            "/download-verification",
            get(verification)
                .post(start_verification)
                .delete(cancel_verification),
        )
        .route("/download-groups/:id/pause", post(pause_group))
        .route("/download-groups/:id/resume", post(resume_group))
        .route("/download-groups/:id", axum::routing::delete(remove_group))
        .route("/downloads/:id", get(one).delete(remove))
        .route("/downloads/:id/pause", post(pause))
        .route("/downloads/:id/resume", post(resume))
        .route("/files", get(files))
        .route("/ws", get(socket))
        .route_layer(middleware::from_fn(same_origin_guard))
        .route_layer(middleware::from_fn_with_state(
            web_auth,
            web_auth_middleware,
        ))
        .fallback(|| async { Error::NotFound })
        .with_state(pool)
}

#[cfg(test)]
pub async fn router(manager: Arc<super::manager::Manager>, auth: Arc<WebAuthState>) -> Router {
    let root = tempfile::tempdir().unwrap();
    let mut pool = AccountPool::open(manager, root.path()).await.unwrap();
    Arc::get_mut(&mut pool).unwrap().test_root = Some(root);
    pool_router(pool, auth)
}

#[cfg(test)]
mod csrf_tests {
    use super::*;

    #[tokio::test]
    async fn same_origin_guard_blocks_cross_site_mutations_and_allows_same_origin() {
        let app = Router::new()
            .route("/act", post(|| async { "ok" }))
            .route("/read", get(|| async { "ok" }))
            .route_layer(middleware::from_fn(same_origin_guard));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::new();

        // Cross-origin POST rejected
        let res = client
            .post(format!("{base}/act"))
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);

        // Sec-Fetch-Site: cross-site rejected
        let res = client
            .post(format!("{base}/act"))
            .header("sec-fetch-site", "cross-site")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);

        // Same-origin POST allowed
        let res = client
            .post(format!("{base}/act"))
            .header("origin", &base)
            .header("sec-fetch-site", "same-origin")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);

        // Loopback Vite dev proxy allowed
        let res = client
            .post(format!("{base}/act"))
            .header("origin", "http://localhost:5173")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);

        // Non-browser curl POST without Origin allowed
        let res = client.post(format!("{base}/act")).send().await.unwrap();
        assert_eq!(res.status(), 200);

        // Cross-origin WebSocket upgrade rejected
        let res = client
            .get(format!("{base}/read"))
            .header("upgrade", "websocket")
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);

        server.abort();
    }
}
