use super::{
    model::{safe_filename, valid_hash, Identity},
    storage, Error, Result,
};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue},
    Client, Method, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const API_BASE: &str = "https://drive-pc.quark.cn";
const SHARE_BASE: &str = "https://drive-h.quark.cn";
pub(super) const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
#[derive(Deserialize)]
pub(super) struct Session {
    #[serde(default = "default_base")]
    pub(super) api_base: String,
    #[serde(default)]
    share_passcodes: BTreeMap<String, String>,
    #[serde(default = "default_params")]
    params: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) cookie: String,
    #[serde(default)]
    pub(super) headers: BTreeMap<String, String>,
    #[serde(default)]
    download_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) account_profile: Option<super::account::AccountProfile>,
}
fn default_base() -> String {
    API_BASE.into()
}
fn default_params() -> BTreeMap<String, String> {
    [("pr".into(), "ucpro".into()), ("fr".into(), "pc".into())].into()
}
// Intentionally not Debug/Serialize: tickets contain credentials and signed URLs.
pub struct Ticket {
    pub identity: Identity,
    /// When the signed URL was issued; batched/prefetched tickets are refreshed by age.
    pub issued: std::time::Instant,
    pub url: Url,
    pub headers: HeaderMap,
    pub range_size: u64,
}
pub(super) struct SessionState {
    pub(super) config: Session,
    pub(super) raw: Value,
}
pub struct QuarkApi {
    pub(super) client: Client,
    pub(super) session: Mutex<SessionState>,
    pub(super) session_path: Option<PathBuf>,
    pub(super) account_meta: std::sync::RwLock<super::account::AccountMeta>,
    pub(super) login_endpoints: super::account::LoginEndpoints,
    pub(super) allow_loopback: bool,
    _session_lock: Option<std::fs::File>,
    pub(super) share_cache: std::sync::Mutex<super::share::ShareCache>,
    pub(super) ticket_cache: std::sync::Mutex<super::tickets::TicketCache>,
    #[cfg(test)]
    pub(super) utoken_test: Option<(String, Vec<u8>)>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct FileEntry {
    pub remote_id: String,
    pub file_name: String,
    pub size: u64,
    pub is_dir: bool,
}
pub fn quark_host(host: &str) -> bool {
    host == "quark.cn" || host.ends_with(".quark.cn")
}
pub fn validate_url(url: &Url, allow_loopback: bool) -> Result<()> {
    let loopback = allow_loopback
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if (!loopback && url.scheme() != "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Protocol("unsafe download URL".into()));
    }
    Ok(())
}
pub(super) fn header_value(value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value).map_err(|_| Error::Invalid("invalid session header".into()))
}
pub(super) fn cookies(value: &str) -> BTreeMap<String, String> {
    value
        .split(';')
        .filter_map(|s| s.trim().split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}
pub(super) fn cookie_header(values: &BTreeMap<String, String>) -> String {
    values
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}
impl QuarkApi {
    pub(super) fn stored_account_meta(
        path: &std::path::Path,
    ) -> Result<super::account::AccountMeta> {
        let config: Session = serde_json::from_slice(&storage::read_private(path)?)
            .map_err(|_| Error::Invalid("invalid private session".into()))?;
        if let Some(profile) = &config.account_profile {
            profile.validate()?;
        }
        Ok(super::account::AccountMeta {
            has_session: !config.cookie.is_empty()
                || config
                    .headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("cookie") && !v.is_empty()),
            expired: false,
            profile: config.account_profile,
        })
    }
    pub fn load(path: PathBuf) -> Result<Arc<Self>> {
        Self::load_inner(path, false, false)
    }
    pub fn load_or_initialize(path: PathBuf) -> Result<Arc<Self>> {
        Self::load_inner(path, true, false)
    }
    fn load_inner(path: PathBuf, initialize: bool, allow_loopback: bool) -> Result<Arc<Self>> {
        let lock_path = path.with_file_name(format!(
            "{}.lock",
            path.file_name().ok_or(Error::Storage)?.to_string_lossy()
        ));
        let lock = storage::exclusive_lock(&lock_path)?;
        if initialize && !storage::regular(&path)? {
            storage::create_json(&path, &json!({"cookie":"","params":default_params()}))?;
        }
        let raw = serde_json::from_slice(&storage::read_private(&path)?)
            .map_err(|_| Error::Invalid("invalid session JSON".into()))?;
        let mut api = Self::new(raw, Some(path), allow_loopback)?;
        Arc::get_mut(&mut api).ok_or(Error::Storage)?._session_lock = Some(lock);
        Ok(api)
    }
    pub(super) async fn fork_account(&self, path: PathBuf) -> Result<Arc<Self>> {
        if !storage::regular(&path)? {
            let state = self.session.lock().await;
            storage::create_json(
                &path,
                &json!({"api_base":state.config.api_base,"cookie":""}),
            )?;
        }
        Self::load_inner(path, false, self.allow_loopback)
    }
    pub(super) fn new(
        raw: Value,
        path: Option<PathBuf>,
        allow_loopback: bool,
    ) -> Result<Arc<Self>> {
        let config: Session = serde_json::from_value(raw.clone())
            .map_err(|_| Error::Invalid("invalid session configuration".into()))?;
        let url =
            Url::parse(&config.api_base).map_err(|_| Error::Invalid("invalid API base".into()))?;
        if config.api_base.trim_end_matches('/') != API_BASE && !allow_loopback {
            return Err(Error::Invalid("unsupported API base".into()));
        }
        validate_url(&url, allow_loopback)?;
        if config.headers.keys().any(|k| {
            !matches!(
                k.to_ascii_lowercase().as_str(),
                "user-agent" | "referer" | "cookie"
            )
        }) || config
            .download_headers
            .keys()
            .any(|k| !matches!(k.to_ascii_lowercase().as_str(), "user-agent" | "referer"))
        {
            return Err(Error::Invalid("unsupported session header".into()));
        }
        for value in config
            .headers
            .values()
            .chain(config.download_headers.values())
            .chain([&config.cookie])
        {
            header_value(value)?;
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| Error::Network)?;
        if let Some(profile) = &config.account_profile {
            profile.validate()?;
        }
        let cookie = if !config.cookie.is_empty() {
            config.cookie.as_str()
        } else {
            config
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        let account_meta = super::account::AccountMeta {
            has_session: !cookie.is_empty(),
            expired: false,
            profile: config.account_profile.clone(),
        };
        let login_endpoints = super::account::LoginEndpoints::new(if allow_loopback {
            Some(&config.api_base)
        } else {
            None
        });
        Ok(Arc::new(Self {
            client,
            account_meta: std::sync::RwLock::new(account_meta),
            login_endpoints,
            session: Mutex::new(SessionState { config, raw }),
            session_path: path,
            allow_loopback,
            _session_lock: None,
            share_cache: Default::default(),
            ticket_cache: Default::default(),
            #[cfg(test)]
            utoken_test: None,
        }))
    }
    #[cfg(test)]
    pub fn mock(base: &str) -> Arc<Self> {
        Self::new(
            json!({"api_base":base,"cookie":"__pus=test; secret=never-forward","params":{}}),
            None,
            true,
        )
        .unwrap()
    }
    pub(super) async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        self.request_to(method, path, query, body, false, false, cancel)
            .await
    }
    pub(super) async fn request_to(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        share_api: bool,
        desktop: bool,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        self.request_inner(method, path, query, body, share_api, desktop, false, cancel)
            .await
    }
    /// A read-only directory listing page. Unlike other requests it does not hold the session
    /// lock while waiting for the response, so a tree walk can list several directories at once;
    /// a rotated `__pus`/`__puus` is still merged into the session afterwards.
    pub(super) async fn request_listing(
        &self,
        path: &str,
        query: &[(&str, String)],
        share_api: bool,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        self.request_inner(
            Method::GET,
            path,
            query,
            None,
            share_api,
            false,
            true,
            cancel,
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    async fn request_inner(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        share_api: bool,
        desktop: bool,
        concurrent: bool,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let empty_response_allowed = method == Method::POST && path == "/1/clouddrive/share/delete";
        let operation = async {
            // Serialize request dispatch through response headers so Quark's rotating __pus/__puus
            // cookies are atomically persisted before the next API request is sent, then release
            // the lock before streaming and parsing the response body. Concurrent listings send
            // with the current cookies and merge any rotation after their response.
            let mut response = {
                let session = self.session.lock().await;
                let config = &session.config;
                let mut headers = HeaderMap::new();
                headers.insert("user-agent", HeaderValue::from_static("Mozilla/5.0"));
                headers.insert("referer", HeaderValue::from_static("https://pan.quark.cn/"));
                for (name, value) in &config.headers {
                    headers.insert(
                        HeaderName::from_bytes(name.as_bytes())
                            .map_err(|_| Error::Invalid("invalid session header".into()))?,
                        header_value(value)?,
                    );
                }
                if desktop {
                    headers.insert("user-agent", HeaderValue::from_static(DESKTOP_UA));
                }
                if !config.cookie.is_empty() {
                    headers.insert("cookie", header_value(&config.cookie)?);
                }
                let mut req = self
                    .client
                    .request(
                        method,
                        format!(
                            "{}{path}",
                            if share_api && !self.allow_loopback {
                                SHARE_BASE
                            } else {
                                config.api_base.trim_end_matches('/')
                            }
                        ),
                    )
                    .headers(headers)
                    .query(&config.params)
                    .query(query);
                if let Some(body) = body {
                    req = req.json(&body);
                }
                let (response, mut session) = if concurrent {
                    drop(session);
                    let response = req
                        .send()
                        .await
                        .map_err(|e| super::log_network_error("api_send", &e))?;
                    (response, self.session.lock().await)
                } else {
                    let response = req
                        .send()
                        .await
                        .map_err(|e| super::log_network_error("api_send", &e))?;
                    (response, session)
                };
                let config = &session.config;
                let host = response.url().host_str().unwrap_or("");
                let mut values = cookies(&config.cookie);
                if values.is_empty() {
                    if let Some((_, v)) = config
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                    {
                        values = cookies(v);
                    }
                }
                let mut changed = false;
                for cookie in response.cookies() {
                    let domain = cookie.domain().unwrap_or(host).trim_start_matches('.');
                    if (host == domain || host.ends_with(&format!(".{domain}")))
                        && matches!(cookie.name(), "__pus" | "__puus")
                        && !cookie.value().is_empty()
                        && values.get(cookie.name()).map(String::as_str) != Some(cookie.value())
                    {
                        values.insert(cookie.name().into(), cookie.value().into());
                        changed = true;
                    }
                }
                if changed {
                    let next = cookie_header(&values);
                    let mut raw = session.raw.clone();
                    raw["cookie"] = json!(next);
                    if let Some(path) = self.session_path.clone() {
                        let raw_for_disk = raw.clone();
                        tokio::task::spawn_blocking(move || {
                            storage::atomic_json(&path, &raw_for_disk)
                        })
                        .await
                        .map_err(|_| Error::Storage)??;
                    }
                    session.raw = raw;
                    session.config.cookie = next;
                }
                response
            };

            let status = response.status().as_u16();
            if response
                .headers()
                .get("x-u-content-encoding")
                .is_some_and(|h| h == "wg")
            {
                if !(200..300).contains(&status) {
                    return Err(Error::Http(status));
                }
                return Err(Error::Protocol("web-cookie session required".into()));
            }
            let mut bytes = Vec::new();
            while let Some(block) = response
                .chunk()
                .await
                .map_err(|e| super::log_network_error("api_body", &e))?
            {
                if bytes.len() + block.len() > 2 * 1024 * 1024 {
                    return Err(Error::Protocol("API response too large".into()));
                }
                bytes.extend_from_slice(&block);
            }
            if !(200..300).contains(&status) {
                // Keep the numeric provider reason, never its raw message or signed URL.
                let code = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|value| value.get("code").and_then(Value::as_i64))
                    .filter(|code| *code != 0);
                return Err(code.map(Error::Api).unwrap_or(Error::Http(status)));
            }
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Error::Protocol("API response is not JSON".into()))?;
            let code = value
                .get("code")
                .and_then(Value::as_i64)
                .ok_or_else(|| Error::Protocol("API response has no code".into()))?;
            if code != 0 {
                return Err(Error::Api(code));
            }
            value
                .get("data")
                .cloned()
                .or_else(|| empty_response_allowed.then_some(Value::Null))
                .ok_or_else(|| Error::Protocol("API response has no data".into()))
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(35), operation) => result.map_err(|_| Error::Network)?,
        }
    }
    pub(super) async fn share_passcode(
        &self,
        pwd_id: &str,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let session = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            session = self.session.lock() => session,
        };
        Ok(session
            .config
            .share_passcodes
            .get(pwd_id)
            .cloned()
            .unwrap_or_default())
    }
    pub(super) async fn authorize_command_share(
        &self,
        pwd_id: &str,
        passcode: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let authorization = self.request_to(Method::POST, "/1/clouddrive/share/sharepage/token", &[],
            Some(json!({"pwd_id":pwd_id,"passcode":passcode,"support_visit_limit_private_share":true})), true, false, cancel).await?;
        if !authorization
            .get("stoken")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Err(Error::Protocol("口令对应分享未返回访问令牌".into()));
        }
        let mut session = tokio::select! { biased; _ = cancel.cancelled() => return Err(Error::Cancelled), session = self.session.lock() => session };
        let mut codes = session.config.share_passcodes.clone();
        if passcode.is_empty() {
            codes.remove(pwd_id);
        } else {
            codes.insert(pwd_id.into(), passcode.into());
        }
        if codes == session.config.share_passcodes {
            return Ok(());
        }
        if codes.len() > 128 {
            return Err(Error::Invalid(
                "保存的分享提取码过多，请联系管理员清理".into(),
            ));
        }
        let mut raw = session.raw.clone();
        raw["share_passcodes"] = json!(codes);
        if let Some(path) = &self.session_path {
            storage::atomic_json(path, &raw)?;
        }
        session.raw = raw;
        session.config.share_passcodes = codes;
        Ok(())
    }
    pub async fn resolve(&self, fid: &str, cancel: &CancellationToken) -> Result<Ticket> {
        // Personal downloads need the same desktop client context as shared files.
        // The browser context can return 23018 even for a valid SUPER_VIP account.
        let value = self
            .request_to(
                Method::POST,
                "/1/clouddrive/file/download",
                &[],
                Some(json!({"fids":[fid]})),
                false,
                true,
                cancel,
            )
            .await?;
        self.ticket(&value, fid, cancel).await
    }
    pub(super) async fn ticket(
        &self,
        value: &Value,
        fid: &str,
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        let entry = value
            .as_array()
            .ok_or_else(|| Error::Protocol("download data is not a list".into()))?
            .iter()
            .find(|e| e.get("fid").and_then(Value::as_str) == Some(fid))
            .ok_or_else(|| {
                Error::Protocol("download response has no matching string fid".into())
            })?;
        let name = entry
            .get("file_name")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Protocol("missing filename".into()))?;
        safe_filename(name)?;
        let size = entry
            .get("size")
            .and_then(Value::as_u64)
            .filter(|s| *s <= 9_007_199_254_740_991)
            .ok_or_else(|| Error::Protocol("invalid file size".into()))?;
        if entry.get("dir").and_then(Value::as_bool) == Some(true)
            || entry
                .get("dir")
                .and_then(Value::as_u64)
                .is_some_and(|d| d != 0)
            || entry.get("file").and_then(Value::as_bool) == Some(false)
            || entry.get("risk_type").and_then(Value::as_u64) == Some(3)
        {
            return Err(Error::Protocol("not an available file".into()));
        }
        let api_md5 = match entry.get("md5") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) if valid_hash(s, 32) => Some(s.to_ascii_lowercase()),
            _ => return Err(Error::Protocol("invalid API identity MD5".into())),
        };
        let url = entry
            .get("download_url")
            .and_then(Value::as_str)
            .and_then(|s| Url::parse(s).ok())
            .ok_or_else(|| Error::Protocol("missing download URL".into()))?;
        validate_url(&url, self.allow_loopback)?;
        let range_size = match entry.get("range_size") {
            None | Some(Value::Null) => 1024 * 1024,
            Some(v) => v
                .as_u64()
                .map(|s| if s == 0 { 1024 * 1024 } else { s })
                .ok_or_else(|| Error::Protocol("invalid range_size".into()))?,
        };
        let session = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            lock = self.session.lock() => lock,
        };
        let config = &session.config;
        let mut headers = HeaderMap::new();
        headers.insert("referer", HeaderValue::from_static("https://pan.quark.cn/"));
        for (name, value) in &config.download_headers {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| Error::Invalid("invalid CDN header".into()))?,
                header_value(value)?,
            );
        }
        // The download transport always uses the client context; there is no browser mode.
        headers.insert("user-agent", HeaderValue::from_static(DESKTOP_UA));
        if quark_host(url.host_str().unwrap_or("")) {
            let source = if !config.cookie.is_empty() {
                &config.cookie
            } else {
                config
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("")
            };
            let allowed = cookies(source)
                .into_iter()
                .filter(|(k, _)| matches!(k.as_str(), "__pus" | "__puus"))
                .collect();
            let value = cookie_header(&allowed);
            if !value.is_empty() {
                headers.insert("cookie", header_value(&value)?);
            }
        }
        Ok(Ticket {
            issued: std::time::Instant::now(),
            identity: Identity {
                remote_id: fid.into(),
                file_name: name.into(),
                size,
                api_md5,
            },
            url,
            headers,
            range_size,
        })
    }
    pub(super) async fn personal_page(
        &self,
        parent: &str,
        page: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        let data = self
            .request_listing(
                "/1/clouddrive/file/sort",
                &[
                    ("pdir_fid", parent.into()),
                    ("_page", page.to_string()),
                    ("_size", "100".into()),
                    ("_fetch_total", "1".into()),
                    ("_sort", "file_type:asc,updated_at:desc".into()),
                ],
                false,
                cancel,
            )
            .await?;
        data.get("list")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| Error::Protocol("listing has no list".into()))
    }
    pub async fn list(
        &self,
        parent: &str,
        page: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<FileEntry>> {
        if parent.is_empty() || parent.len() > 256 || page == 0 {
            return Err(Error::Invalid("invalid listing query".into()));
        }
        let data = self.personal_page(parent, page, cancel).await?;
        data.iter()
            .map(|e| {
                Ok(FileEntry {
                    remote_id: e
                        .get("fid")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| Error::Protocol("listing fid is not a string".into()))?
                        .into(),
                    file_name: e
                        .get("file_name")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::Protocol("listing has no filename".into()))?
                        .into(),
                    size: e.get("size").and_then(Value::as_u64).unwrap_or(0),
                    is_dir: e
                        .get("dir")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| Error::Protocol("listing dir is not a boolean".into()))?,
                })
            })
            .collect()
    }
}
