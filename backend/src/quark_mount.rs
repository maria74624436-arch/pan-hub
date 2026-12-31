//! 夸克模块在主进程中的挂载、后台初始化和关机
//!
//! - 路由在启动时同步构造，挂在 `/api/v1/quark`；夸克在监听端口后由后台任务初始化，
//!   主服务不等待夸克恢复。
//! - 状态：`disabled`（未配置或平台不支持）/ `initializing` / `ready` / `failed`。
//! - `/status` 任何状态都可查询（需 Web 认证）；其他请求在就绪前返回 503，
//!   就绪后原样转交夸克自己的 `pool_router`（它自带 Web 认证和同源检查）。
//! - 初始化失败只影响夸克：记录日志、状态置为 `failed`，不向上返回错误。
//! - 对外的 `reason` 只用固定文案，不含路径、原始异常或凭据。

use crate::web_auth::{web_auth_middleware, WebAuthState};
use axum::{
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tracing::{error, info, warn};

/// 夸克模块对外状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarkState {
    Disabled,
    Initializing,
    Ready,
    Failed,
}

impl QuarkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Initializing => "initializing",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
}

enum Phase {
    Disabled(&'static str),
    Initializing,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Ready(Box<Running>),
    Failed(&'static str),
    /// 关机已接管资源
    Closed,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Running {
    router: Router,
    pool: Arc<crate::quark::accounts::AccountPool>,
    health: Option<JoinHandle<()>>,
}

type ShutdownResult = Result<(), &'static str>;

struct Shared {
    phase: RwLock<Phase>,
    shutdown: CancellationToken,
    supervisor: tokio::sync::Mutex<Option<JoinHandle<ShutdownResult>>>,
    /// 未就绪时的统一回应（带 Web 认证）
    not_ready: Router,
}

impl Shared {
    fn snapshot(&self) -> (QuarkState, Option<&'static str>) {
        match &*self.phase.read().unwrap_or_else(|e| e.into_inner()) {
            Phase::Disabled(reason) => (QuarkState::Disabled, Some(*reason)),
            Phase::Initializing => (QuarkState::Initializing, None),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Phase::Ready(_) => (QuarkState::Ready, None),
            Phase::Failed(reason) => (QuarkState::Failed, Some(*reason)),
            Phase::Closed => (QuarkState::Failed, Some("服务正在关闭")),
        }
    }
}

/// 夸克挂载句柄：主进程持有，用于启动后台初始化和关机
#[derive(Clone)]
pub struct QuarkMount {
    shared: Arc<Shared>,
    config: Arc<Result<Option<QuarkConfig>, &'static str>>,
}

/// 从环境变量读取的夸克配置
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarkConfig {
    pub session: std::path::PathBuf,
    pub download_root: std::path::PathBuf,
    pub accounts_root: std::path::PathBuf,
    pub account_key: String,
    pub locations_root: Option<std::path::PathBuf>,
    pub work_root: Option<std::path::PathBuf>,
    pub file_workers: usize,
    pub range_workers: usize,
    pub check_interval: Option<Duration>,
}

/// 解析夸克环境变量
///
/// - 未设置 `QUARK_ACCOUNTS_ROOT`：返回 `Ok(None)`（夸克不启用）
/// - 设置了但为空、缺少必需项或格式错误：返回固定文案的错误
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn parse_config(
    var: impl Fn(&str) -> Option<String>,
) -> Result<Option<QuarkConfig>, &'static str> {
    let Some(accounts_root) = var("QUARK_ACCOUNTS_ROOT") else {
        return Ok(None);
    };
    let required = |value: Option<String>, missing: &'static str| -> Result<String, &'static str> {
        match value {
            Some(v) if !v.trim().is_empty() => Ok(v),
            _ => Err(missing),
        }
    };
    let absolute =
        |value: String, invalid: &'static str| -> Result<std::path::PathBuf, &'static str> {
            let path = std::path::PathBuf::from(value);
            if path.is_absolute() {
                Ok(path)
            } else {
                Err(invalid)
            }
        };
    let optional_path =
        |name: &str, invalid: &'static str| -> Result<Option<std::path::PathBuf>, &'static str> {
            match var(name) {
                None => Ok(None),
                Some(v) if v.trim().is_empty() => Err(invalid),
                Some(v) => absolute(v, invalid).map(Some),
            }
        };

    let accounts_root = absolute(
        required(Some(accounts_root), "QUARK_ACCOUNTS_ROOT 为空")?,
        "QUARK_ACCOUNTS_ROOT 必须是绝对路径",
    )?;
    let session = absolute(
        required(var("QUARK_SESSION"), "缺少 QUARK_SESSION")?,
        "QUARK_SESSION 必须是绝对路径",
    )?;
    let download_root = absolute(
        required(var("QUARK_DOWNLOAD_ROOT"), "缺少 QUARK_DOWNLOAD_ROOT")?,
        "QUARK_DOWNLOAD_ROOT 必须是绝对路径",
    )?;
    let account_key = required(var("QUARK_ACCOUNT_KEY"), "缺少 QUARK_ACCOUNT_KEY")?;
    if account_key.len() > 128 {
        return Err("QUARK_ACCOUNT_KEY 无效");
    }
    let locations_root = optional_path(
        "QUARK_DOWNLOAD_LOCATIONS_ROOT",
        "QUARK_DOWNLOAD_LOCATIONS_ROOT 必须是绝对路径",
    )?;
    let work_root = optional_path("QUARK_WORK_ROOT", "QUARK_WORK_ROOT 必须是绝对路径")?;
    if work_root.is_some() && locations_root.is_none() {
        return Err("设置 QUARK_WORK_ROOT 时必须同时设置 QUARK_DOWNLOAD_LOCATIONS_ROOT");
    }

    use crate::quark::{
        accounts::health::parse_interval,
        manager::{parse_file_workers, parse_range_workers},
    };
    let file_workers = parse_file_workers(var("QUARK_FILE_WORKERS").as_deref())
        .map_err(|_| "QUARK_FILE_WORKERS 无效")?;
    let range_workers = parse_range_workers(var("QUARK_RANGE_WORKERS").as_deref())
        .map_err(|_| "QUARK_RANGE_WORKERS 无效")?;
    let check_interval = parse_interval(var("QUARK_ACCOUNT_CHECK_INTERVAL_SECS").as_deref())
        .map_err(|_| "QUARK_ACCOUNT_CHECK_INTERVAL_SECS 无效")?;

    Ok(Some(QuarkConfig {
        session,
        download_root,
        accounts_root,
        account_key,
        locations_root,
        work_root,
        file_workers,
        range_workers,
        check_interval,
    }))
}

impl QuarkMount {
    /// 读取进程环境变量构造挂载（不触碰任何夸克数据）
    pub fn from_env(auth: Arc<WebAuthState>) -> Self {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let config = parse_config(|name| std::env::var(name).ok());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let config = Ok(None);
        Self::new(config, auth)
    }

    pub fn new(config: Result<Option<QuarkConfig>, &'static str>, auth: Arc<WebAuthState>) -> Self {
        let phase = match &config {
            Err(reason) => Phase::Failed(reason),
            Ok(None) => Phase::Disabled("未配置夸克"),
            Ok(Some(_)) if !cfg!(any(target_os = "linux", target_os = "macos")) => {
                Phase::Disabled("当前平台不支持夸克")
            }
            Ok(Some(_)) => Phase::Initializing,
        };
        if let Err(reason) = &config {
            error!("夸克配置无效，夸克模块不启用: {}", reason);
        }
        let not_ready = Router::new()
            .fallback(not_ready_response)
            .layer(middleware::from_fn_with_state(auth, web_auth_middleware));
        Self {
            shared: Arc::new(Shared {
                phase: RwLock::new(phase),
                shutdown: CancellationToken::new(),
                supervisor: tokio::sync::Mutex::new(None),
                not_ready,
            }),
            config: Arc::new(config),
        }
    }

    pub fn state(&self) -> (QuarkState, Option<&'static str>) {
        self.shared.snapshot()
    }

    /// 挂到 `/api/v1/quark` 的路由
    pub fn router(&self, auth: Arc<WebAuthState>) -> Router {
        Router::new()
            .route(
                "/status",
                get(status_handler)
                    .route_layer(middleware::from_fn_with_state(auth, web_auth_middleware)),
            )
            .fallback(dispatch)
            .with_state(self.shared.clone())
    }

    /// 在监听端口之后调用：后台打开夸克数据，不阻塞主服务
    pub fn spawn_init(&self, auth: Arc<WebAuthState>) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let Ok(Some(config)) = self.config.as_ref().clone() else {
                return;
            };
            // 先取得槽位再启动任务，关机接管后不再派生无人等待的任务。
            let Ok(mut slot) = self.shared.supervisor.try_lock() else {
                return;
            };
            if slot.is_some() || self.shared.shutdown.is_cancelled() {
                return;
            }
            let shared = self.shared.clone();
            let runtime = tokio::runtime::Handle::current();
            // 夸克恢复时有大量同步文件操作，放到阻塞线程，避免占满异步工作线程
            let worker = {
                let shared = shared.clone();
                tokio::task::spawn_blocking(move || {
                    runtime.block_on(initialize(config, auth, shared))
                })
            };
            let supervisor = tokio::spawn(async move {
                match worker.await {
                    Ok(result) => result,
                    Err(e) => {
                        error!("夸克初始化任务异常退出: {}", e);
                        let mut phase = shared.phase.write().unwrap_or_else(|e| e.into_inner());
                        if matches!(*phase, Phase::Initializing) {
                            *phase = Phase::Failed("夸克初始化任务异常");
                        }
                        Err("夸克初始化任务异常，无法确认清理完成")
                    }
                }
            });
            *slot = Some(supervisor);
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = auth;
    }

    /// 关闭夸克：通知初始化停止、停止健康检查、暂停全部任务并等待写入者退出
    ///
    /// 返回 `Err` 表示未能在预算内确认关闭完成（断点只在 fsync 后提交，重启后需核查账本）。
    pub async fn shutdown(&self, budget: Duration) -> Result<(), &'static str> {
        self.shared.shutdown.cancel();
        tokio::time::timeout(budget, self.close())
            .await
            .map_err(|_| "夸克关闭超时，底层写入可能仍未结束")?
    }

