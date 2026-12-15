use super::*;
use axum::{
    extract::{
        ws::{Message as ServerMessage, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use std::sync::atomic::{AtomicUsize, Ordering};
struct Mock {
    base: String,
    mode: usize,
    disposed: AtomicUsize,
    initial: AtomicUsize,
    mouse: AtomicUsize,
    fallback: AtomicUsize,
    safety: AtomicUsize,
    released: AtomicUsize,
    ups: AtomicUsize,
    closed: AtomicUsize,
    stop: tokio_util::sync::CancellationToken,
}
struct Fixture {
    state: Arc<Mock>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.stop.cancel();
        self.server.abort();
    }
}
async fn fixture(mode: usize) -> Fixture {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let state = Arc::new(Mock {
        base: format!("http://{}", l.local_addr().unwrap()),
        mode,
        disposed: AtomicUsize::new(0),
        initial: AtomicUsize::new(0),
        mouse: AtomicUsize::new(0),
        fallback: AtomicUsize::new(0),
        safety: AtomicUsize::new(0),
        released: AtomicUsize::new(0),
        ups: AtomicUsize::new(0),
        closed: AtomicUsize::new(0),
        stop: tokio_util::sync::CancellationToken::new(),
    });
    let app=Router::new()
        .route("/session/create",post(create_session))
        .route("/session/fake/close",post(close_session))
        .route("/json/version",get(|headers: axum::http::HeaderMap|async move{assert!(!headers.contains_key("x-api-key"));Json(json!({"webSocketDebuggerUrl":"ws://discovery-untrusted.example/devtools/browser/fake"}))}))
        .route("/devtools/browser/fake",get(socket)).route("/devtools/page/page",get(socket)).with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    Fixture { state, server }
}
async fn create_session(
    State(m): State<Arc<Mock>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers.get("x-api-key").unwrap(), "test-service-key");
    assert_eq!(request["profile_mode"], "temp");
    assert_eq!(request["reuse_existing"], false);
    assert!(request["browser"].get("proxy").is_none());
    let port = Url::parse(&m.base).unwrap().port().unwrap();
    Json(
        json!({"success":true,"reused":m.mode==8,"session":{"session_id":"fake","port":port,"profile_mode":if m.mode==9{"named"}else{"temp"},"cdp_endpoint":"http://untrusted.example:1234"}}),
    )
}
async fn close_session(State(m): State<Arc<Mock>>, headers: axum::http::HeaderMap) -> Json<Value> {
    assert_eq!(headers.get("x-api-key").unwrap(), "test-service-key");
    m.released.fetch_add(1, Ordering::SeqCst);
    Json(json!({"success":true}))
}
async fn socket(
    State(m): State<Arc<Mock>>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    assert_eq!(headers.get("host").unwrap(), "localhost");
    assert!(!headers.contains_key("x-api-key"));
    ws.on_upgrade(move|mut socket|async move{loop{let frame=tokio::select!{_ = m.stop.cancelled()=>break,frame=socket.recv()=>frame};let Some(Ok(ServerMessage::Text(text)))=frame else{break};let req:Value=serde_json::from_str(&text).unwrap();let method=req["method"].as_str().unwrap();let result=match method {
 "Target.createBrowserContext"=>{assert_eq!(req["params"]["disposeOnDetach"],true);json!({"browserContextId":"context"})},
 "Target.createTarget"=>json!({"targetId":"page"}),"Target.disposeBrowserContext"=>{m.disposed.fetch_add(1,Ordering::SeqCst);json!({})},
 "Network.setCookies"=>{m.initial.fetch_add(1,Ordering::SeqCst);json!({})},
 "Network.setBlockedURLs"=>{assert_eq!(req["params"]["urls"],json!(["*sendSmsCode*","*/commit*"]));m.safety.fetch_add(1,Ordering::SeqCst);json!({})},
 "Page.addScriptToEvaluateOnNewDocument"=>{assert_eq!(req["params"]["source"],WIDGET);m.safety.fetch_add(1,Ordering::SeqCst);json!({})},
 "Network.getCookies"=>json!({"cookies":[{"name":"verification-context","value":"private-new-context","domain":"uop.quark.cn","path":"/","secure":true}]}),
 "Input.dispatchMouseEvent"=>{m.mouse.fetch_add(1,Ordering::SeqCst);if req["params"]["type"]=="mouseReleased"{m.ups.fetch_add(1,Ordering::SeqCst);}json!({})},
 "Runtime.evaluate"=>{let expression=req["params"]["expression"].as_str().unwrap();
  if m.mode==3 && expression==STATUS {tokio::select!{_ = m.stop.cancelled()=>break,_=tokio::time::sleep(Duration::from_secs(30))=>{}}}
  let value=if expression==STATUS {
     let proof=if m.mode==0 || (m.mode==4 && m.mouse.load(Ordering::SeqCst)>0) || (m.mode==5 && m.fallback.load(Ordering::SeqCst)>0){json!("new-provider-sdk-proof")}else{Value::Null};
     let failure=if m.mode==6 || (m.mode==5 && m.fallback.load(Ordering::SeqCst)==0){json!({"kind":"rejected","code":"F001"})}else if m.mode==7{json!({"kind":"load","code":"private-token/invalid"})}else{Value::Null};
     json!({"proof":proof,"failure":failure})}
   else if expression.contains("__quarkProof=null"){if expression.contains("\"scene_id\":\"public-slide\""){m.fallback.fetch_add(1,Ordering::SeqCst);}json!(m.mode!=2)}
   else if expression==READY_WAIT{json!(true)}
   else if expression==BUTTON{json!({"x":100,"y":100,"w":100,"h":40})}
   else if m.mode==4 && expression.contains("kind:'slider'"){json!({"kind":"slider","image":null,"confidence":100,"targetLeft":260,"slider":{"x":100,"y":100,"w":40,"h":40},"track":{"x":100,"y":100,"w":300,"h":40}})}
   else if expression.contains("createImageBitmap")&&m.mode==10{json!({"kind":"puzzle","image":"same-image","confidence":10,"targetLeft":140,"slider":{"x":100,"y":100,"w":40,"h":40},"track":{"x":100,"y":100,"w":300,"h":40}})}
   else if expression==STATE{json!({"piece":140,"slider":200})}
   else if expression.contains("createImageBitmap")&&m.mode==1{json!({"kind":"puzzle","image":"different-image","confidence":1,"targetLeft":140,"slider":{"x":100,"y":100,"w":40,"h":40},"track":{"x":100,"y":100,"w":300,"h":40}})}
   else if expression.contains("typeof window.initAliyunCaptcha"){json!(true)}else{Value::Null};
  json!({"result":{"value":value}})},_=>json!({})};
 if socket.send(ServerMessage::Text(json!({"id":req["id"],"result":result}).to_string())).await.is_err(){break;}
}m.closed.fetch_add(1,Ordering::SeqCst);})
}
fn config() -> CaptchaConfig {
    CaptchaConfig {
        prefix: "public-prefix".into(),
        scene_id: "public-scene".into(),
        slide_scene_id: "public-slide".into(),
    }
}
fn solver(f: &Fixture) -> CaptchaSolver {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("x-api-key", "test-service-key".parse().unwrap());
    CaptchaSolver {
        endpoint: f.state.base.clone(),
        client: Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        slot: Arc::new(Semaphore::new(1)),
    }
}
#[test]
fn curve_is_only_an_initial_estimate_and_matches_the_reference_measurements() {
    for (slider, piece) in [
        (20.0, 2.95858),
        (100.0, 43.1953),
        (220.0, 188.757),
        (255.0, 250.473),
    ] {
        assert!((slider_for_piece(piece) - slider).abs() < 0.05);
    }
    assert_eq!(slider_for_piece(0.0), 0.0);
}
#[tokio::test]
async fn only_a_fresh_sdk_proof_succeeds_and_context_is_disposed() {
    let f = fixture(0).await;
    let solution = solver(&f)
        .solve(&config(), true, "flow=old-context")
        .await
        .unwrap();
    assert_eq!(solution.proof, "new-provider-sdk-proof");
    assert_eq!(solution.cookies[0].domain, "uop.quark.cn");
    assert_eq!(f.state.initial.load(Ordering::SeqCst), 1);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
    assert_eq!(f.state.mouse.load(Ordering::SeqCst), 0);
    assert_eq!(f.state.safety.load(Ordering::SeqCst), 2);
    assert_eq!(f.state.released.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn low_confidence_never_produces_a_drag_or_an_sms_request() {
    let f = fixture(1).await;
    assert!(solver(&f).solve(&config(), true, "").await.is_err());
    assert_eq!(f.state.mouse.load(Ordering::SeqCst), 0);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn missing_official_widget_is_an_error_not_a_success_from_old_cookies() {
    let f = fixture(2).await;
    assert!(solver(&f)
        .solve(&config(), true, "x5sec=old")
        .await
        .is_err());
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn browser_budget_rejects_parallel_solves_instead_of_queueing() {
    let f = fixture(0).await;
    let solver = solver(&f);
    let _permit = solver.slot.clone().acquire_owned().await.unwrap();
    assert!(matches!(
        solver.solve(&config(), true, "").await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn deadline_drops_the_owning_cdp_connection_for_dispose_on_detach() {
    let f = fixture(3).await;
    let solver = solver(&f);
    assert!(solver
        .solve_with_budget(&config(), true, "", Duration::from_millis(300))
        .await
        .is_err());
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.state.closed.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.state.released.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn cancelled_request_releases_its_remote_temporary_session() {
    let f = fixture(3).await;
    let solver = solver(&f);
    let request = tokio::spawn(async move { solver.solve(&config(), true, "").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.state.fallback.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    request.abort();
    let _ = request.await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.state.released.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn modern_aliyun_no_gap_slider_is_dragged_with_native_cdp_events() {
    let f = fixture(4).await;
    let solved = solver(&f).solve(&config(), true, "").await.unwrap();
    assert_eq!(solved.proof, "new-provider-sdk-proof");
    assert_eq!(f.state.mouse.load(Ordering::SeqCst), 30);
    assert_eq!(f.state.ups.load(Ordering::SeqCst), 1);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn unanswered_puzzle_drag_stops_early_instead_of_spinning_the_whole_budget() {
    let f = fixture(10).await;
    let started = Instant::now();
    assert!(solver(&f).solve(&config(), true, "").await.is_err());
    // Same image never refreshes: one drag, then give up ~8s later rather than at the 25s loop limit.
    assert_eq!(f.state.ups.load(Ordering::SeqCst), 1);
    assert!(started.elapsed() < Duration::from_secs(12));
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn failed_traceless_check_uses_only_the_official_backup_scene() {
    let f = fixture(5).await;
    let solved = solver(&f).solve(&config(), false, "").await.unwrap();
    assert_eq!(solved.scene_id, "public-slide");
    assert_eq!(f.state.fallback.load(Ordering::SeqCst), 1);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn refuses_reused_or_named_sessions_without_closing_another_sessions_browser() {
    for mode in [8, 9] {
        let f = fixture(mode).await;
        assert!(solver(&f).solve(&config(), false, "").await.is_err());
        assert_eq!(f.state.released.load(Ordering::SeqCst), 0);
        assert_eq!(f.state.safety.load(Ordering::SeqCst), 0);
    }
}
#[tokio::test]
async fn primary_challenge_starts_with_a_native_click() {
    let f = fixture(0).await;
    solver(&f).solve(&config(), false, "").await.unwrap();
    assert_eq!(f.state.mouse.load(Ordering::SeqCst), 3);
    assert_eq!(f.state.fallback.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn provider_refusal_is_reported_without_retrying_the_slider() {
    let f = fixture(6).await;
    let error = solver(&f).solve(&config(), true, "").await.err().unwrap();
    assert!(error.to_string().contains("SDK F001"));
    assert!(error.to_string().contains("短信尚未发送"));
    assert_eq!(f.state.mouse.load(Ordering::SeqCst), 0);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn loading_error_does_not_switch_scenes_or_expose_arbitrary_provider_text() {
    let f = fixture(7).await;
    let error = solver(&f).solve(&config(), false, "").await.err().unwrap();
    assert!(error.to_string().contains("组件加载失败"));
    assert!(!error.to_string().contains("private-token"));
    assert_eq!(f.state.fallback.load(Ordering::SeqCst), 0);
    assert_eq!(f.state.disposed.load(Ordering::SeqCst), 1);
}
#[tokio::test]
#[ignore = "manual real browser verification preflight, never sends SMS"]
async fn real_browser_preflight() {
    let solver = CaptchaSolver::configured()
        .unwrap()
        .expect("configure chrome-server before running this preflight");
    let config = CaptchaConfig {
        prefix: "gd0da3".into(),
        scene_id: "1ml1ondj".into(),
        slide_scene_id: "y9x7vx0s".into(),
    };
    let start = Instant::now();
    match solver.solve(&config, false, "").await {
        Ok(solution) => {
            let report = json!({
                "fresh_sdk_proof": !solution.proof.is_empty(),
                "used_backup_scene": solution.scene_id == config.slide_scene_id,
                "elapsed": start.elapsed().as_secs_f64(),
                "sms_sent": false,
            });
            println!("{report}");
        }
        Err(error) => panic!("real SDK proof was not obtained: {error}"),
    }
}
#[tokio::test]
#[ignore = "manual real browser slider preflight, never sends SMS"]
async fn real_browser_slider_preflight() {
    let solver = CaptchaSolver::configured()
        .unwrap()
        .expect("configure chrome-server before running this preflight");
    let config = CaptchaConfig {
        prefix: "gd0da3".into(),
        scene_id: "1ml1ondj".into(),
        slide_scene_id: "y9x7vx0s".into(),
    };
    let start = Instant::now();
    let result = solver.solve(&config, true, "").await;
    let elapsed = start.elapsed().as_secs_f64();
    let report = match &result {
        Ok(solution) => json!({
            "fresh_sdk_proof": !solution.proof.is_empty(),
            "scene": solution.scene_id,
            "elapsed": elapsed,
            "sms_sent": false,
        }),
        Err(error) => json!({
            "fresh_sdk_proof": false,
            "error": error.to_string(),
            "elapsed": elapsed,
            "sms_sent": false,
        }),
    };
    println!("{report}");
    result.expect("real slider SDK proof was not obtained");
}

/// Log capture that is safe under the parallel test runner.
///
/// Per-thread (`set_default`) subscribers race with tracing's process-wide callsite interest
/// cache: a log line first hit while no interested subscriber is registered stays disabled, and
/// a capture then sees nothing. Instead one global subscriber (installed once, interested in the
/// solver target) always exists; captures are serialized and each line is routed to the buffer
/// of the capture running on the emitting thread (`#[tokio::test]` runs on a single thread).
#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);
static ACTIVE: std::sync::Mutex<Option<(std::thread::ThreadId, LogBuffer)>> =
    std::sync::Mutex::new(None);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[derive(Clone, Copy)]
struct RouteToCapture;
impl std::io::Write for RouteToCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((thread, buffer)) = active.as_ref() {
            if *thread == std::thread::current().id() {
                buffer.0.lock().unwrap().extend_from_slice(buf);
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RouteToCapture {
    type Writer = RouteToCapture;
    fn make_writer(&'a self) -> Self::Writer {
        *self
    }
}
struct Capture {
    buffer: LogBuffer,
    // Released after `Drop::drop` has detached the buffer.
    _serial: std::sync::MutexGuard<'static, ()>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.buffer.0.lock().unwrap().clone()).unwrap()
    }
}
/// Asserts each fragment appears in the captured log, naming the first one that is missing.
#[track_caller]
fn assert_logged(text: &str, fragments: &[&str]) {
    for fragment in fragments {
        assert!(
            text.contains(fragment),
            "missing {fragment:?} in log:\n{text}"
        );
    }
}
/// Asserts a secret never reaches the log (the log itself is not echoed: it would be the leak).
#[track_caller]
fn assert_not_logged(text: &str, secret: &str, what: &str) {
    assert!(!text.contains(secret), "{what} must never be logged");
}
fn capture() -> Capture {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(RouteToCapture)
            .with_ansi(false)
            .with_env_filter("baidu_netdisk_rust::quark::account::solver=info")
            .finish();
        tracing::subscriber::set_global_default(subscriber)
            .expect("no other global subscriber in the test binary");
    });
    // A failed capture test must not wedge the others.
    let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let buffer = LogBuffer::default();
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((std::thread::current().id(), buffer.clone()));
    Capture {
        buffer,
        _serial: serial,
    }
}

#[tokio::test]
async fn failure_logs_name_the_step_and_sdk_code_without_secrets() {
    let logs = capture();
    let f = fixture(6).await;
    let result = solver(&f)
        .solve(&config(), true, "flow=private-cookie")
        .await;
    assert!(result.is_err());
    let text = logs.text();
    assert_logged(
        &text,
        &[
            "stage=\"backup_slider\"",
            "quark captcha sdk callback failed",
            "code=\"F001\"",
            "failed_stage=\"backup_slider\"",
            "drags=0",
        ],
    );
    assert_not_logged(&text, "private-cookie", "the login flow context");
}

#[tokio::test]
async fn unanswered_drag_logs_the_drag_and_the_waiting_step() {
    let logs = capture();
    let f = fixture(10).await;
    assert!(solver(&f).solve(&config(), true, "").await.is_err());
    let text = logs.text();
    assert_logged(
        &text,
        &[
            "quark captcha challenge visible",
            "kind=puzzle",
            "quark captcha drag released",
            "residual_px=0.0",
            "failed_stage=\"await_result\"",
            "drags=1",
        ],
    );
}

#[tokio::test]
async fn success_logs_which_scene_produced_the_proof() {
    let logs = capture();
    let f = fixture(5).await;
    solver(&f).solve(&config(), false, "").await.unwrap();
    let text = logs.text();
    assert_logged(
        &text,
        &[
            "stage=\"primary_traceless\"",
            "kind=\"rejected\"",
            "code=\"F001\"",
            "quark captcha passed",
            "scene=\"backup_slider\"",
        ],
    );
    assert_not_logged(&text, "new-provider-sdk-proof", "the SDK proof");
}
