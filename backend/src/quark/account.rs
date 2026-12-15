//! Backend-owned Quark web login. No CAS token, service ticket or Cookie is projected to clients.
use super::{
    api::{QuarkApi, SessionState},
    manager::Manager,
    model::valid_hash,
    storage, Error, Result,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use qrcode::{render::svg, QrCode};
use reqwest::{
    cookie::{CookieStore, Jar},
    Client, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

const AUTH_COOKIES: [&str; 6] = ["__kp", "__kps", "__ktd", "__uid", "__pus", "__puus"];
const QR_LIFETIME: u64 = 180;
pub mod details;
pub mod logout;
use details::{avatar_url, Membership, Phone};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AccountProfile {
    pub fingerprint: String,
    pub nickname: String,
    pub verified_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<Membership>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<Phone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}
impl AccountProfile {
    pub(super) fn validate(&self) -> Result<()> {
        if self
            .avatar_url
            .as_ref()
            .is_some_and(|url| avatar_url(Some(url)).as_ref() != Some(url))
        {
            return Err(Error::Invalid("invalid account avatar URL".into()));
        }
        if let Some(phone) = &self.phone {
            phone.validate()?;
        }
        if let Some(member) = &self.membership {
            member.validate()?;
        }
        if self.verified_at < 0
            || !valid_hash(&self.fingerprint, 64)
            || self.nickname.chars().count() > 80
            || self.nickname.chars().any(char::is_control)
        {
            return Err(Error::Invalid("invalid private account profile".into()));
        }
        Ok(())
    }
}
#[derive(Clone)]
pub(super) struct AccountMeta {
    pub has_session: bool,
    pub expired: bool,
    pub profile: Option<AccountProfile>,
}
#[derive(Clone, Debug, Serialize)]
pub struct AccountView {
    pub state: &'static str,
    pub profile: Option<AccountProfile>,
    pub message: Option<String>,
}
#[derive(Clone)]
pub(super) struct LoginEndpoints {
    cas: String,
    pan: String,
    drive: String,
}
impl LoginEndpoints {
    pub(super) fn new(mock: Option<&str>) -> Self {
        match mock {
            Some(base) => Self {
                cas: base.into(),
                pan: base.into(),
                drive: base.into(),
            },
            None => Self {
                cas: "https://uop.quark.cn".into(),
                pan: "https://pan.quark.cn".into(),
                drive: "https://drive-pc.quark.cn".into(),
            },
        }
    }
}
struct LoginTransport {
    client: Client,
    jar: Arc<Jar>,
    urls: LoginEndpoints,
    user_agent: String,
}
// Deliberately not Debug or Serialize.
#[derive(Clone)]
pub(super) struct VerifiedSession {
    pub(super) cookie: String,
    pub(super) profile: AccountProfile,
}
pub(super) struct QrAttempt {
    id: String,
    owner: String,
    transport: LoginTransport,
    token: String,
    created: Instant,
    last_poll: Option<Instant>,
    view: LoginView,
    candidate: Option<VerifiedSession>,
}
#[derive(Clone, Serialize)]
pub struct LoginView {
    pub id: String,
    pub state: &'static str,
    pub image_data: Option<String>,
    pub expires_at: i64,
    pub message: Option<String>,
    pub account: Option<AccountProfile>,
}
fn cookie_map(value: &str) -> Result<BTreeMap<String, String>> {
    if value.len() > 16384 || !value.is_ascii() || value.bytes().any(|b| b.is_ascii_control()) {
        return Err(Error::Invalid("invalid Cookie header".into()));
    }
    let mut values = BTreeMap::new();
    for item in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, value) = item
            .split_once('=')
            .ok_or_else(|| Error::Invalid("invalid Cookie header".into()))?;
        if name.is_empty()
            || name
                .bytes()
                .any(|b| !b.is_ascii_alphanumeric() && !b"!#$%&'*+-.^_`|~".contains(&b))
            || values.insert(name.into(), value.into()).is_some()
        {
            return Err(Error::Invalid("invalid or duplicate Cookie name".into()));
        }
    }
    Ok(values)
}
fn header(values: &BTreeMap<String, String>) -> String {
    values
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}
fn auth_error(error: &Error) -> bool {
    matches!(
        error,
        Error::AccountRequired | Error::Http(401 | 403) | Error::Api(31001 | 401 | 41000 | 41001)
    )
}
impl LoginTransport {
    fn new(urls: LoginEndpoints, cookie: Option<&str>) -> Result<Self> {
        let jar = Arc::new(Jar::default());
        if let Some(cookie) = cookie {
            let cookie = cookie.trim();
            let values = cookie_map(cookie)?;
            let pan = Url::parse(&urls.pan)
                .map_err(|_| Error::Invalid("invalid login endpoint".into()))?;
            for (name, value) in values
                .into_iter()
                .filter(|(k, _)| AUTH_COOKIES.contains(&k.as_str()))
            {
                let scope = if pan.scheme() == "https" {
                    "; Domain=quark.cn; Secure"
                } else {
                    ""
                };
                jar.add_cookie_str(&format!("{name}={value}; Path=/{scope}"), &pan);
            }
        }
        let client = Client::builder()
            .cookie_provider(jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0")
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| Error::Network)?;
        Ok(Self {
            client,
            jar,
            urls,
            user_agent: "Mozilla/5.0".into(),
        })
    }
    async fn get(&self, base: &str, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let mut response = self
            .client
            .get(format!("{}{path}", base.trim_end_matches('/')))
            .query(query)
            .header("user-agent", &self.user_agent)
            .header("referer", "https://pan.quark.cn/")
            .send()
            .await
            .map_err(|_| Error::Network)?;
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(block) = response.chunk().await.map_err(|_| Error::Network)? {
            if body.len() + block.len() > 128 * 1024 {
                return Err(Error::Protocol(
                    "account response exceeds size limit".into(),
                ));
            }
            body.extend_from_slice(&block);
        }
        serde_json::from_slice(&body)
            .map_err(|_| Error::Protocol("invalid account JSON response".into()))
    }
    async fn cas(&self, path: &str, extra: &[(&str, String)]) -> Result<Value> {
        let mut query = vec![
            ("client_id", "532".into()),
            ("v", "1.2".into()),
            ("request_id", uuid::Uuid::new_v4().to_string()),
        ];
        query.extend_from_slice(extra);
        self.get(&self.urls.cas, path, &query).await
    }
    fn export_cookie(&self) -> Result<String> {
        let mut values = BTreeMap::new();
        for base in [&self.urls.pan, &self.urls.drive] {
            let url =
                Url::parse(base).map_err(|_| Error::Protocol("invalid account endpoint".into()))?;
            if let Some(cookie) = self.jar.cookies(&url) {
                for (k, v) in cookie_map(
                    cookie
                        .to_str()
                        .map_err(|_| Error::Protocol("invalid provider Cookie".into()))?,
                )? {
                    if AUTH_COOKIES.contains(&k.as_str()) {
                        values.insert(k, v);
                    }
                }
            }
        }
        if !["__pus", "__puus"]
            .iter()
            .all(|k| values.get(*k).is_some_and(|v| !v.is_empty()))
        {
            return Err(Error::AccountRequired);
        }
        Ok(header(&values))
    }
    async fn verify(&self, ticket: Option<&str>) -> Result<VerifiedSession> {
        self.verify_with_info(ticket)
            .await
            .map(|(verified, _)| verified)
    }
    async fn verify_with_info(&self, ticket: Option<&str>) -> Result<(VerifiedSession, Value)> {
        let query = ticket.map(|t| vec![("st", t.into())]).unwrap_or_default();
        let info = self.get(&self.urls.pan, "/account/info", &query).await?;
        if info.get("success").and_then(Value::as_bool) != Some(true)
            || info.get("code").and_then(Value::as_str) != Some("OK")
        {
            return Err(Error::AccountRequired);
        }
        let name = info
            .get("data")
            .and_then(|d| d.get("nickname"))
            .and_then(Value::as_str)
            .unwrap_or("夸克用户");
        let nickname = name
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect::<String>();
        let member = self
            .get(
                &self.urls.drive,
                "/1/clouddrive/member",
                &[("pr", "ucpro".into()), ("fr", "pc".into())],
            )
            .await?;
        let code = member
            .get("code")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Protocol("missing member response code".into()))?;
        if code != 0 {
            return Err(Error::Api(code));
        }
        let data = member
            .get("data")
            .ok_or_else(|| Error::Protocol("missing account member data".into()))?;
        let marker = data
            .get("uhx6")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty() && s.len() <= 256 && s.is_ascii() && !s.chars().any(char::is_control)
            })
            .ok_or_else(|| Error::Protocol("missing server account marker".into()))?;
        let created = data
            .get("created_at")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::Protocol("missing server account creation marker".into()))?;
        // Use only authenticated server fields, never client-supplied tracking Cookies or nickname.
        let fingerprint = hex::encode(Sha256::digest(
            serde_json::to_vec(&("quark-member-v1", marker, created))
                .map_err(|_| Error::Protocol("invalid account marker".into()))?,
        ));
        let cookie = self.export_cookie()?;
        Ok((
            VerifiedSession {
                cookie,
                profile: AccountProfile {
                    fingerprint,
                    nickname,
                    verified_at: chrono::Utc::now().timestamp(),
                    membership: Membership::from_member(data),
                    phone: info.get("data").and_then(Phone::from_info),
                    avatar_url: avatar_url(info.pointer("/data/avatarUri").and_then(Value::as_str)),
                },
            },
            info,
        ))
    }
}
impl QuarkApi {
    pub(super) fn account_snapshot(&self) -> AccountMeta {
        self.account_meta
            .read()
            .expect("account metadata poisoned")
            .clone()
    }
    fn save_session(
        &self,
        state: &mut SessionState,
        cookie: String,
        profile: Option<AccountProfile>,
    ) -> Result<()> {
        let mut raw = state.raw.clone();
        raw["cookie"] = json!(cookie);
        raw["account_profile"] = json!(profile);
        if let Some(headers) = raw.get_mut("headers").and_then(Value::as_object_mut) {
            headers.retain(|k, _| !k.eq_ignore_ascii_case("cookie"));
        }
        if let Some(path) = &self.session_path {
            storage::atomic_json(path, &raw)?;
        }
        let config = serde_json::from_value(raw.clone())
            .map_err(|_| Error::Invalid("invalid private session".into()))?;
        *state = SessionState { config, raw };
        *self
            .account_meta
            .write()
            .expect("account metadata poisoned") = AccountMeta {
            has_session: !cookie.is_empty(),
            expired: false,
            profile,
        };
        Ok(())
    }
    pub(super) async fn refresh_account_profile(&self) -> Result<Option<AccountProfile>> {
        let mut state = self.session.lock().await;
        let cookie = if !state.config.cookie.is_empty() {
            state.config.cookie.clone()
        } else {
            state
                .config
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        if cookie.is_empty() {
            return Ok(None);
        }
        let transport = LoginTransport::new(self.login_endpoints.clone(), Some(&cookie))?;
        let (mut verified, info) = match transport.verify_with_info(None).await {
            Ok(value) => value,
            Err(error) => {
                if auth_error(&error) {
                    if let Err(export_error) = super::credential_export::revoke(state.config.account_profile.as_ref()) {
                        tracing::warn!(%export_error, "expired credential export revocation deferred");
                    }
                    self.account_meta
                        .write()
                        .expect("account metadata poisoned")
                        .expired = true;
                }
                return Err(error);
            }
        };
        let previous_profile = state.config.account_profile.clone();
        let identity_matches = previous_profile.as_ref()
            .map_or(true, |p| p.fingerprint == verified.profile.fingerprint);
        details::retain_phone(&mut verified.profile, state.config.account_profile.as_ref());
        let mut values = cookie_map(&cookie)?;
        values.extend(cookie_map(&verified.cookie)?);
        self.save_session(&mut state, header(&values), Some(verified.profile.clone()))?;
        if identity_matches {
            super::credential_export::publish(&verified.profile, &info);
        } else if let Err(error) = super::credential_export::revoke(previous_profile.as_ref()) {
            tracing::warn!(%error, "mismatched credential export revocation deferred");
        }
        Ok(Some(verified.profile))
    }
    pub(super) async fn install_account(&self, value: VerifiedSession) -> Result<AccountProfile> {
        let mut state = self.session.lock().await;
        let mut profile = value.profile;
        details::retain_phone(&mut profile, state.config.account_profile.as_ref());
        self.save_session(&mut state, value.cookie, Some(profile.clone()))?;
        self.forget_download_caches();
        Ok(profile)
    }
    async fn clear_account(&self) -> Result<()> {
        let mut state = self.session.lock().await;
        let profile = state.config.account_profile.clone();
        let _export = super::credential_export::revoke(profile.as_ref())?;
        self.save_session(&mut state, String::new(), profile)?;
        self.forget_download_caches();
        Ok(())
    }
}
impl Manager {
    pub(super) fn ensure_account_ready(&self) -> Result<()> {
        let meta = self.api.account_snapshot();
        // No credential at all (e.g. a removed account's empty slot) simply needs a sign-in.
        if !meta.has_session {
            return Err(Error::AccountRequired);
        }
        if self
            .pinned_account
            .get()
            .is_some_and(|id| meta.profile.as_ref().map(|p| &p.fingerprint) != Some(id))
        {
            return Err(Error::Conflict(
                "登录身份与已保存账号不一致，请重新验证账号".into(),
            ));
        }
        if meta.expired {
            return Err(Error::AccountRequired);
        }
        if let Some((key, binding)) = self.store.account_binding()? {
            if key != self.credential_ref
                || meta.profile.as_ref().map(|p| p.fingerprint.as_str()) != Some(binding.as_str())
            {
                return Err(Error::Conflict(
                    "账号与下载目录绑定不一致，请先验证网盘账号".into(),
                ));
            }
        } else if let Some(profile) = meta.profile {
            self.store
                .bind_account(&self.credential_ref, &profile.fingerprint)?;
        }
        Ok(())
    }
    async fn has_account_tasks(&self) -> bool {
        !self.entries.lock().await.is_empty() || !self.store.groups().is_empty()
    }
    async fn require_idle_account(&self) -> Result<()> {
        if self
            .entries
            .lock()
            .await
            .values()
            .any(|e| e.worker.as_ref().is_some_and(|w| !w.is_finished()))
        {
            return Err(Error::Conflict(
                "请先暂停全部下载任务，再更新或退出网盘账号".into(),
            ));
        }
        Ok(())
    }
    async fn bind_profile(&self, profile: &AccountProfile) -> Result<()> {
        if self
            .pinned_account
            .get()
            .is_some_and(|id| id != &profile.fingerprint)
        {
            return Err(Error::Conflict(
                "登录身份与已保存账号不一致，请重新登录原账号".into(),
            ));
        }
        if let Some((key, id)) = self.store.account_binding()? {
            if key != self.credential_ref {
                return Err(Error::Conflict("账号绑定命名空间不一致".into()));
            }
            if id != profile.fingerprint && self.has_account_tasks().await {
                return Err(Error::Conflict(
                    "下载目录仍有其他账号的任务，不能切换账号接管断点".into(),
                ));
            }
            if id == profile.fingerprint {
                return Ok(());
            }
        }
        self.store
            .bind_account(&self.credential_ref, &profile.fingerprint)
    }
    fn view(&self, state: Option<&'static str>, message: Option<String>) -> AccountView {
        let meta = self.api.account_snapshot();
        AccountView {
            state: state.unwrap_or(if !meta.has_session {
                "logged_out"
            } else if meta.expired {
                "expired"
            } else if meta.profile.is_some() {
                "logged_in"
            } else {
                "unknown"
            }),
            profile: meta.profile,
            message,
        }
    }
    pub async fn account_status(&self, force: bool) -> Result<AccountView> {
        let _op = self.account_ops.lock().await;
        if let Some((at, view)) = &*self.account_cache.lock().await {
            if at.elapsed() < Duration::from_secs(if force { 5 } else { 60 }) {
                return Ok(view.clone());
            }
        }
        let meta = self.api.account_snapshot();
        let verified = if meta.has_session
            && (force
                || meta
                    .profile
                    .as_ref()
                    .map(|p| chrono::Utc::now().timestamp() - p.verified_at >= 60)
                    .unwrap_or(true))
        {
            self.api.refresh_account_profile().await
        } else {
            Ok(meta.profile)
        };
        let view = match verified {
            Ok(profile) => {
                let _gate = self.commands.lock().await;
                match profile {
                    Some(profile) => match self.bind_profile(&profile).await {
                        Ok(()) => self.view(None, None),
                        Err(error) => self.view(Some("mismatch"), Some(error.to_string())),
                    },
                    None => self.view(None, None),
                }
            }
            Err(error) if auth_error(&error) => {
                self.view(Some("expired"), Some("网盘会话已失效，请重新登录".into()))
            }
            Err(error) => self.view(Some("unknown"), Some(error.to_string())),
        };
        *self.account_cache.lock().await = Some((Instant::now(), view.clone()));
        Ok(view)
    }
    pub(super) async fn pin_legacy_account(&self) -> Result<()> {
        if self.store.account_binding()?.is_some() {
            return Ok(());
        }
        let meta = self.api.account_snapshot();
        let profile = if meta.profile.is_some() {
            meta.profile
        } else if meta.has_session {
            self.api.refresh_account_profile().await.ok().flatten()
        } else {
            None
        };
        let _gate = self.commands.lock().await;
        match profile {
            Some(profile) => self.bind_profile(&profile).await,
            None if self.has_account_tasks().await => Err(Error::Conflict(
                "旧任务缺少可验证账号绑定，拒绝用新账号接管；请保留原任务并检查原会话".into(),
            )),
            None => Ok(()),
        }
    }
    #[cfg(test)]
    async fn apply_account(&self, candidate: VerifiedSession) -> Result<AccountProfile> {
        let _gate = self.commands.lock().await;
        self.require_idle_account().await?;
        let _scan = self
            .scans
            .try_lock()
            .map_err(|_| Error::Conflict("目录扫描正在运行，请稍后更新账号".into()))?;
        let previous = self.store.account_binding()?;
        if previous
            .as_ref()
            .is_some_and(|(_, id)| id != &candidate.profile.fingerprint)
            && self.has_account_tasks().await
        {
            return Err(Error::Conflict(
                "仍有其他账号的任务，不能切换账号接管断点".into(),
            ));
        }
        // If a later binding write fails, admission compares profile/binding and fails closed.
        let profile = self.api.install_account(candidate).await?;
        self.bind_profile(&profile).await?;
        self.previews.lock().await.clear();
        *self.account_cache.lock().await = None;
        Ok(profile)
    }
    pub async fn logout_account(&self) -> Result<AccountView> {
        let _op = self.account_ops.lock().await;
        // A working legacy session is pinned before it is cleared. No task or final file is removed.
        let _ = self.pin_legacy_account().await;
        let _gate = self.commands.lock().await;
        self.require_idle_account().await?;
        if self.store.account_binding()?.is_none() {
            if let Some(profile) = self.api.account_snapshot().profile {
                self.bind_profile(&profile).await?;
            }
        }
        self.api.clear_account().await?;
        self.login.lock().await.take();
        self.sms.lock().await.take();
        self.previews.lock().await.clear();
        *self.account_cache.lock().await = None;
        Ok(self.view(None, None))
    }
    pub async fn begin_account_login(&self, owner: String) -> Result<LoginView> {
        let _op = self.account_ops.lock().await;
        self.require_idle_account().await?;
        self.pin_legacy_account().await?;
        let mut login = self.login.lock().await;
        if login.as_ref().is_some_and(|a| {
            a.owner != owner
                && a.created.elapsed() < Duration::from_secs(QR_LIFETIME)
                && matches!(a.view.state, "waiting" | "ready")
        }) {
            return Err(Error::Conflict(
                "已有其他窗口的扫码登录会话，请先在原窗口取消".into(),
            ));
        }
        let transport = LoginTransport::new(self.api.login_endpoints.clone(), None)?;
        let value = transport
            .cas("/cas/ajax/getTokenForQrcodeLogin", &[])
            .await?;
        let status = value
            .get("status")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Protocol("missing QR status".into()))?;
        if status != 2000000 {
            return Err(Error::Api(status));
        }
        let token = value
            .pointer("/data/members/token")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty() && s.len() <= 4096 && s.is_ascii() && !s.chars().any(char::is_control)
            })
            .ok_or_else(|| Error::Protocol("missing QR token".into()))?
            .to_string();
        let mut url = Url::parse("https://su.quark.cn/4_eMHBJ")
            .map_err(|_| Error::Protocol("invalid QR destination".into()))?;
        url.query_pairs_mut()
            .append_pair("token", &token)
            .append_pair("client_id", "532")
            .append_pair("ssb", "weblogin")
            .append_pair("uc_param_str", "")
            .append_pair(
                "uc_biz_str",
                "S:custom|OPT:SAREA@0|OPT:IMMERSIVE@1|OPT:BACK_BTN_STYLE@0",
            );
        let code = QrCode::new(url.as_str().as_bytes())
            .map_err(|_| Error::Protocol("invalid QR payload".into()))?;
        let image = code.render::<svg::Color>().min_dimensions(240, 240).build();
        let id = uuid::Uuid::new_v4().to_string();
        let expires_at = chrono::Utc::now().timestamp() + QR_LIFETIME as i64;
        let view = LoginView {
            id: id.clone(),
            state: "waiting",
            image_data: Some(format!(
                "data:image/svg+xml;base64,{}",
                STANDARD.encode(image)
            )),
            expires_at,
            message: None,
            account: None,
        };
        *login = Some(QrAttempt {
            id,
            owner,
            transport,
            token,
            created: Instant::now(),
            last_poll: None,
            view: view.clone(),
            candidate: None,
        });
        Ok(view)
    }
    pub async fn poll_account_login(&self, id: &str, owner: &str) -> Result<LoginView> {
        let _op = self.account_ops.lock().await;
        let mut login = self.login.lock().await;
        let attempt = login
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(QR_LIFETIME) {
            attempt.view.state = "expired";
            attempt.view.image_data = None;
            attempt.candidate = None;
            attempt.token.clear();
            return Ok(attempt.view.clone());
        }
        if attempt.view.state != "waiting"
            || attempt
                .last_poll
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return Ok(attempt.view.clone());
        }
        attempt.last_poll = Some(Instant::now());
        let value = attempt
            .transport
            .cas(
                "/cas/ajax/getServiceTicketByQrcodeToken",
                &[("token", attempt.token.clone())],
            )
            .await?;
        let status = value
            .get("status")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Protocol("missing QR poll status".into()))?;
        match status {
            50004001 => {}
            50004002 => {
                attempt.view.state = "expired";
                attempt.view.image_data = None;
                attempt.token.clear();
            }
            2000000 => {
                let ticket = value
                    .pointer("/data/members/service_ticket")
                    .and_then(Value::as_str)
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control)
                    })
                    .ok_or_else(|| Error::Protocol("missing QR service ticket".into()))?;
                let candidate = attempt.transport.verify(Some(ticket)).await?;
                attempt.view.state = "ready";
                attempt.view.image_data = None;
                attempt.view.account = Some(candidate.profile.clone());
                attempt.token.clear();
                attempt.candidate = Some(candidate);
            }
            code => return Err(Error::Api(code)),
        }
        Ok(attempt.view.clone())
    }
    pub(super) async fn qr_candidate(&self, id: &str, owner: &str) -> Result<VerifiedSession> {
        let login = self.login.lock().await;
        let attempt = login
            .as_ref()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(QR_LIFETIME) {
            return Err(Error::Conflict("扫码登录会话已过期，请重新扫码".into()));
        }
        attempt
            .candidate
            .clone()
            .ok_or_else(|| Error::Conflict("请先在手机上完成扫码确认".into()))
    }
    pub(super) async fn finish_pool_qr(
        &self,
        id: &str,
        profile: AccountProfile,
    ) -> Result<LoginView> {
        let mut login = self.login.lock().await;
        let attempt = login
            .as_mut()
            .filter(|a| a.id == id)
            .ok_or(Error::NotFound)?;
        attempt.candidate = None;
        attempt.view.state = "succeeded";
        attempt.view.account = Some(profile);
        self.sms.lock().await.take();
        Ok(attempt.view.clone())
    }
    #[cfg(test)]
    pub async fn apply_account_login(&self, id: &str, owner: &str) -> Result<LoginView> {
        let _op = self.account_ops.lock().await;
        let mut login = self.login.lock().await;
        let attempt = login
            .as_mut()
            .filter(|a| a.id == id && a.owner == owner)
            .ok_or(Error::NotFound)?;
        if attempt.created.elapsed() >= Duration::from_secs(QR_LIFETIME) {
            return Err(Error::Conflict("扫码登录会话已过期，请重新扫码".into()));
        }
        let candidate = attempt
            .candidate
            .take()
            .ok_or_else(|| Error::Conflict("请先在手机上完成扫码确认".into()))?;
        // Keep the verified candidate available if downloads still need to be paused.
        let backup = VerifiedSession {
            cookie: candidate.cookie.clone(),
            profile: candidate.profile.clone(),
        };
        match self.apply_account(candidate).await {
            Ok(profile) => {
                self.sms.lock().await.take();
                attempt.view.state = "succeeded";
                attempt.view.account = Some(profile);
                Ok(attempt.view.clone())
            }
            Err(error) => {
                attempt.candidate = Some(backup);
                Err(error)
            }
        }
    }
    pub async fn cancel_account_login(&self, id: &str, owner: &str) -> Result<()> {
        let _op = self.account_ops.lock().await;
        let mut login = self.login.lock().await;
        if login
            .as_ref()
            .is_some_and(|a| a.id == id && a.owner == owner)
        {
            login.take();
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;

pub(super) mod sms;

pub(super) mod solver;
