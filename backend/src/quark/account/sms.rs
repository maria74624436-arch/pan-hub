//! Quark's normal mobile-login form. SMS sends only follow an explicit authenticated request.
use super::*;
use regex::Regex;
use std::collections::VecDeque;
const LIFETIME: u64 = 600;
const COOLDOWN: u64 = 60;
#[derive(Clone, Serialize)]
pub struct CaptchaConfig {
    pub prefix: String,
    pub scene_id: String,
    pub slide_scene_id: String,
}
#[derive(Clone, Serialize)]
pub struct SmsView {
    pub id: String,
    pub state: &'static str,
    pub masked_phone: String,
    pub expires_at: i64,
    pub resend_at: i64,
    /// Seconds left before another send is allowed, computed at response time. Clients count
    /// down from this locally instead of comparing resend_at with their own (possibly skewed) clock.
    pub resend_in: i64,
    pub captcha: CaptchaConfig,
    pub auto_available: bool,
    pub message: Option<String>,
    pub account: Option<AccountProfile>,
}
impl SmsView {
    fn current(&self) -> SmsView {
        let mut view = self.clone();
        view.resend_in = (view.resend_at - chrono::Utc::now().timestamp()).max(0);
        view
    }
}
pub(crate) struct SmsAttempt {
    id: String,
    owner: String,
    phone: String,
    transport: LoginTransport,
    created: Instant,
    view: SmsView,
    candidate: Option<VerifiedSession>,
    captcha_data: String,
    submissions: u8,
    solves: u8,
}
#[derive(Default)]
pub(crate) struct SmsRate {
    last_send: Option<Instant>,
    sends: VecDeque<Instant>,
}
fn valid_phone(phone: &str) -> Result<()> {
    if phone.len() != 11 || !phone.starts_with('1') || !phone.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Invalid("请输入以1开头的11位中国大陆手机号".into()));
    }
    Ok(())
}
fn code(value: &Value) -> Result<i64> {
    value
        .get("status")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or_else(|| Error::Protocol("missing SMS provider status".into()))
}
fn field(html: &str, name: &str) -> Result<String> {
    let expression = format!(
        r#"\b{}\s*:\s*['"]([A-Za-z0-9_-]{{1,80}})['"]"#,
        regex::escape(name)
    );
    Regex::new(&expression)
        .map_err(|_| Error::Protocol("invalid SMS form parser".into()))?
        .captures(html)
        .map(|c| c[1].to_string())
        .ok_or_else(|| {
            Error::Protocol("official mobile login verification configuration changed".into())
        })
}
impl LoginTransport {
    async fn sms_config(&self) -> Result<CaptchaConfig> {
        let mut response = self
            .client
            .get(format!("{}/cas/custom/login", self.urls.cas))
            .query(&[
                ("custom_login_type", "mobile"),
                ("client_id", "532"),
                ("display", "pc"),
            ])
            .header("referer", "https://pan.quark.cn/")
            .send()
            .await
            .map_err(|_| Error::Network)?;
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(block) = response.chunk().await.map_err(|_| Error::Network)? {
            if bytes.len() + block.len() > 128 * 1024 {
                return Err(Error::Protocol("SMS login form exceeds size limit".into()));
            }
            bytes.extend_from_slice(&block);
        }
        let html = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Protocol("invalid SMS login form".into()))?;
        let prefix = field(html, "prefix")?;
        let scene_id = field(html, "sceneId")?;
        let slide_scene_id = field(html, "slideSceneId")?;
        Ok(CaptchaConfig {
            prefix,
            scene_id,
            slide_scene_id,
        })
    }
    async fn sms_post(&self, path: &str, form: &[(&str, String)]) -> Result<Value> {
        let mut response=self.client.post(format!("{}{path}",self.urls.cas)).query(&[("custom_login_type","mobile")])
            .header("user-agent", &self.user_agent)
            .header("referer","https://uop.quark.cn/cas/custom/login?custom_login_type=mobile&client_id=532&display=pc")
            .form(form).send().await.map_err(|_|Error::Network)?;
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(block) = response.chunk().await.map_err(|_| Error::Network)? {
            if bytes.len() + block.len() > 128 * 1024 {
                return Err(Error::Protocol("SMS response exceeds size limit".into()));
            }
            bytes.extend_from_slice(&block);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Protocol("invalid SMS response".into()))
    }
}
/// Attempt IDs are random UUIDs; a prefix is enough to correlate log lines.
fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}
impl Manager {
    pub async fn prepare_sms_login(&self, owner: String, phone: String) -> Result<SmsView> {
        valid_phone(&phone)?;
        let _op = self.account_ops.lock().await;
        self.require_idle_account().await?;
        self.pin_legacy_account().await?;
        let mut sms = self.sms.lock().await;
        if sms.as_ref().is_some_and(|a| {
            a.owner != owner && a.created.elapsed() < Duration::from_secs(LIFETIME)
        }) {
            return Err(Error::Conflict(
                "其他窗口已有手机号登录会话，请稍后再试".into(),
            ));
        }
        if let Some(existing) = sms.as_ref().filter(|a| {
            a.owner == owner
                && a.phone == phone
                && a.created.elapsed() < Duration::from_secs(LIFETIME)
        }) {
            return Ok(existing.view.current());
        }
        let transport = LoginTransport::new(self.api.login_endpoints.clone(), None)?;
        let captcha = transport.sms_config().await?;
        let rate = self.sms_rate.lock().await;
        let remaining = rate
            .last_send
            .map(|at| {
                Duration::from_secs(COOLDOWN)
                    .saturating_sub(at.elapsed())
                    .as_secs()
            })
            .unwrap_or(0);
        let view = SmsView {
            id: uuid::Uuid::new_v4().to_string(),
            state: "prepared",
            masked_phone: format!("{}****{}", &phone[..3], &phone[7..]),
            expires_at: chrono::Utc::now().timestamp() + LIFETIME as i64,
            resend_at: chrono::Utc::now().timestamp() + remaining as i64,
            resend_in: remaining as i64,
            captcha,
            auto_available: self.captcha_solver.is_some(),
            message: None,
            account: None,
        };
        *sms = Some(SmsAttempt {
            id: view.id.clone(),
            owner,
            phone,
            transport,
            created: Instant::now(),
            view: view.clone(),
            candidate: None,
            captcha_data: String::new(),
            submissions: 0,
            solves: 0,
        });
        self.login.lock().await.take();
        tracing::info!(attempt = short(&view.id), phone = %view.masked_phone, cooldown_s = remaining, "quark sms prepared");
        Ok(view.current())
    }
    pub async fn solve_sms_challenge(&self, id: &str, owner: &str) -> Result<String> {
        let solver = self
            .captcha_solver
            .as_ref()
            .ok_or_else(|| Error::Conflict("服务端自动验证浏览器未就绪，请稍后重试".into()))?;
        let (config, slide, initial_cookies) = {
            let _op = self.account_ops.lock().await;
            self.require_idle_account().await?;
            let mut sms = self.sms.lock().await;
            let attempt = sms
                .as_mut()
                .filter(|a| a.id == id && a.owner == owner)
                .ok_or(Error::NotFound)?;
            if attempt.created.elapsed() >= Duration::from_secs(LIFETIME)
                || !matches!(attempt.view.state, "prepared" | "captcha_required" | "sent")
            {
                return Err(Error::Conflict(
                    "当前短信会话不能自动验证，请重新准备登录".into(),
                ));
            }
            if attempt.solves >= 3 {
                return Err(Error::Conflict(
                    "本次自动验证次数已用完，请重新准备登录".into(),
                ));
            }
            attempt.solves += 1;
            (
                attempt.view.captcha.clone(),
                attempt.view.state == "captcha_required",
                attempt
                    .transport
                    .jar
                    .cookies(
                        &Url::parse(&format!("{}/cas/custom/login", attempt.transport.urls.cas))
                            .map_err(|_| Error::Protocol("invalid CAS origin".into()))?,
                    )
                    .and_then(|v| v.to_str().ok().map(str::to_owned))
                    .unwrap_or_default(),
            )
        };
        let started = Instant::now();
        let solved = solver.solve(&config, slide, &initial_cookies).await;
        match &solved {
            Ok(value) => tracing::info!(
                attempt = short(id),
                elapsed_ms = started.elapsed().as_millis() as u64,
                backup_scene = value.scene_id == config.slide_scene_id,
                "quark sms verification passed"
            ),
            Err(error) => {
                tracing::warn!(attempt = short(id), elapsed_ms = started.elapsed().as_millis() as u64, %error, "quark sms verification failed")
            }
        }
        let solved = solved?;
        let mut sms = self.sms.lock().await;
        let attempt = sms
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(LIFETIME)
            || !matches!(attempt.view.state, "prepared" | "captcha_required" | "sent")
            || attempt.view.captcha.scene_id != config.scene_id
        {
            return Err(Error::Conflict("自动验证期间会话已变化，请重新验证".into()));
        }
        let origin = Url::parse(&attempt.transport.urls.cas)
            .map_err(|_| Error::Protocol("invalid CAS origin".into()))?;
        if solved.scene_id != config.scene_id && solved.scene_id != config.slide_scene_id {
            return Err(Error::Protocol(
                "browser returned an unsupported verification scene".into(),
            ));
        }
        attempt.view.captcha.scene_id = solved.scene_id;
        attempt.transport.user_agent = solved.user_agent;
        for cookie in solved.cookies {
            let domain = cookie.domain.trim_start_matches('.');
            if !(domain == "quark.cn" || domain == "uop.quark.cn")
                || !cookie.secure
                || !cookie.path.starts_with('/')
                || cookie.path.contains([';', '\r', '\n'])
            {
                continue;
            }
            if cookie.value.len() > 16384
                || cookie.value.contains([';', '\r', '\n'])
                || cookie_map(&format!("{}={}", cookie.name, cookie.value)).is_err()
            {
                continue;
            }
            attempt.transport.jar.add_cookie_str(
                &format!(
                    "{}={}; Domain={}; Path={}; Secure",
                    cookie.name, cookie.value, cookie.domain, cookie.path
                ),
                &origin,
            );
        }
        Ok(solved.proof)
    }
    pub async fn send_sms_login(
        &self,
        id: &str,
        owner: &str,
        captcha_data: String,
    ) -> Result<SmsView> {
        if captcha_data.is_empty()
            || captcha_data.len() > 32768
            || !captcha_data.is_ascii()
            || captcha_data.bytes().any(|b| b.is_ascii_control())
        {
            return Err(Error::Invalid("请先完成安全验证".into()));
        }
        let _op = self.account_ops.lock().await;
        self.require_idle_account().await?;
        let mut sms = self.sms.lock().await;
        let attempt = sms
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(LIFETIME) {
            return Err(Error::Conflict(
                "手机号登录会话已过期，请重新输入手机号".into(),
            ));
        }
        if attempt.candidate.is_some() || attempt.view.state == "succeeded" {
            return Err(Error::Conflict("已验证手机号登录，请应用登录结果".into()));
        }
        let mut rate = self.sms_rate.lock().await;
        rate.sends
            .retain(|at| at.elapsed() < Duration::from_secs(900));
        if rate
            .last_send
            .is_some_and(|at| at.elapsed() < Duration::from_secs(COOLDOWN))
        {
            tracing::info!(attempt = short(id), "quark sms send refused: cooldown");
            return Err(Error::Conflict("验证码请求冷却中，请60秒后再试".into()));
        }
        if rate.sends.len() >= 5 {
            tracing::info!(
                attempt = short(id),
                "quark sms send refused: 15-minute budget"
            );
            return Err(Error::Conflict("短信请求过于频繁，请15分钟后再试".into()));
        }
        // Reserve the budget before sending: a network failure may still have delivered the SMS.
        rate.last_send = Some(Instant::now());
        rate.sends.push_back(Instant::now());
        drop(rate);
        attempt.view.resend_at = chrono::Utc::now().timestamp() + COOLDOWN as i64;
        attempt.view.message = None;
        attempt.view.state = "prepared";
        attempt.captcha_data.clear();
        let form = vec![
            ("display", "pc".into()),
            ("client_id", "532".into()),
            ("login_name", attempt.phone.clone()),
            ("scene", "nvc_login".into()),
            ("captcha_data", captcha_data.clone()),
            ("scene_v2", attempt.view.captcha.scene_id.clone()),
            ("captcha_id", String::new()),
            ("captcha_val", String::new()),
            ("sig", String::new()),
            ("session_id", String::new()),
            ("token", String::new()),
            ("key", String::new()),
            ("cwk_data", String::new()),
            ("nvc_data", String::new()),
        ];
        let value = match attempt
            .transport
            .sms_post("/cas/custom/login/sendSmsCode", &form)
            .await
        {
            Ok(v) => v,
            Err(error) => {
                tracing::warn!(attempt = short(id), %error, "quark sms send result unknown");
                attempt.view.message = Some("短信发送结果未知，请等待冷却结束后再主动重试".into());
                return Err(error);
            }
        };
        let status = code(&value)?;
        tracing::info!(
            attempt = short(id),
            status,
            sent = status == 2000000,
            "quark sms send answered"
        );
        match status {
            2000000 => {
                attempt.view.state = "sent";
                attempt.captcha_data = captcha_data;
                attempt.submissions = 0;
            }
            20180001 => {
                attempt.view.state = "captcha_required";
                attempt.view.captcha.scene_id = attempt.view.captcha.slide_scene_id.clone();
                attempt.view.message =
                    Some("需要重新自动验证，请在冷却结束后重试获取验证码".into());
            }
            status => {
                attempt.view.state = "prepared";
                attempt.view.message =
                    Some(format!("验证码未发送，请稍后重试（服务状态码{status}）"));
            }
        }
        Ok(attempt.view.current())
    }
    pub async fn commit_sms_login(
        &self,
        id: &str,
        owner: &str,
        sms_code: String,
    ) -> Result<SmsView> {
        if sms_code.len() != 4 || !sms_code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::Invalid("请输入4位短信验证码".into()));
        }
        let _op = self.account_ops.lock().await;
        let mut sms = self.sms.lock().await;
        let attempt = sms
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(LIFETIME) {
            return Err(Error::Conflict(
                "手机号登录会话已过期，请重新获取验证码".into(),
            ));
        }
        if attempt.view.state != "sent" {
            return Err(Error::Conflict("请先主动获取短信验证码".into()));
        }
        if attempt.submissions >= 5 {
            return Err(Error::Conflict(
                "验证码尝试次数过多，请重新获取短信验证码".into(),
            ));
        }
        attempt.submissions += 1;
        let form = vec![
            ("display", "pc".into()),
            ("client_id", "532".into()),
            ("login_name", attempt.phone.clone()),
            ("sms_code", sms_code),
            ("redirect_uri", "http://id.uc.cn/".into()),
            ("change_uid", "0".into()),
            ("transmission_mode", "pm".into()),
            ("nc_scene", "nvc_login".into()),
            ("nc_appkey", "CF_APP_uc_usercenter".into()),
            ("nvc_appkey", "FFFF0N0000000000ABDE".into()),
            ("nvc_data", String::new()),
            ("captcha_data", attempt.captcha_data.clone()),
            ("scene_v2", attempt.view.captcha.scene_id.clone()),
            ("sig", String::new()),
            ("session_id", String::new()),
            ("token", String::new()),
            ("key", String::new()),
            ("origin", "https://pan.quark.cn".into()),
        ];
        let value = attempt
            .transport
            .sms_post("/cas/custom/login/commit", &form)
            .await?;
        let status = code(&value)?;
        tracing::info!(
            attempt = short(id),
            status,
            accepted = status == 20000,
            "quark sms code checked"
        );
        if status == 20180001 {
            attempt.view.state = "captcha_required";
            attempt.view.captcha.scene_id = attempt.view.captcha.slide_scene_id.clone();
            attempt.captcha_data.clear();
            attempt.view.message =
                Some("验证码提交需要重新自动验证，请在冷却结束后重新获取验证码".into());
            return Ok(attempt.view.current());
        }
        if status != 20000 {
            attempt.view.message = Some("验证码错误、失效或需要重新安全验证，请检查后重试".into());
            return Ok(attempt.view.current());
        }
        let ticket = value
            .get("data")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control))
            .ok_or_else(|| Error::Protocol("missing SMS service ticket".into()))?;
        let mut candidate = attempt.transport.verify(Some(ticket)).await?;
        candidate.profile.phone =
            super::details::Phone::normalized(&attempt.phone, super::details::PhoneSource::Sms);
        attempt.captcha_data.clear();
        attempt.view.state = "ready";
        attempt.view.message = None;
        attempt.view.account = Some(candidate.profile.clone());
        attempt.candidate = Some(candidate);
        Ok(attempt.view.current())
    }
    pub(in crate::quark) async fn sms_candidate(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<VerifiedSession> {
        let sms = self.sms.lock().await;
        let attempt = sms
            .as_ref()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(LIFETIME) {
            return Err(Error::Conflict("手机号登录会话已过期，请重新登录".into()));
        }
        attempt
            .candidate
            .clone()
            .ok_or_else(|| Error::Conflict("请先验证短信验证码".into()))
    }
    pub(in crate::quark) async fn finish_pool_sms(
        &self,
        id: &str,
        profile: AccountProfile,
    ) -> Result<SmsView> {
        let mut sms = self.sms.lock().await;
        let attempt = sms.as_mut().filter(|a| a.id == id).ok_or(Error::NotFound)?;
        attempt.candidate = None;
        attempt.view.state = "succeeded";
        attempt.view.account = Some(profile);
        self.login.lock().await.take();
        Ok(attempt.view.current())
    }
    #[cfg(test)]
    pub async fn apply_sms_login(&self, id: &str, owner: &str) -> Result<SmsView> {
        let _op = self.account_ops.lock().await;
        let mut sms = self.sms.lock().await;
        let attempt = sms
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(LIFETIME) {
            return Err(Error::Conflict("手机号登录会话已过期，请重新登录".into()));
        }
        let candidate = attempt
            .candidate
            .take()
            .ok_or_else(|| Error::Conflict("请先验证短信验证码".into()))?;
        let backup = VerifiedSession {
            cookie: candidate.cookie.clone(),
            profile: candidate.profile.clone(),
        };
        match self.apply_account(candidate).await {
            Ok(profile) => {
                self.login.lock().await.take();
                attempt.view.state = "succeeded";
                attempt.view.account = Some(profile);
                Ok(attempt.view.current())
            }
            Err(error) => {
                attempt.candidate = Some(backup);
                Err(error)
            }
        }
    }
    pub async fn cancel_sms_login(&self, id: &str, owner: &str) -> Result<()> {
        let _op = self.account_ops.lock().await;
        let mut sms = self.sms.lock().await;
        if sms.as_ref().is_some_and(|a| a.id == id && a.owner == owner) {
            sms.take();
            tracing::info!(attempt = short(id), "quark sms attempt cancelled");
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }
}

#[cfg(test)]
#[path = "sms_tests.rs"]
mod tests;
