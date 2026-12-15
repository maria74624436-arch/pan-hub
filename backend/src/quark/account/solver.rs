//! Bounded browser assistance for the current Quark SDK challenge. Never sends an SMS.
use super::sms::CaptchaConfig;
use super::*;
use futures::{SinkExt, StreamExt};
use tokio::{net::TcpStream, sync::Semaphore};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};

const GAP: &str = include_str!("solver/gap.js");
const WIDGET: &str = include_str!("solver/widget.js");
// Waits inside the page (up to 1s per call) so readiness is seen without a 200ms polling lag.
const READY_WAIT: &str = r#"new Promise(r=>{const end=Date.now()+1000,ok=()=>!!window.__quarkInstance&&Date.now()>=window.__quarkReadyAt;(function f(){if(ok())return r(true);if(Date.now()>=end)return r(false);setTimeout(f,40)})()})"#;
// One round trip for both SDK callbacks; returns as soon as either is set, or after 150ms.
const STATUS: &str = r#"new Promise(r=>{const end=Date.now()+150;(function f(){const p=window.__quarkProof,e=window.__quarkFailure;if(p||e||Date.now()>=end)return r({proof:p||null,failure:e||null});setTimeout(f,20)})()})"#;
const MAX_DRAGS: u8 = 3;

/// Which step a verification reached, for logs only. Never holds proofs, cookies or page data.
struct Progress {
    started: Instant,
    stage: std::sync::Mutex<&'static str>,
    drags: std::sync::atomic::AtomicU8,
    challenge_seen: std::sync::atomic::AtomicBool,
}
impl Progress {
    fn new(started: Instant) -> Self {
        Self {
            started,
            stage: std::sync::Mutex::new("open_session"),
            drags: Default::default(),
            challenge_seen: Default::default(),
        }
    }
    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    fn enter(&self, stage: &'static str) {
        *self.stage.lock().expect("captcha progress poisoned") = stage;
        tracing::info!(stage, elapsed_ms = self.elapsed_ms(), "quark captcha stage");
    }
    fn stage(&self) -> &'static str {
        *self.stage.lock().expect("captcha progress poisoned")
    }
}
fn failure_code(value: &Value) -> Option<&str> {
    value.get("code").and_then(Value::as_str).filter(|code| {
        !code.is_empty()
            && code.len() <= 64
            && code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}
const BUTTON: &str = r#"(()=>{const r=document.querySelector('#send_sms_btn')?.getBoundingClientRect();return r&&r.width&&r.height?{x:r.x,y:r.y,w:r.width,h:r.height}:null})()"#;
const STATE: &str = r#"(()=>{const p=document.querySelector('#aliyunCaptcha-puzzle'),s=document.querySelector('#aliyunCaptcha-sliding-slider');return {piece:p?parseFloat(p.style.left)||0:null,slider:s?parseFloat(s.style.left)||0:null};})()"#;
const SLIDER: &str = r#"(()=>{if(document.querySelector('#aliyunCaptcha-img'))return null;const knob=document.querySelector('#aliyunCaptcha-sliding-slider'),track=document.querySelector('#aliyunCaptcha-sliding-body');if(!knob||!track)return null;const a=knob.getBoundingClientRect(),b=track.getBoundingClientRect();if(!a.width||!b.width)return null;return {kind:'slider',image:null,confidence:100,targetLeft:b.x+b.width-a.x-a.width,slider:{x:a.x,y:a.y,w:a.width,h:a.height},track:{x:b.x,y:b.y,w:b.width,h:b.height}}})()"#;

#[derive(Clone, Deserialize)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
impl Rect {
    /// The popup animates in; only drag once the knob has stopped moving.
    fn settled_at(&self, other: &Rect) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.w - other.w).abs() < 0.5
            && (self.h - other.h).abs() < 0.5
    }
}
fn jitter(base: u64, spread: u64) -> Duration {
    Duration::from_millis(base + rand::random::<u64>() % spread.max(1))
}
#[derive(Deserialize)]
struct Challenge {
    kind: String,
    image: Option<String>,
    confidence: f64,
    #[serde(rename = "targetLeft")]
    target: f64,
    slider: Rect,
    track: Option<Rect>,
}
#[derive(Clone)]
pub(crate) struct CaptchaSolver {
    endpoint: String,
    client: Client,
    slot: Arc<Semaphore>,
}
struct BrowserSession {
    endpoint: String,
    service: String,
    id: Option<String>,
    client: Client,
}
impl BrowserSession {
    async fn close(&mut self) {
        if let Some(id) = self.id.as_ref() {
            let response = self
                .client
                .post(format!("{}/session/{id}/close", self.service))
                .send()
                .await;
            if response.is_ok_and(|response| response.status().is_success()) {
                self.id.take();
            }
        }
    }
}
impl Drop for BrowserSession {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let client = self.client.clone();
            let url = format!("{}/session/{id}/close", self.service);
            tokio::spawn(async move {
                let _ = client.post(url).send().await;
            });
        }
    }
}
#[derive(Deserialize)]
pub(crate) struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
}
pub(crate) struct Solution {
    pub proof: String,
    pub cookies: Vec<BrowserCookie>,
    pub user_agent: String,
    pub scene_id: String,
}
struct Browser {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    id: u64,
}
async fn connect_cdp(url: &str) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let mut request = url
        .into_client_request()
        .map_err(|_| Error::Protocol("invalid internal CDP URL".into()))?;
    request.headers_mut().insert(
        "host",
        "localhost"
            .parse()
            .map_err(|_| Error::Protocol("invalid internal CDP host".into()))?,
    );
    connect_async(request)
        .await
        .map(|(socket, _)| socket)
        .map_err(|_| Error::Network)
}
impl Browser {
    async fn command(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        self.socket
            .send(Message::Text(
                json!({"id":id,"method":method,"params":params}).to_string(),
            ))
            .await
            .map_err(|_| Error::Network)?;
        while let Some(frame) = self.socket.next().await {
            let frame = frame.map_err(|_| Error::Network)?;
            if let Message::Text(text) = frame {
                let response: Value = serde_json::from_str(&text)
                    .map_err(|_| Error::Protocol("invalid browser reply".into()))?;
                if response.get("id").and_then(Value::as_u64) == Some(id) {
                    if response.get("error").is_some() {
                        return Err(Error::Protocol("browser operation failed".into()));
                    }
                    return Ok(response.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        }
        Err(Error::Network)
    }
    async fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let value = self
            .command(
                "Runtime.evaluate",
                json!({"expression":expression,"returnByValue":true,"awaitPromise":true}),
            )
            .await?;
        if value.get("exceptionDetails").is_some() {
            return Err(Error::Protocol(
                "browser challenge evaluation failed".into(),
            ));
        }
        Ok(value
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }
    async fn mouse(&mut self, kind: &str, x: f64, y: f64, down: bool) -> Result<()> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1920.0).contains(&x)
            || !(0.0..=1400.0).contains(&y)
        {
            return Err(Error::Protocol("invalid challenge geometry".into()));
        }
        self.command("Input.dispatchMouseEvent",json!({"type":kind,"x":x,"y":y,"button":if down||kind=="mouseReleased"{"left"}else{"none"},"buttons":if down{1}else{0},"clickCount":if kind=="mousePressed"||kind=="mouseReleased"{1}else{0}})).await?;
        Ok(())
    }
}
impl CaptchaSolver {
    pub(crate) fn configured() -> Result<Option<Self>> {
        match std::env::var("QUARK_CHROME_SERVER") {
            Err(std::env::VarError::NotPresent) => Ok(None),
            Ok(value) => {
                let url = Url::parse(&value)
                    .map_err(|_| Error::Invalid("invalid chrome-server endpoint".into()))?;
                if url.scheme() != "http"
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || url.path() != "/"
                {
                    return Err(Error::Invalid(
                        "chrome-server must be a backend-configured internal HTTP origin".into(),
                    ));
                }
                let key_path = std::env::var("QUARK_CHROME_API_KEY_FILE").map_err(|_| {
                    Error::Invalid("set QUARK_CHROME_API_KEY_FILE for chrome-server".into())
                })?;
                let key = std::fs::read_to_string(key_path)
                    .map_err(|_| Error::Invalid("cannot read chrome-server API key file".into()))?;
                let mut key = reqwest::header::HeaderValue::from_str(key.trim())
                    .map_err(|_| Error::Invalid("invalid chrome-server API key".into()))?;
                if key.is_empty() {
                    return Err(Error::Invalid("empty chrome-server API key".into()));
                }
                key.set_sensitive(true);
                let mut headers = reqwest::header::HeaderMap::new();
                headers.insert("x-api-key", key);
                let client = Client::builder()
                    .default_headers(headers)
                    .timeout(Duration::from_secs(3))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|_| Error::Network)?;
                Ok(Some(Self {
                    endpoint: value.trim_end_matches('/').into(),
                    client,
                    slot: Arc::new(Semaphore::new(1)),
                }))
            }
            Err(_) => Err(Error::Invalid("invalid chrome-server configuration".into())),
        }
    }
    pub(crate) async fn solve(
        &self,
        config: &CaptchaConfig,
        slide: bool,
        initial_cookies: &str,
    ) -> Result<Solution> {
        self.solve_with_budget(config, slide, initial_cookies, Duration::from_secs(35))
            .await
    }
    async fn solve_with_budget(
        &self,
        config: &CaptchaConfig,
        slide: bool,
        initial_cookies: &str,
        budget: Duration,
    ) -> Result<Solution> {
        let _permit = self
            .slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Conflict("自动验证正在处理其他请求，请稍后重试".into()))?;
        let started = Instant::now();
        let progress = Progress::new(started);
        tracing::info!(requested_slide = slide, "quark captcha started");
        let result = match self.open_session().await {
            Ok(mut session) => {
                let result = tokio::time::timeout(
                    budget.saturating_sub(started.elapsed()),
                    self.solve_inner(config, slide, initial_cookies, &session.endpoint, &progress),
                )
                .await
                .unwrap_or_else(|_| Err(Error::Conflict("自动验证超时，请稍后重试".into())));
                session.close().await;
                result
            }
            Err(error) => Err(error),
        };
        let drags = progress.drags.load(std::sync::atomic::Ordering::Relaxed);
        let challenge_seen = progress
            .challenge_seen
            .load(std::sync::atomic::Ordering::Relaxed);
        match &result {
            Ok(solution) => tracing::info!(
                stage = progress.stage(),
                scene = if solution.scene_id == config.slide_scene_id {
                    "backup_slider"
                } else {
                    "primary_traceless"
                },
                drags,
                elapsed_ms = progress.elapsed_ms(),
                "quark captcha passed"
            ),
            Err(error) => tracing::warn!(
                failed_stage = progress.stage(),
                drags,
                challenge_seen,
                elapsed_ms = progress.elapsed_ms(),
                %error,
                "quark captcha failed"
            ),
        }
        result
    }
    async fn open_session(&self) -> Result<BrowserSession> {
        let response = self.client.post(format!("{}/session/create", self.endpoint))
            .json(&json!({"profile_mode":"temp","reuse_existing":false,"browser":{"lang":"zh-CN","accept_lang":"zh-CN,zh,en"}}))
            .send().await.map_err(|_|Error::Network)?;
        if !response.status().is_success() {
            return Err(Error::Conflict("chrome-server暂不可用，请稍后重试".into()));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|_| Error::Protocol("invalid chrome-server response".into()))?;
        // Reused/named sessions are not ours to operate on or close.
        if value.get("success") != Some(&json!(true))
            || value.get("reused") != Some(&json!(false))
            || value
                .pointer("/session/profile_mode")
                .and_then(Value::as_str)
                != Some("temp")
        {
            return Err(Error::Protocol(
                "chrome-server did not create a fresh temporary session".into(),
            ));
        }
        let id = value
            .pointer("/session/session_id")
            .and_then(Value::as_str)
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 80
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .ok_or_else(|| Error::Protocol("chrome-server session ID missing".into()))?;
        let mut session = BrowserSession {
            endpoint: String::new(),
            service: self.endpoint.clone(),
            id: Some(id.into()),
            client: self.client.clone(),
        };
        let port = value
            .pointer("/session/port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .ok_or_else(|| Error::Protocol("chrome-server CDP port missing".into()))?;
        // Use the configured host, never an arbitrary endpoint from the service response.
        let mut endpoint = Url::parse(&self.endpoint).map_err(|_| Error::Network)?;
        endpoint.set_port(Some(port)).map_err(|_| Error::Network)?;
        session.endpoint = endpoint.as_str().trim_end_matches('/').into();
        Ok(session)
    }
    async fn solve_inner(
        &self,
        config: &CaptchaConfig,
        slide: bool,
        initial_cookies: &str,
        endpoint: &str,
        progress: &Progress,
    ) -> Result<Solution> {
        progress.enter("connect_browser");
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Network)?;
        let version: Value = client
            .get(format!("{endpoint}/json/version"))
            .header("host", "localhost")
            .send()
            .await
            .map_err(|_| Error::Network)?
            .json()
            .await
            .map_err(|_| Error::Protocol("invalid internal browser metadata".into()))?;
        let user_agent = version
            .get("User-Agent")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 512
                    && s.is_ascii()
                    && !s.bytes().any(|b| b.is_ascii_control())
            })
            .unwrap_or("Mozilla/5.0")
            .to_owned();
        let ws = version
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .and_then(|v| Url::parse(v).ok())
            .ok_or_else(|| Error::Protocol("internal browser has no CDP endpoint".into()))?;
        // The browser cannot redirect the backend to an arbitrary host via its discovery response.
        let origin = Url::parse(endpoint).map_err(|_| Error::Network)?;
        if !ws.path().starts_with("/devtools/browser/") || ws.query().is_some() {
            return Err(Error::Protocol("invalid internal CDP path".into()));
        }
        let websocket = format!(
            "ws://{}:{}{}",
            origin.host_str().ok_or(Error::Network)?,
            origin.port_or_known_default().ok_or(Error::Network)?,
            ws.path()
        );
        let socket = connect_cdp(&websocket).await?;
        let mut browser = Browser { socket, id: 0 };
        // disposeOnDetach also cleans the isolated context when the 35s deadline drops this socket.
        let context = browser
            .command(
                "Target.createBrowserContext",
                json!({"disposeOnDetach":true}),
            )
            .await?;
        let context = context
            .get("browserContextId")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Protocol("browser context missing".into()))?
            .to_string();
        let result: Result<Solution> = async {
            let target=browser.command("Target.createTarget",json!({"url":"about:blank","browserContextId":context})).await?;
            let target=target.get("targetId").and_then(Value::as_str).ok_or_else(||Error::Protocol("browser target missing".into()))?;
            let page_ws=format!("ws://{}:{}/devtools/page/{target}",origin.host_str().ok_or(Error::Network)?,origin.port_or_known_default().ok_or(Error::Network)?);
            let socket=connect_cdp(&page_ws).await?;let mut page=Browser{socket,id:0};
            page.command("Page.enable", json!({})).await?;
            page.command("Network.enable", json!({})).await?;
            // This browser only obtains SDK proof. Business requests belong to the backend.
            page.command("Network.setBlockedURLs", json!({"urls":["*sendSmsCode*","*/commit*"]})).await?;
            page.command("Page.addScriptToEvaluateOnNewDocument", json!({"source":WIDGET})).await?;
            page.command("Emulation.setDeviceMetricsOverride",json!({"width":1000,"height":850,"deviceScaleFactor":1,"mobile":false})).await?;
            if !initial_cookies.is_empty() {
                let values=cookie_map(initial_cookies)?;
                let cookies:Vec<Value>=values.iter().map(|(name,value)|json!({"name":name,"value":value,"url":"https://uop.quark.cn/cas/custom/login","path":"/","secure":true})).collect();
                page.command("Network.setCookies",json!({"cookies":cookies})).await?;
            }
            progress.enter("load_page");
            let navigation=page.command("Page.navigate",json!({"url":"https://uop.quark.cn/cas/custom/login?custom_login_type=mobile&client_id=532&display=pc"})).await?;
            if navigation.get("errorText").is_some(){return Err(Error::Network);}
            progress.enter("wait_sdk");
            let ready_deadline=Instant::now()+Duration::from_secs(15);
            let mut ready=false;
            while !ready && Instant::now()<ready_deadline {ready=page.evaluate(READY_WAIT).await?==json!(true);}
            if !ready{return Err(Error::Conflict("官方验证组件未就绪，请稍后重试".into()));}
            let mut actual=config.clone();let mut slide_active=slide || config.scene_id == config.slide_scene_id;
            if slide_active {actual.scene_id=actual.slide_scene_id.clone();}
            progress.enter(if slide_active {"backup_slider"} else {"primary_traceless"});
            if page.evaluate(&initialize_widget(&actual,slide_active)?).await?!=json!(true){return Err(Error::Conflict("官方验证组件未就绪，请稍后重试".into()));}
            if !slide_active {
                let button: Rect=serde_json::from_value(page.evaluate(BUTTON).await?).map_err(|_|Error::Protocol("official verification button missing".into()))?;
                let x=button.x+button.w/2.0;let y=button.y+button.h/2.0;
                page.mouse("mouseMoved",x,y,false).await?;
                page.mouse("mousePressed",x,y,true).await?;
                page.mouse("mouseReleased",x,y,false).await?;
            }
            // Drags start once the challenge is rendered and its knob has settled, plus a short human
            // reaction delay, instead of a fixed 2.1s/3s wait. A drag that gets no result stops early.
            let mut last_image=None;let mut drags=0u8;let mut next_drag=Instant::now();
            let mut last_drag:Option<Instant>=None;let mut candidate:Option<(Rect,Instant)>=None;
            let loop_deadline=Instant::now()+Duration::from_secs(25);
            while Instant::now()<loop_deadline {
                let status=page.evaluate(STATUS).await?;
                if let Some(proof)=status.get("proof").and_then(Value::as_str).filter(|s|!s.is_empty()&&s.len()<=32768&&s.is_ascii()&&!s.bytes().any(|b|b.is_ascii_control())){let proof=proof.to_owned();let value=page.command("Network.getCookies",json!({"urls":["https://uop.quark.cn/cas/custom/login","https://uop.quark.cn/cas/custom/login/sendSmsCode"]})).await?;let cookies=serde_json::from_value(value.get("cookies").cloned().unwrap_or(json!([]))).map_err(|_|Error::Protocol("invalid browser verification cookies".into()))?;return Ok(Solution{proof,cookies,user_agent:user_agent.clone(),scene_id:actual.scene_id.clone()});}
                let failure=status.get("failure").cloned().unwrap_or(Value::Null);
                if !failure.is_null() {
                    let failure_kind=failure.get("kind").and_then(serde_json::Value::as_str).unwrap_or("unknown");
                    let code=failure_code(&failure).unwrap_or("");
                    tracing::info!(stage = progress.stage(), kind = failure_kind, code, drags, elapsed_ms = progress.elapsed_ms(), "quark captcha sdk callback failed");
                    if !slide_active && failure.get("kind").and_then(Value::as_str)==Some("rejected") {
                        actual.scene_id=actual.slide_scene_id.clone();slide_active=true;
                        progress.enter("backup_slider");
                        if page.evaluate(&initialize_widget(&actual,true)?).await?!=json!(true){return Err(Error::Conflict("备用滑块初始化失败，请稍后重试".into()));}
                        candidate=None;
                        continue;
                    }
                    return Err(verification_failure(&failure));
                }
                // After the last drag the SDK answers within a few seconds; earlier drags normally get a fresh image quickly.
                if let Some(at)=last_drag {
                    if at.elapsed()>=Duration::from_secs(if drags>=MAX_DRAGS {5} else {8}) {
                        tracing::info!(drags, elapsed_ms = progress.elapsed_ms(), "quark captcha no answer after drag");
                        break;
                    }
                }
                if slide_active && drags<MAX_DRAGS && Instant::now()>=next_drag {
                    let gap=page.evaluate(GAP).await.unwrap_or(Value::Null);
                    let value=if gap.is_null(){page.evaluate(SLIDER).await.unwrap_or(Value::Null)}else{gap};
                    match serde_json::from_value::<Challenge>(value) {
                        Ok(challenge) if challenge.kind=="slider" || challenge.image!=last_image => {
                            if !progress.challenge_seen.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                tracing::info!(kind = %challenge.kind, confidence = challenge.confidence, elapsed_ms = progress.elapsed_ms(), "quark captcha challenge visible");
                            }
                            if challenge.confidence<6.0 || !challenge.target.is_finite() || challenge.target<=0.0 {
                                tracing::info!(kind = %challenge.kind, confidence = challenge.confidence, "quark captcha challenge not recognized");
                                return Err(Error::Conflict("无法可靠识别当前拼图，请稍后重试".into()));
                            }
                            let now=Instant::now();
                            match &candidate {
                                Some((rect,ready_at)) if rect.settled_at(&challenge.slider) => {
                                    if now>=*ready_at {
                                        progress.enter("drag");
                                        let drag_started=Instant::now();
                                        last_image=challenge.image.clone();let residual=drag(&mut page,&challenge).await?;drags+=1;
                                        progress.drags.store(drags, std::sync::atomic::Ordering::Relaxed);
                                        tracing::info!(drag = drags, kind = %challenge.kind, confidence = challenge.confidence, residual_px = residual, duration_ms = drag_started.elapsed().as_millis() as u64, "quark captcha drag released");
                                        progress.enter("await_result");
                                        last_drag=Some(Instant::now());candidate=None;
                                        next_drag=Instant::now()+if challenge.kind=="slider"{Duration::from_secs(2)}else{Duration::from_millis(1200)};
                                    }
                                }
                                _ => candidate=Some((challenge.slider.clone(),now+jitter(450,350))),
                            }
                        }
                        _ => candidate=None,
                    }
                }
            }
            Err(Error::Conflict("自动验证未得到本次SDK成功证明，请稍后重试".into()))
        }.await;
        let _ = browser
            .command(
                "Target.disposeBrowserContext",
                json!({"browserContextId":context}),
            )
            .await;
        result
    }
}
fn initialize_widget(config: &CaptchaConfig, slide: bool) -> Result<String> {
    let configuration = serde_json::to_string(config)
        .map_err(|_| Error::Protocol("invalid challenge configuration".into()))?;
    Ok(format!(
        r#"(()=>{{const c={configuration},q=window.AliyunCaptchaV2,b=document.querySelector('#send_sms_btn');if(!q||q.prefix!==c.prefix||q.slideSceneId!==c.slide_scene_id||!window.__quarkInstance||!b)return false;window.__quarkExpectedScene=c.scene_id;window.__quarkProof=null;window.__quarkFailure=null;{start}return true}})()"#,
        start = if slide {
            "if(c.scene_id!==q.slideSceneId||typeof q.triggerFail!=='function')return false;q.triggerFail('verification_required');"
        } else {
            "if(q.sceneId!==c.scene_id||typeof window.__quarkInstance.startTracelessVerification!=='function')return false;b.onclick=e=>{e.preventDefault();window.__quarkInstance.startTracelessVerification()};"
        }
    ))
}
fn verification_failure(value: &Value) -> Error {
    let code = failure_code(value);
    let reason = if value.get("kind").and_then(Value::as_str) == Some("load") {
        "官方安全验证组件加载失败"
    } else {
        "夸克安全验证未通过"
    };
    Error::Conflict(match code {
        Some(code) => format!("{reason}（SDK {code}），短信尚未发送"),
        None => format!("{reason}，短信尚未发送"),
    })
}
fn slider_for_piece(target: f64) -> f64 {
    let a = 0.6 / 169.0;
    let b = 1.0 / 13.0;
    (-b + (b * b + 4.0 * a * target).sqrt()) / (2.0 * a)
}
/// Returns how far the puzzle piece ended from the detected gap (CSS px), when measurable.
async fn drag(page: &mut Browser, challenge: &Challenge) -> Result<Option<f64>> {
    let rect = &challenge.slider;
    let track = challenge
        .track
        .as_ref()
        .ok_or_else(|| Error::Protocol("challenge track missing".into()))?;
    if rect.w <= 0.0 || rect.h <= 0.0 || track.w <= rect.w || track.w > 1000.0 {
        return Err(Error::Protocol("unsupported challenge track".into()));
    }
    let x = rect.x + rect.w / 2.0;
    let y = rect.y + rect.h / 2.0;
    let distance = if challenge.kind == "puzzle" {
        slider_for_piece(challenge.target)
    } else {
        challenge.target
    };
    let distance = distance.clamp(0.0, track.w - rect.w);
    page.mouse("mouseMoved", x - 20.0, y + 10.0, false).await?;
    page.mouse("mouseMoved", x, y, false).await?;
    tokio::time::sleep(jitter(80, 80)).await;
    page.mouse("mousePressed", x, y, true).await?;
    // Steps are scheduled against a fixed timeline, so CDP round-trip latency does not add to the
    // gesture length (previously 32 x (24..38ms + RTT)).
    const STEPS: u32 = 26;
    let duration = jitter(700, 350);
    let start = tokio::time::Instant::now();
    let mut last = x;
    for n in 1..=STEPS {
        let t = n as f64 / STEPS as f64;
        last = x + distance * (1.0 - (1.0 - t).powf(3.2));
        page.mouse(
            "mouseMoved",
            last,
            y + (t * std::f64::consts::PI * 2.0).sin(),
            true,
        )
        .await?;
        tokio::time::sleep_until(start + duration.mul_f64(t) + jitter(0, 8)).await;
    }
    // Qwen's measured curve is only an initial guess; converge on the gap against live widget geometry
    // so the first drag succeeds more often (each failed drag costs a new image and another attempt).
    if challenge.kind == "puzzle" {
        for _ in 0..3 {
            let Ok(state) = page.evaluate(STATE).await else {
                break;
            };
            let (Some(piece), Some(slider)) = (
                state.get("piece").and_then(Value::as_f64),
                state.get("slider").and_then(Value::as_f64),
            ) else {
                break;
            };
            let error = challenge.target - piece;
            if error.abs() <= 0.6 {
                break;
            }
            let slope = 1.0 / 13.0 + 1.2 * slider / 169.0;
            let next = (last + error / slope.max(0.05)).clamp(x, x + track.w - rect.w);
            if (next - last).abs() < 0.2 {
                break;
            }
            last = next;
            page.mouse("mouseMoved", last, y, true).await?;
            tokio::time::sleep(jitter(30, 40)).await;
        }
    }
    let mut residual = None;
    if challenge.kind == "puzzle" {
        if let Ok(state) = page.evaluate(STATE).await {
            residual = state
                .get("piece")
                .and_then(Value::as_f64)
                .map(|piece| ((challenge.target - piece) * 10.0).round() / 10.0);
        }
    }
    tokio::time::sleep(jitter(60, 80)).await;
    page.mouse("mouseReleased", last, y, false).await?;
    Ok(residual)
}

#[cfg(test)]
#[path = "solver_tests.rs"]
mod tests;
