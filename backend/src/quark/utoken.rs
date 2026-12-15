//! Official UToken creation and parsing with the Android SDK's 20030 HMAC signature.
use super::{api::QuarkApi, model::ShareRef, storage, Error, Result};
use hmac::{Hmac, Mac};
use regex::Regex;
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::{json, Value};
use sha1::Sha1;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime},
};
use tokio_util::sync::CancellationToken;

const SERVICE: &str = "https://utoken2.quark.cn/utoken/v2";
const APP: &str = "QUARKNETDISK";
const MAX_RESPONSE: usize = 64 * 1024;

#[derive(Serialize)]
pub struct ResolvedCommand {
    pub url: String,
    pub has_passcode: bool,
}
// The four fields are sorted by name before the timestamp is appended. Neither kps
// nor timestamp is a member of the original Android map at the time it is signed.
fn signature(key: &[u8], clipboard: &str, secret: &str, timestamp: &str) -> String {
    let fields = BTreeMap::from([
        ("app".into(), APP.into()),
        ("clipboard".into(), clipboard.into()),
        ("identifier".into(), "~".into()),
        ("shareSecret".into(), secret.into()),
    ]);
    sign_fields(key, &fields, timestamp)
}
fn sign_fields(key: &[u8], fields: &BTreeMap<String, String>, timestamp: &str) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key size");
    for value in fields.values() {
        mac.update(value.as_bytes());
    }
    mac.update(timestamp.as_bytes());
    format!("4e3e{}", hex::encode(mac.finalize().into_bytes()))
}
fn command_secret(input: &str) -> Result<&str> {
    if input.len() > 512 || input.chars().any(char::is_control) {
        return Err(Error::Invalid("请输入一个夸克口令，最多512字节".into()));
    }
    static EXPRESSION: OnceLock<Regex> = OnceLock::new();
    let expression =
        EXPRESSION.get_or_init(|| Regex::new(r"(?:/~|~)([A-Za-z0-9]{6,128})~(?::/)?").unwrap());
    let mut matches = expression.captures_iter(input);
    let first = matches.next();
    if matches.next().is_some() {
        return Err(Error::Invalid("一次只能解析一个口令".into()));
    }
    if let Some(found) = first {
        return Ok(found.get(1).unwrap().as_str());
    }
    if (6..=128).contains(&input.len()) && input.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(input);
    }
    Err(Error::Invalid(
        "无法识别夸克口令，请保留完整的/~…~:/格式".into(),
    ))
}
fn passcode(value: Option<&Value>) -> Result<String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s))
            if s.is_empty() || (s.len() == 4 && s.bytes().all(|c| c.is_ascii_alphanumeric())) =>
        {
            Ok(s.clone())
        }
        _ => Err(Error::Protocol("口令服务返回无效提取码".into())),
    }
}
fn target(value: &Value) -> Result<(String, String)> {
    let fail = || Error::Protocol("口令未指向支持的夸克文件分享".into());
    let url = value
        .get("data")
        .and_then(|v| v.get("androidUrl"))
        .and_then(Value::as_str)
        .and_then(|v| Url::parse(v).ok())
        .ok_or_else(fail)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(fail());
    }
    let (canonical, code) = if url.host_str() == Some("pan.quark.cn") {
        let values: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| k == "pwd")
            .map(|(_, v)| Value::String(v.into()))
            .collect();
        if values.len() > 1 {
            return Err(fail());
        }
        (
            format!("https://pan.quark.cn{}", url.path().trim_end_matches('/')),
            passcode(values.first())?,
        )
    } else if url.host_str() == Some("www.myquark.cn") && url.path() == "/" {
        let mut query = std::collections::BTreeMap::new();
        for (key, value) in url.query_pairs() {
            if query.insert(key.into_owned(), value.into_owned()).is_some() {
                return Err(fail());
            }
        }
        if query.get("qk_biz").map(String::as_str) != Some("cloud_disk") {
            return Err(fail());
        }
        let params: Value =
            serde_json::from_str(query.get("qk_params").ok_or_else(fail)?).map_err(|_| fail())?;
        let data = match query.get("qk_module").map(String::as_str) {
            Some("/clouddrive/main")
                if params.pointer("/params/action").and_then(Value::as_str) == Some("share") =>
            {
                params.pointer("/params/query").ok_or_else(fail)?
            }
            Some("/clouddrive/share/detail") => &params,
            _ => return Err(fail()),
        };
        let id = data
            .get("pwd_id")
            .and_then(Value::as_str)
            .ok_or_else(fail)?;
        let mut code = passcode(data.get("passcode"))?;
        let automatic = passcode(data.get("autoPasscode"))?;
        if code.is_empty() {
            code = automatic;
        } else if !automatic.is_empty() && automatic != code {
            return Err(fail());
        }
        (format!("https://pan.quark.cn/s/{id}"), code)
    } else {
        return Err(fail());
    };
    ShareRef {
        url: canonical.clone(),
        path: "_".into(),
    }
    .pwd_id()
    .map_err(|_| fail())?;
    Ok((canonical, code))
}