    async fn close(&self) -> ShutdownResult {
        let supervisor = self.shared.supervisor.lock().await.take();
        let init_result = match supervisor {
            Some(handle) => handle.await.unwrap_or(Err("夸克监督任务异常退出")),
            None => Ok(()),
        };

        let previous = {
            let mut phase = self.shared.phase.write().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *phase, Phase::Closed)
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Phase::Ready(running) = previous {
            let Running { pool, health, .. } = *running;
            if let Some(health) = health {
                health.abort();
                let _ = health.await;
            }
            info!("正在暂停夸克任务...");
            pool.shutdown().await.map_err(|e| {
                error!("夸克任务关闭失败: {:?}", e);
                "夸克任务关闭失败"
            })?;
            info!("夸克任务已暂停，写入者已退出");
        }
        init_result
    }
}

async fn status_handler(State(shared): State<Arc<Shared>>) -> Response {
    let (state, reason) = shared.snapshot();
    Json(json!({
        "code": 0,
        "message": "ok",
        "data": { "state": state.as_str(), "reason": reason },
    }))
    .into_response()
}

async fn not_ready_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "code": 503, "message": "夸克暂不可用", "data": null })),
    )
        .into_response()
}

/// 就绪时把（已去掉 `/api/v1/quark` 前缀的）请求原样交给夸克路由；
/// 查询参数、ConnectInfo 和 WS 升级信息都在请求里一并转交。
async fn dispatch(State(shared): State<Arc<Shared>>, request: Request<Body>) -> Response {
    let target = {
        let phase = shared.phase.read().unwrap_or_else(|e| e.into_inner());
        match &*phase {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Phase::Ready(running) => running.router.clone(),
            _ => shared.not_ready.clone(),
        }
    };
    match target.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn describe(error: &crate::quark::Error) -> &'static str {
    use crate::quark::Error;
    match error {
        Error::Integrity(_) => "夸克账本或账号索引校验失败",
        Error::Conflict(_) => "夸克数据存在冲突",
        Error::Invalid(_) => "夸克配置或数据无效",
        Error::Storage => "夸克存储读写失败",
        _ => "夸克初始化失败",
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn initialize(
    config: QuarkConfig,
    auth: Arc<WebAuthState>,
    shared: Arc<Shared>,
) -> ShutdownResult {
    use crate::quark::{
        accounts::AccountPool,
        api::QuarkApi,
        manager::Manager,
        preflight::{self, PreflightConfig},
        routes,
    };

    let started = std::time::Instant::now();
    let fail = |reason: &'static str| {
        let mut phase = shared.phase.write().unwrap_or_else(|e| e.into_inner());
        if matches!(*phase, Phase::Initializing) {
            *phase = Phase::Failed(reason);
        }
        // 启动失败仅禁用夸克，只有资源清理失败才影响进程退出码。
        Ok(())
    };

    // 1. 只读预检：缺失或不符时不创建任何文件、锁或空会话
    info!("夸克初始化：预检");
    let report = match preflight::run(&PreflightConfig {
        session: config.session.clone(),
        account_key: config.account_key.clone(),
        download_root: config.download_root.clone(),
        accounts_root: config.accounts_root.clone(),
        locations_root: config.locations_root.clone(),
        work_root: config.work_root.clone(),
    }) {
        Ok(report) => report,
        Err(e) => {
            error!("夸克预检失败: {}", e);
            return fail(e.reason());
        }
    };
    info!(
        "夸克预检通过：{} 个账号，当前账号 {}{}",
        report.accounts,
        report.active_id,
        if report.empty_slots.is_empty() {
            String::new()
        } else {
            format!("，空槽位 {:?}", report.empty_slots)
        }
    );
    if shared.shutdown.is_cancelled() {
        return fail("服务正在关闭");
    }

    // 2. 打开既有会话（不补建）、账本和账号池；这一步可能写盘
    info!("夸克初始化：打开会话和任务账本");
    let api = match QuarkApi::load(config.session.clone()) {
        Ok(api) => api,
        Err(e) => {
            error!("夸克会话打开失败: {:?}", e);
            return fail(describe(&e));
        }
    };
    let manager = match Manager::open_with_workers(
        &config.download_root,
        api,
        config.account_key.clone(),
        config.file_workers,
        config.range_workers,
    )
    .await
    {
        Ok(manager) => manager,
        Err(e) => {
            error!("夸克任务账本打开失败: {:?}", e);
            return fail(describe(&e));
        }
    };
    if shared.shutdown.is_cancelled() {
        manager
            .shutdown()
            .await
            .map_err(|_| "关机期间释放夸克任务管理器失败")?;
        return fail("服务正在关闭");
    }
    info!("夸克初始化：加载账号池");
    let pool = match AccountPool::open_with_locations(
        manager.clone(),
        &config.accounts_root,
        config.locations_root.as_deref(),
        config.work_root.as_deref(),
    )
    .await
    {
        Ok(pool) => pool,
        Err(e) => {
            error!("夸克账号池打开失败: {:?}", e);
            let result = manager.shutdown().await;
            fail(describe(&e))?;
            return result.map_err(|_| "夸克初始化失败后释放任务管理器出错");
        }
    };

    // 3. 一次性发布路由和池句柄；关机信号优先
    let router = routes::pool_router(pool.clone(), auth);
    let published = {
        let mut phase = shared.phase.write().unwrap_or_else(|e| e.into_inner());
        if shared.shutdown.is_cancelled() || !matches!(*phase, Phase::Initializing) {
            false
        } else {
            let health = config.check_interval.map(|every| {
                info!("夸克账号定期检查已启用，间隔 {} 秒", every.as_secs());
                pool.spawn_health_check(every)
            });
            *phase = Phase::Ready(Box::new(Running {
                router,
                pool: pool.clone(),
                health,
            }));
            true
        }
    };
    if !published {
        return pool
            .shutdown()
            .await
            .map_err(|_| "关机期间释放夸克账号池失败");
    }
    let elapsed = started.elapsed();
    info!("夸克模块就绪，用时 {:.1} 秒", elapsed.as_secs_f64());
    if elapsed > Duration::from_secs(60) {
        warn!("夸克初始化耗时超过 60 秒");
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    const BASE: &[(&str, &str)] = &[
        ("QUARK_ACCOUNTS_ROOT", "/data/accounts"),
        ("QUARK_SESSION", "/data/private/web-session.json"),
        ("QUARK_DOWNLOAD_ROOT", "/data/downloads"),
        ("QUARK_ACCOUNT_KEY", "quark:test"),
    ];

    fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut all: Vec<_> = BASE.to_vec();
        for (k, v) in extra {
            all.retain(|(key, _)| key != k);
            all.push((k, v));
        }
        all
    }

    #[test]
    fn unset_accounts_root_disables_quark() {
        assert_eq!(parse_config(vars(&[])), Ok(None));
    }

    #[test]
    fn defaults_match_the_standalone_service() {
        let config = parse_config(vars(BASE)).unwrap().unwrap();
        assert_eq!(config.file_workers, 5);
        assert_eq!(config.range_workers, 1);
        assert_eq!(config.check_interval, Some(Duration::from_secs(3600)));
        assert_eq!(config.locations_root, None);
    }

    #[test]
    fn invalid_values_fail_instead_of_falling_back() {
        for extra in [
            ("QUARK_ACCOUNTS_ROOT", ""),
            ("QUARK_ACCOUNTS_ROOT", "relative/path"),
            ("QUARK_SESSION", ""),
            ("QUARK_FILE_WORKERS", "0"),
            ("QUARK_FILE_WORKERS", "6"),
            ("QUARK_RANGE_WORKERS", "x"),
            ("QUARK_RANGE_WORKERS", " 3"),
            ("QUARK_ACCOUNT_CHECK_INTERVAL_SECS", "5"),
            ("QUARK_WORK_ROOT", "/mnt/storage/.quark-native"),
        ] {
            assert!(parse_config(vars(&with(&[extra]))).is_err(), "{extra:?}");
        }
        let mut missing: Vec<_> = BASE.to_vec();
        missing.retain(|(k, _)| *k != "QUARK_ACCOUNT_KEY");
        assert!(parse_config(vars(&missing)).is_err());
    }

    #[test]
    fn zero_interval_disables_the_check() {
        let config = parse_config(vars(&with(&[("QUARK_ACCOUNT_CHECK_INTERVAL_SECS", "0")])))
            .unwrap()
            .unwrap();
        assert_eq!(config.check_interval, None);
    }
}

/// 主进程挂载方式的集成测试：路由分发、认证、后台初始化、WS 转交和关机
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod integration_tests {
    use super::*;
    use crate::web_auth::{AuthCredentials, AuthMode, AuthStore, WebAuthConfig};
    use std::path::Path;

    fn auth(enabled: bool) -> Arc<WebAuthState> {
        Arc::new(WebAuthState::new(
            WebAuthConfig {
                enabled,
                mode: if enabled {
                    AuthMode::Password
                } else {
                    AuthMode::None
                },
            },
            AuthCredentials::default(),
            Some("test-secret".into()),
            Arc::new(AuthStore::new_in_memory()),
        ))
    }

    /// 与 main.rs 相同的组装方式：一个占位的百度 /api/v1 和夸克挂载
    fn app(mount: &QuarkMount, auth: Arc<WebAuthState>) -> Router {
        let baidu = Router::new()
            .route("/downloads", get(|| async { "baidu" }))
            .route("/files", get(|| async { "baidu" }))
            .layer(middleware::from_fn_with_state(
                auth.clone(),
                web_auth_middleware,
            ));
        Router::new()
            .nest("/api/v1", baidu)
            .nest("/api/v1/quark", mount.router(auth))
            .fallback(|| async { "spa" })
    }

    async fn serve(app: Router) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        addr
    }

    async fn get_text(client: &reqwest::Client, url: String, token: Option<&str>) -> (u16, String) {
        let mut request = client.get(url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    /// 用夸克自己的打开流程生成一份“已有部署”，关闭后释放全部锁
    async fn existing_deployment(base: &Path) -> QuarkConfig {
        use crate::quark::{accounts::AccountPool, api::QuarkApi, manager::Manager};
        let config = QuarkConfig {
            session: base.join("private/web-session.json"),
            download_root: base.join("downloads"),
            accounts_root: base.join("accounts"),
            account_key: "quark:test".into(),
            locations_root: None,
            work_root: None,
            file_workers: 1,
            range_workers: 1,
            check_interval: None,
        };
        std::fs::create_dir_all(base.join("private")).unwrap();
        let api = QuarkApi::load_or_initialize(config.session.clone()).unwrap();
        let manager = Manager::open_with_workers(
            &config.download_root,
            api,
            config.account_key.clone(),
            1,
            1,
        )
        .await
        .unwrap();
        let pool = AccountPool::open(manager, &config.accounts_root)
            .await
            .unwrap();
        pool.shutdown().await.unwrap();
        drop(pool);
        config
    }

    /// 目录树快照：路径、大小和修改时间
    fn tree(root: &Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    stack.push(path.clone());
                }
                out.push((path, meta.len(), meta.modified().unwrap()));
            }
        }
        out.sort();
        out
    }

    async fn wait_until_settled(mount: &QuarkMount) -> QuarkState {
        for _ in 0..200 {
            let (state, _) = mount.state();
            if state != QuarkState::Initializing {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        QuarkState::Initializing
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_propagates_init_cleanup_errors() {
        let mount = QuarkMount::new(Ok(None), auth(false));
        *mount.shared.supervisor.lock().await = Some(tokio::spawn(async { Err("cleanup failed") }));
        assert_eq!(
            mount.shutdown(Duration::from_secs(1)).await,
            Err("cleanup failed")
        );
    }

    #[tokio::test]
    async fn routes_do_not_collide_and_not_ready_returns_503() {
        let auth = auth(false);
        let config = parse_config(|name| match name {
            "QUARK_ACCOUNTS_ROOT" => Some("/nonexistent/accounts".into()),
            "QUARK_SESSION" => Some("/nonexistent/session.json".into()),
            "QUARK_DOWNLOAD_ROOT" => Some("/nonexistent/downloads".into()),
            "QUARK_ACCOUNT_KEY" => Some("quark:test".into()),
            _ => None,
        });
        // 不启动初始化：保持 initializing
        let mount = QuarkMount::new(config, auth.clone());
        let addr = serve(app(&mount, auth)).await;
        let client = reqwest::Client::new();

        assert_eq!(
            get_text(&client, format!("http://{addr}/api/v1/downloads"), None).await,
            (200, "baidu".into())
        );
        assert_eq!(
            get_text(&client, format!("http://{addr}/api/v1/files"), None).await,
            (200, "baidu".into())
        );
        let (code, body) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/downloads"),
            None,
        )
        .await;
        assert_eq!(code, 503, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["code"], 503);
        assert_eq!(body["data"], serde_json::Value::Null);
        let (code, body) =
            get_text(&client, format!("http://{addr}/api/v1/quark/status"), None).await;
        assert_eq!(code, 200);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["code"], 0);
        assert_eq!(body["data"]["state"], "initializing");
        assert_eq!(body["data"]["reason"], serde_json::Value::Null);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn web_auth_protects_status_and_not_ready_requests() {
        let auth = auth(true);
        let mount = QuarkMount::new(Ok(None), auth.clone());
        let addr = serve(app(&mount, auth.clone())).await;
        let client = reqwest::Client::new();

        for path in [
            "/api/v1/quark/status",
            "/api/v1/quark/downloads",
            "/api/v1/downloads",
        ] {
            let (code, _) = get_text(&client, format!("http://{addr}{path}"), None).await;
            assert_eq!(code, 419, "{path}");
        }
        let token = auth
            .token_service
            .generate_token_pair()
            .unwrap()
            .access_token;
        let (code, body) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/status"),
            Some(&token),
        )
        .await;
        assert_eq!(code, 200);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["data"]["state"], "disabled");
        let (code, _) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/downloads"),
            Some(&token),
        )
        .await;
        assert_eq!(code, 503);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_preflight_keeps_main_service_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let config = existing_deployment(dir.path()).await;
        std::fs::remove_file(config.accounts_root.join("accounts.json")).unwrap();
        let before = tree(dir.path());
        let auth = auth(false);
        let mount = QuarkMount::new(Ok(Some(config.clone())), auth.clone());
        let addr = serve(app(&mount, auth.clone())).await;
        mount.spawn_init(auth);
        assert_eq!(wait_until_settled(&mount).await, QuarkState::Failed);
        assert_eq!(mount.state().1, Some("夸克账号索引缺失"));
        // 预检失败时不创建、不修改任何文件
        assert_eq!(tree(dir.path()), before);

        let client = reqwest::Client::new();
        assert_eq!(
            get_text(&client, format!("http://{addr}/api/v1/downloads"), None)
                .await
                .0,
            200
        );
        let (_, body) = get_text(&client, format!("http://{addr}/api/v1/quark/status"), None).await;
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["data"]["state"], "failed");
        assert_eq!(body["data"]["reason"], "夸克账号索引缺失");
        assert!(!body.to_string().contains(dir.path().to_str().unwrap()));
        assert!(mount.shutdown(Duration::from_secs(5)).await.is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bad_session_permissions_fail_without_affecting_main_service() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let config = existing_deployment(dir.path()).await;
        std::fs::set_permissions(&config.session, std::fs::Permissions::from_mode(0o644)).unwrap();
        let auth = auth(false);
        let mount = QuarkMount::new(Ok(Some(config)), auth.clone());
        let addr = serve(app(&mount, auth.clone())).await;
        mount.spawn_init(auth);
        assert_eq!(wait_until_settled(&mount).await, QuarkState::Failed);
        let client = reqwest::Client::new();
        assert_eq!(
            get_text(&client, format!("http://{addr}/api/v1/downloads"), None)
                .await
                .0,
            200
        );
        assert!(mount.shutdown(Duration::from_secs(5)).await.is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn existing_deployment_becomes_ready_and_serves_http_and_websocket() {
        use futures::StreamExt;
        let dir = tempfile::tempdir().unwrap();
        let config = existing_deployment(dir.path()).await;
        let auth = auth(false);
        let mount = QuarkMount::new(Ok(Some(config)), auth.clone());
        let addr = serve(app(&mount, auth.clone())).await;
        mount.spawn_init(auth);
        assert_eq!(wait_until_settled(&mount).await, QuarkState::Ready);

        let client = reqwest::Client::new();
        let (code, body) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/quark-accounts"),
            None,
        )
        .await;
        assert_eq!(code, 200, "{body}");
        let (code, body) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/downloads"),
            None,
        )
        .await;
        assert_eq!(code, 200, "{body}");
        // 百度同名路由不受影响
        assert_eq!(
            get_text(&client, format!("http://{addr}/api/v1/downloads"), None).await,
            (200, "baidu".into())
        );
        // 未知夸克路径返回 API 404，不落入 SPA
        let (code, body) = get_text(
            &client,
            format!("http://{addr}/api/v1/quark/no-such-route"),
            None,
        )
        .await;
        assert_eq!(code, 404, "{body}");
        assert_ne!(body, "spa");

        // WS 升级经过分发后由夸克处理，能收到快照
        let (mut socket, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/api/v1/quark/ws?account_id=default"
        ))
        .await
        .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let text = frame.into_text().unwrap();
        assert!(text.contains("quark_snapshot"), "{text}");

        // 关机：WS 被关闭，任务暂停，之后夸克请求回到 503
        assert!(mount.shutdown(Duration::from_secs(10)).await.is_ok());
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match socket.next().await {
                    None | Some(Err(_)) => break,
                    Some(Ok(message)) if message.is_close() => break,
                    Some(Ok(_)) => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "websocket stayed open after shutdown");
        assert_eq!(
            get_text(
                &client,
                format!("http://{addr}/api/v1/quark/downloads"),
                None
            )
            .await
            .0,
            503
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_during_initialization_releases_everything() {
        let dir = tempfile::tempdir().unwrap();
        let config = existing_deployment(dir.path()).await;
        let auth = auth(false);
        let mount = QuarkMount::new(Ok(Some(config.clone())), auth.clone());
        mount.spawn_init(auth.clone());
        // 立即关机：初始化看到取消信号后自行释放资源
        assert!(mount.shutdown(Duration::from_secs(10)).await.is_ok());
        assert_ne!(mount.state().0, QuarkState::Ready);
        // 锁已释放：同一份数据可以再次完整打开
        let again = QuarkMount::new(Ok(Some(config)), auth.clone());
        again.spawn_init(auth);
        assert_eq!(wait_until_settled(&again).await, QuarkState::Ready);
        assert!(again.shutdown(Duration::from_secs(10)).await.is_ok());
    }
}