async fn resolve_at(
    client: &Client,
    endpoint: &str,
    key: &[u8],
    command: &str,
    cancel: &CancellationToken,
) -> Result<(String, String)> {
    let secret = command_secret(command)?;
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let body = json!({"app":APP,"clipboard":command,"identifier":"~","shareSecret":secret,
        "timestamp":timestamp,"kps":"","sign":signature(key,command,secret,&timestamp)});
    target(&post_at(client, endpoint, &body, cancel).await?)
}
async fn post_at(
    client: &Client,
    endpoint: &str,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<Value> {
    let operation = async {
        let mut response = client
            .post(endpoint)
            .json(body)
            .send()
            .await
            .map_err(|_| Error::Network)?;
        if response.status().as_u16() == 400 {
            return Err(Error::Protocol(
                "口令服务拒绝签名，请检查签名密钥和服务器时间".into(),
            ));
        }
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(Error::Protocol("口令服务响应过大".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Protocol("口令服务响应无效".into()))?;
        if value.get("code").and_then(Value::as_str) != Some("OK") {
            return Err(Error::Invalid(
                "官方口令服务拒绝了请求，请检查分享有效性后重试".into(),
            ));
        }
        Ok(value)
    };
    tokio::select! { biased; _ = cancel.cancelled() => Err(Error::Cancelled), result = operation => result }
}

fn normalize_command(value: &Value) -> Result<String> {
    let raw = value
        .pointer("/data/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| Error::Protocol("官方服务未返回分享口令".into()))?;
    static EXPRESSION: OnceLock<Regex> = OnceLock::new();
    let expression =
        EXPRESSION.get_or_init(|| Regex::new(r"^/?~([A-Za-z0-9]{6,128})~:/$").unwrap());
    let found = expression
        .captures(raw)
        .ok_or_else(|| Error::Protocol("官方服务返回的口令格式无效".into()))?;
    Ok(format!("/~{}~:/", &found[1]))
}
async fn create_at(
    client: &Client,
    base: &str,
    key: &[u8],
    url: &str,
    code: &str,
    title: &str,
    nickname: &str,
    avatar: &str,
    cancel: &CancellationToken,
) -> Result<String> {
    let reference = ShareRef {
        url: url.into(),
        path: "_".into(),
    };
    reference.pwd_id()?;
    passcode(Some(&Value::String(code.into())))?;
    let target_url = if code.is_empty() {
        url.into()
    } else {
        format!("{url}?pwd={code}")
    };
    let fields: BTreeMap<String, String> = [
        ("androidUrl", target_url.clone()),
        ("app", APP.into()),
        ("avatar", avatar.into()),
        ("businessCode", "quark_cloud_disk".into()),
        ("buttonThemeColor", String::new()),
        ("buttonTitle", "立即查看".into()),
        ("dialogContent", "来自剪切板".into()),
        ("dialogTitle", title.into()),
        ("expiredTimestamp", String::new()),
        ("iOSUrl", target_url),
        ("imageUrl", String::new()),
        ("nickname", nickname.into()),
        ("shareCode", "quark_cloud_disk".into()),
        ("shareContent", String::new()),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let signature = sign_fields(key, &fields, &timestamp);
    let mut body = json!(fields);
    body["timestamp"] = json!(timestamp);
    body["sign"] = json!(signature);
    let command =
        normalize_command(&post_at(client, &format!("{base}/create"), &body, cancel).await?)?;
    // Verify the actual official mapping, including its password, before offering it for copying.
    let resolved = resolve_at(client, &format!("{base}/parse"), key, &command, cancel).await?;
    if resolved != (url.to_string(), code.to_string()) {
        return Err(Error::Protocol(
            "官方生成的口令与分享链接或提取码不一致".into(),
        ));
    }
    Ok(command)
}

fn utoken_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| super::log_network_error("utoken_client_build", &e))?;
    Ok(CLIENT.get_or_init(|| client))
}

struct CachedKey {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    bytes: Vec<u8>,
}

fn load_cached_key(path: &PathBuf) -> Result<Vec<u8>> {
    static CACHE: OnceLock<Mutex<Option<CachedKey>>> = OnceLock::new();
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(Error::Storage);
    }
    let modified = meta.modified().ok();
    let len = meta.len();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().expect("utoken key cache poisoned");
        if let Some(cached) = guard.as_ref() {
            if &cached.path == path && cached.modified == modified && cached.len == len {
                return Ok(cached.bytes.clone());
            }
        }
    }
    let bytes = storage::read_private(path)?;
    if !(16..=128).contains(&bytes.len()) {
        return Err(Error::Invalid("口令签名密钥长度无效".into()));
    }
    *cache.lock().expect("utoken key cache poisoned") = Some(CachedKey {
        path: path.clone(),
        modified,
        len,
        bytes: bytes.clone(),
    });
    Ok(bytes)
}

impl QuarkApi {
    fn command_service(&self) -> Result<(&'static Client, Vec<u8>, String)> {
        let client = utoken_client()?;
        #[cfg(test)]
        if let Some((base, key)) = &self.utoken_test {
            return Ok((client, key.clone(), base.clone()));
        }
        let path = std::env::var_os("QUARK_UTOKEN_KEY_FILE")
            .map(PathBuf::from)
            .ok_or_else(|| Error::Invalid("管理员尚未配置口令签名密钥".into()))?;
        let key = load_cached_key(&path)?;
        Ok((client, key, SERVICE.into()))
    }
    pub(super) async fn create_share_command(
        &self,
        url: &str,
        code: &str,
        title: &str,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let (client, key, base) = self.command_service()?;
        let profile = self.account_snapshot().profile;
        create_at(
            &client,
            &base,
            &key,
            url,
            code,
            title,
            profile
                .as_ref()
                .map(|p| p.nickname.as_str())
                .unwrap_or("夸克用户"),
            profile
                .as_ref()
                .and_then(|p| p.avatar_url.as_deref())
                .unwrap_or(""),
            cancel,
        )
        .await
    }
    pub async fn resolve_command(
        &self,
        command: &str,
        cancel: &CancellationToken,
    ) -> Result<ResolvedCommand> {
        let command = command.trim();
        command_secret(command)?;
        let (client, key, base) = self.command_service()?;
        let (url, code) =
            resolve_at(&client, &format!("{base}/parse"), &key, command, cancel).await?;
        // Verify access before remembering the returned passcode. No file is saved or downloaded.
        let reference = ShareRef {
            url: url.clone(),
            path: "_".into(),
        };
        let id = reference.pwd_id()?;
        self.authorize_command_share(id, &code, cancel).await?;
        Ok(ResolvedCommand {
            url,
            has_passcode: !code.is_empty(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signature_matches_independent_utf8_vectors_and_android_field_order() {
        let key = b"synthetic-test-key";
        assert_eq!(
            signature(key, "/~76703cg4sp~:/", "76703cg4sp", "1700000000000"),
            "4e3ee82dfd3adcf9653b99bcba2500f695d503d1db0f"
        );
        assert_eq!(
            signature(key, "夸克：/~AbCd1234~:/", "AbCd1234", "1700000000000"),
            "4e3eeb3baa812bc95ff98e789c7084514c3ff5e1fbcd"
        );
    }
    #[test]
    fn command_parser_preserves_case_and_rejects_ambiguous_input() {
        assert_eq!(command_secret("/~76703cg4sp~:/").unwrap(), "76703cg4sp");
        assert_eq!(command_secret("76703cg4sp").unwrap(), "76703cg4sp");
        for invalid in ["JuJV", "/~abcdef~:/ /~ghijkl~:/", "\0/~abcdef~:/"] {
            assert!(command_secret(invalid).is_err());
        }
    }
    #[test]
    fn generated_command_is_wrapped_only_after_strict_official_format_validation() {
        for raw in ["~testcommand123~:/", "/~testcommand123~:/"] {
            assert_eq!(
                normalize_command(&json!({"data":{"value":raw}})).unwrap(),
                "/~testcommand123~:/"
            );
        }
        for raw in [
            "testcommand123",
            "https://evil.example/",
            "~abc~:/",
            "~testcommand123~:/\nextra",
            "~testcommand123~:/ ~secondcommand~:/",
        ] {
            assert!(normalize_command(&json!({"data":{"value":raw}})).is_err());
        }
        assert!(normalize_command(&json!({"data":{}})).is_err());
    }
    #[test]
    fn only_verified_quark_share_targets_are_accepted() {
        let params = json!({"params":{"action":"share","query":{"pwd_id":"39095dac95a4","passcode":"Ab12","autoPasscode":"Ab12"}}});
        let mut url = Url::parse("https://www.myquark.cn/").unwrap();
        url.query_pairs_mut()
            .append_pair("qk_biz", "cloud_disk")
            .append_pair("qk_module", "/clouddrive/main")
            .append_pair("qk_params", &params.to_string());
        assert_eq!(
            target(&json!({"data":{"androidUrl":url.to_string()}})).unwrap(),
            ("https://pan.quark.cn/s/39095dac95a4".into(), "Ab12".into())
        );
        for bad in [
            "https://evil.example/s/a",
            "http://pan.quark.cn/s/a",
            "https://user@pan.quark.cn/s/a",
            "https://pan.quark.cn/s/a?pwd=bad",
            "https://pan.quark.cn/s/a?pwd=Ab12&pwd=Ab12",
        ] {
            assert!(target(&json!({"data":{"androidUrl":bad}})).is_err());
        }
    }
    #[tokio::test]
    async fn official_request_roundtrip_and_cancellation_are_bounded() {
        use axum::{routing::post, Json, Router};
        let app = Router::new().route("/parse", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["app"],APP);
            assert_eq!(body["clipboard"],"/~76703cg4sp~:/");
            assert_eq!(body["identifier"],"~");
            assert_eq!(body["shareSecret"],"76703cg4sp");
            assert_eq!(body["kps"],"");
            let timestamp=body["timestamp"].as_str().unwrap();
            assert!((chrono::Utc::now().timestamp_millis()-timestamp.parse::<i64>().unwrap()).abs()<5000);
            assert_eq!(body["sign"],signature(b"synthetic-test-key", "/~76703cg4sp~:/", "76703cg4sp", timestamp));
            Json(json!({"code":"OK","data":{"androidUrl":"https://pan.quark.cn/s/test123?pwd=Ab12"}}))
        })).route("/slow", post(|| async { tokio::time::sleep(Duration::from_secs(5)).await; Json(json!({})) }))
          .route("/large", post(|| async { "x".repeat(MAX_RESPONSE+1) }))
          .route("/rejected",post(|| async { (axum::http::StatusCode::BAD_REQUEST,"sign check error") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = Client::builder()
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(
            resolve_at(
                &client,
                &format!("{base}/parse"),
                b"synthetic-test-key",
                "/~76703cg4sp~:/",
                &cancel
            )
            .await
            .unwrap(),
            ("https://pan.quark.cn/s/test123".into(), "Ab12".into())
        );
        for path in ["large", "rejected"] {
            assert!(matches!(
                resolve_at(
                    &client,
                    &format!("{base}/{path}"),
                    b"key",
                    "/~abcdef~:/",
                    &cancel
                )
                .await,
                Err(Error::Protocol(_))
            ));
        }
        let task_cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            task_cancel.cancel();
        });
        assert!(matches!(
            resolve_at(
                &client,
                &format!("{base}/slow"),
                b"key",
                "/~abcdef~:/",
                &cancel
            )
            .await,
            Err(Error::Cancelled)
        ));
        server.abort();
    }
}
