// 百度账号密码登录（纯 HTTP，无浏览器）
//
// 移植自 research/baidu-login/baidu_login_http.py + baidu_2fa_http.py，链路见
// research/baidu-login/HANDOFF.md：
//   getapi → getpublickey → RSA(password) → cap/init(s,k) → viewlog(tk,ds)
//   → 本地算 dv/sig → POST ?login → err_no=0 直接下发 Cookie，或 120021 走短信二次验证
//   → auth/widget get/send/check → Set-Cookie 下发 BDUSS/STOKEN/PTOKEN

use crate::auth::baidu_fp::{self, SCREEN};
use crate::common::ProxyConfig;
use anyhow::{anyhow, Context, Result};
use dashmap::DashMap;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rand::Rng;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::HeaderValue;
use reqwest::{Client, Url};
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub(super) const PASSPORT: &str = "https://passport.baidu.com";
/// netdisk-login 场景固定常量（跨会话不变）
const AK: &str = "1e3f2dd1c81f2075171a547893391274";
/// 完整 Chrome UA，与 dv 上报的 browserInfo("1,2,120") 保持一致
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
/// 待验证会话有效期（超时后需重新登录，loginproxy 绑定该次 login 不可复用）
pub(super) const PENDING_TTL: Duration = Duration::from_secs(10 * 60);

// ============================================================================
// Cookie Jar：在正常收发之外，额外记录所有 Set-Cookie（含重定向途中的）
// ============================================================================

/// 包一层 `reqwest::cookie::Jar`：转发给内层 Jar 的同时把 name=value 记进 `seen`。
///
/// `Jar` 本身不提供枚举接口，而登录成功后必须把 BDUSS/STOKEN/PTOKEN 取出来交给
/// Cookie 登录流程，所以这里自己留一份。
#[derive(Default)]
struct RecordingJar {
    jar: Jar,
    seen: Mutex<HashMap<String, String>>,
}

impl RecordingJar {
    fn snapshot(&self) -> HashMap<String, String> {
        self.seen.lock().map(|m| m.clone()).unwrap_or_default()
    }
}

impl CookieStore for RecordingJar {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        let headers: Vec<HeaderValue> = cookie_headers.cloned().collect();
        if let Ok(mut seen) = self.seen.lock() {
            for h in &headers {
                let Ok(s) = h.to_str() else { continue };
                let Some((name, value)) = s.split(';').next().unwrap_or("").split_once('=') else {
                    continue;
                };
                let (name, value) = (name.trim(), value.trim());
                if !name.is_empty() && !value.is_empty() && value != "deleted" {
                    seen.insert(name.to_string(), value.to_string());
                }
            }
        }
        self.jar.set_cookies(&mut headers.iter(), url);
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        self.jar.cookies(url)
    }
}

// ============================================================================
// 类型
// ============================================================================

/// `?login` 结果
pub enum LoginOutcome {
    /// 无需二次验证，Cookie 已下发
    Success { cookies: String },
    /// 陌生 IP 强制二次验证（err_no=120021）
    NeedVerify {
        authid: String,
        loginproxy: String,
    },
}

/// 二次验证可用方式
#[derive(Debug, Clone, Serialize)]
pub struct VerifyMethod {
    /// 验证字段，如 `mobile` / `bankcard` / `mobileCarrier`
    pub field: String,
    /// 脱敏手机号等展示文案（百度未返回时为空）
    pub mask: String,
}

/// 等待短信验证的登录会话
pub struct PendingVerify {
    pub auth: PasswordLoginAuth,
    pub authid: String,
    pub scene: String,
    pub loginproxy: String,
    created_at: Instant,
}

static PENDING: OnceLock<DashMap<String, Arc<PendingVerify>>> = OnceLock::new();

fn pending_store() -> &'static DashMap<String, Arc<PendingVerify>> {
    PENDING.get_or_init(DashMap::new)
}

/// 存入待验证会话，返回 session_id（顺带清理过期会话）
pub fn put_pending(
    auth: PasswordLoginAuth,
    authid: String,
    scene: String,
    loginproxy: String,
) -> String {
    let store = pending_store();
    store.retain(|_, v| v.created_at.elapsed() < PENDING_TTL);
    let session_id = uuid::Uuid::new_v4().to_string();
    store.insert(
        session_id.clone(),
        Arc::new(PendingVerify {
            auth,
            authid,
            scene,
            loginproxy,
            created_at: Instant::now(),
        }),
    );
    session_id
}

/// 取出待验证会话（不移除；verify 成功后由调用方 `drop_pending`）
pub fn get_pending(session_id: &str) -> Option<Arc<PendingVerify>> {
    let entry = pending_store().get(session_id)?.clone();
    if entry.created_at.elapsed() >= PENDING_TTL {
        pending_store().remove(session_id);
        return None;
    }
    Some(entry)
}

pub fn drop_pending(session_id: &str) {
    pending_store().remove(session_id);
}

// ============================================================================
// 随机参数
// ============================================================================

fn rand_str(charset: &[u8], len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| charset[rng.gen_range(0..charset.len())] as char)
        .collect()
}

fn gen_gid() -> String {
    let h = rand_str(b"0123456789ABCDEF", 31);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..7],
        &h[7..11],
        &h[11..15],
        &h[15..19],
        &h[19..31]
    )
}

pub(super) fn gen_callback() -> String {
    format!(
        "bd__cbs__{}",
        rand_str(b"abcdefghijklmnopqrstuvwxyz0123456789", 6)
    )
}

/// 解析 JSONP：取最外层括号中的 JSON
///
/// 百度部分响应（如 getapi 的 `loginrecord`）用单引号写 key，不是合法 JSON，
/// 严格解析失败后按单引号→双引号再试一次（与 Python 参考实现同款兜底）。
pub(super) fn parse_jsonp(text: &str) -> Option<Value> {
    let start = text.find('(')?;
    let end = text.rfind(')')?;
    if end <= start + 1 {
        return None;
    }
    let body = text[start + 1..end].trim();
    serde_json::from_str(body)
        .ok()
        .or_else(|| serde_json::from_str(&body.replace('\'', "\"")).ok())
}

/// 从 `?login` 响应里抓字段（响应是一段 HTML/JS，字段以 query 形式内嵌）
pub(super) fn extract(html: &str, key: &str) -> String {
    let pattern = format!(r#"{}=([^&"']*)"#, regex::escape(key));
    regex::Regex::new(&pattern)
        .ok()
        .and_then(|re| re.captures(html))
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

/// err_no → 用户可读提示
pub(super) fn describe_err_no(err_no: &str, code_string: &str) -> String {
    match err_no {
        "4" => "用户名或密码错误".to_string(),
        "1" => "用户名不存在".to_string(),
        "6" | "257" => "百度要求输入图形验证码，当前不支持，请改用扫码登录或 Cookie 登录".to_string(),
        "16" => "该账号异常或已被限制登录".to_string(),
        "50052" => "登录指纹被百度拒绝（可能触发风控），请稍后重试或改用扫码登录".to_string(),
        "500010" => "登录过于频繁，请稍后再试".to_string(),
        "400031" => "需要在百度网盘 APP 中确认本次登录，请改用扫码登录".to_string(),
        _ if !code_string.is_empty() => {
            format!("需要图形验证码（err_no={}），请改用扫码登录", err_no)
        }
        _ => format!("登录失败（err_no={}）", err_no),
    }
}

/// 部分接口把 data 放成 JSON 字符串，这里统一成对象
fn as_object(data: &Value) -> Value {
    match data {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

// ============================================================================
// 登录客户端
// ============================================================================

pub struct PasswordLoginAuth {
    pub(super) client: Client,
    jar: Arc<RecordingJar>,
    pub(super) gid: String,
    pub(super) fuid: String,
}

impl PasswordLoginAuth {
    pub fn new_with_proxy(proxy_config: Option<&ProxyConfig>) -> Result<Self> {
        // Referer/Origin 必须是全局默认头：passport 对缺 Referer 的 getapi 直接 302 到
        // error.html（实测），Python 参考实现同样把两者设在 session 上
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://pan.baidu.com/"),
        );
        headers.insert(
            reqwest::header::ORIGIN,
            HeaderValue::from_static("https://pan.baidu.com"),
        );

        let jar = Arc::new(RecordingJar::default());
        let mut builder = Client::builder()
            .cookie_provider(jar.clone())
            .default_headers(headers)
            .user_agent(UA)
            .timeout(Duration::from_secs(20));

        if let Some(proxy) = proxy_config {
            builder = proxy.apply_to_builder(builder)?;
        }

        Ok(Self {
            client: builder.build().context("创建 HTTP 客户端失败")?,
            jar,
            gid: gen_gid(),
            fuid: rand_str(b"0123456789abcdef", 32),
        })
    }

    /// 先访问网盘首页，拿到 BAIDUID 等基础 Cookie
    pub(super) async fn bootstrap(&self) -> Result<()> {
        self.client
            .get("https://pan.baidu.com/")
            .send()
            .await
            .context("访问 pan.baidu.com 失败")?;
        Ok(())
    }

    /// GET /v2/api/?getapi → token
    pub(super) async fn getapi(&self) -> Result<String> {
        let url = format!(
            "{}/v2/api/?getapi&tpl=netdisk&subpro=netdisk_web&apiver=v3&tt={}&class=login\
             &gid={}&loginversion=v5&logintype=dialogLogin&traceid=&callback={}",
            PASSPORT,
            baidu_fp::now_ms(),
            self.gid,
            gen_callback()
        );
        let text = self.client.get(&url).send().await?.text().await?;
        parse_jsonp(&text)
            .and_then(|v| v["data"]["token"].as_str().map(|s| s.to_string()))
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "获取 token 失败（百度接口返回异常）: {}",
                    text.chars().take(200).collect::<String>()
                )
            })
    }

    /// GET /v2/getpublickey → (pubkey PEM, rsakey)
    async fn getpublickey(&self, token: &str) -> Result<(String, String)> {
        let text = self
            .client
            .get(format!("{}/v2/getpublickey", PASSPORT))
            .query(&[
                ("token", token),
                ("tpl", "netdisk"),
                ("subpro", "netdisk_web"),
                ("apiver", "v3"),
                ("tt", &baidu_fp::now_ms().to_string()),
                ("gid", &self.gid),
                ("loginversion", "v5"),
                ("traceid", ""),
                ("time", &baidu_fp::now_sec().to_string()),
                ("alg", baidu_fp::ALG_VERSION),
                ("callback", &gen_callback()),
            ])
            .send()
            .await?
            .text()
            .await?;

        let v = parse_jsonp(&text).ok_or_else(|| anyhow!("获取 RSA 公钥失败"))?;
        let pubkey = v["pubkey"].as_str().unwrap_or_default().to_string();
        let rsakey = v["key"].as_str().unwrap_or_default().to_string();
        if pubkey.is_empty() || rsakey.is_empty() {
            return Err(anyhow!("获取 RSA 公钥失败（响应缺少 pubkey/key）"));
        }
        Ok((pubkey, rsakey))
    }

    /// POST /cap/init → (s, k)：服务端下发的指纹字段
    pub(super) async fn cap_init(&self) -> Result<(String, String)> {
        let body = [
            ("_", baidu_fp::now_ms().to_string()),
            ("refer", "https://pan.baidu.com/".to_string()),
            ("ak", AK.to_string()),
            ("ver", "2".to_string()),
            ("scene", "login".to_string()),
            ("ds", String::new()),
            ("tk", String::new()),
            ("as", String::new()),
            ("reinit", "0".to_string()),
        ];
        let v: Value = self
            .client
            .post(format!("{}/cap/init", PASSPORT))
            .header("X-Requested-With", "XMLHttpRequest")
            .form(&body)
            .send()
            .await?
            .json()
            .await
            .context("cap/init 响应解析失败")?;

        Ok((
            v["data"]["ds"].as_str().unwrap_or_default().to_string(),
            v["data"]["tk"].as_str().unwrap_or_default().to_string(),
        ))
    }

    /// GET /viewlog → (tk, ds)：服务端下发的指纹字段（空 fs 也接受）
    pub(super) async fn viewlog(&self) -> Result<(String, String)> {
        let text = self
            .client
            .get(format!("{}/viewlog", PASSPORT))
            .query(&[
                ("callback", gen_callback()),
                ("ak", AK.to_string()),
                ("_", baidu_fp::now_ms().to_string()),
            ])
            .send()
            .await?
            .text()
            .await?;

        let v = parse_jsonp(&text).unwrap_or(Value::Null);
        Ok((
            v["data"]["tk"].as_str().unwrap_or_default().to_string(),
            v["data"]["ds"].as_str().unwrap_or_default().to_string(),
        ))
    }

    /// RSA-1024/PKCS#1v1.5 加密密码（crypttype=12）
    fn encrypt_password(password: &str, pubkey_pem: &str) -> Result<String> {
        let key =
            RsaPublicKey::from_public_key_pem(pubkey_pem.trim()).context("解析百度 RSA 公钥失败")?;
        let cipher = key
            .encrypt(
                &mut rand::thread_rng(),
                Pkcs1v15Encrypt,
                password.as_bytes(),
            )
            .context("RSA 加密密码失败")?;
        Ok(B64.encode(cipher))
    }

    /// 执行账密登录
    pub async fn login(&self, username: &str, password: &str) -> Result<LoginOutcome> {
        self.bootstrap().await?;
        let token = self.getapi().await?;
        let (pubkey, rsakey) = self.getpublickey(&token).await?;
        let enc_pwd = Self::encrypt_password(password, &pubkey)?;
        let (s_val, k_val) = self.cap_init().await?;
        let (tk_val, ds_val) = self.viewlog().await?;
        let dv = baidu_fp::gen_dv();

        info!(
            "账密登录：拉取指纹完成 s={} k={} tk={} ds={} dv={}",
            s_val.len(),
            k_val.len(),
            tk_val.len(),
            ds_val.len(),
            dv.len()
        );

        // 签名只覆盖核心业务参数（与真实前端一致）
        let sig = baidu_fp::sign_request(
            &[
                ("username", username.to_string()),
                ("token", token.clone()),
                ("tpl", "netdisk".to_string()),
                ("subpro", "netdisk_web".to_string()),
                ("apiver", "v3".to_string()),
                ("gid", self.gid.clone()),
                ("loginversion", "v5".to_string()),
                ("rsakey", rsakey.clone()),
                ("crypttype", "12".to_string()),
            ],
            SCREEN,
            &self.fuid,
        );

        let ppui_logintime = rand::thread_rng().gen_range(12000..20000).to_string();
        let form: Vec<(&str, String)> = vec![
            (
                "staticpage",
                "https://pan.baidu.com/res/static/thirdparty/pass_v3_jump.html".to_string(),
            ),
            ("charset", "UTF-8".to_string()),
            ("token", token),
            ("tpl", "netdisk".to_string()),
            ("subpro", "netdisk_web".to_string()),
            ("apiver", "v3".to_string()),
            ("tt", baidu_fp::now_ms().to_string()),
            ("codestring", String::new()),
            ("safeflg", "0".to_string()),
            ("u", "https://pan.baidu.com/disk/home".to_string()),
            ("isPhone", String::new()),
            ("detect", "1".to_string()),
            ("gid", self.gid.clone()),
            ("quick_user", "0".to_string()),
            ("logintype", "dialogLogin".to_string()),
            ("logLoginType", "pc_loginDialog".to_string()),
            ("idc", String::new()),
            ("loginmerge", "true".to_string()),
            ("mkey", String::new()),
            ("splogin", "rate".to_string()),
            ("foreignusername", String::new()),
            ("username", username.to_string()),
            ("password", enc_pwd),
            ("mem_pass", "on".to_string()),
            ("isagree", "on".to_string()),
            ("rsakey", rsakey),
            ("crypttype", "12".to_string()),
            ("ppui_logintime", ppui_logintime),
            ("countrycode", String::new()),
            ("fp_uid", String::new()),
            ("fp_info", String::new()),
            ("loginversion", "v5".to_string()),
            ("supportdv", "1".to_string()),
            ("bdint_sync_cookie", String::new()),
            // —— 指纹字段 ——
            ("ds", ds_val),
            ("tk", tk_val),
            ("s", s_val),
            ("k", k_val),
            ("dv", dv),
            ("fuid", self.fuid.clone()),
            ("traceid", String::new()),
            ("callback", format!("parent.{}", gen_callback())),
            ("time", sig.time.to_string()),
            ("alg", sig.alg.to_string()),
            ("sig", sig.sig),
            ("elapsed", sig.elapsed),
            ("shaOne", sig.sha_one),
            ("rinfo", sig.rinfo),
        ];

        let html = self
            .client
            .post(format!("{}/v2/api/?login", PASSPORT))
            .form(&form)
            .send()
            .await
            .context("提交登录请求失败")?
            .text()
            .await?;

        let err_no = extract(&html, "err_no");
        let authid = extract(&html, "authid");
        let code_string = extract(&html, "codeString");
        let loginproxy = extract(&html, "loginproxy");
        let loginproxy = urlencoding::decode(&loginproxy)
            .map(|s| s.into_owned())
            .unwrap_or(loginproxy);

        info!(
            "账密登录 ?login: err_no={} authid_len={} codeString={:?}",
            err_no,
            authid.len(),
            code_string
        );

        match err_no.as_str() {
            "0" => {
                if !loginproxy.is_empty() {
                    let _ = self.client.get(&loginproxy).send().await;
                }
                let cookies = self.collected_cookies();
                if cookies.is_empty() {
                    return Err(anyhow!("登录成功但未拿到 BDUSS，请重试或改用扫码登录"));
                }
                Ok(LoginOutcome::Success { cookies })
            }
            "120021" if !authid.is_empty() => Ok(LoginOutcome::NeedVerify { authid, loginproxy }),
            other => Err(anyhow!(describe_err_no(other, &code_string))),
        }
    }

    /// POST /v3/api/auth/widget（JSON body）
    async fn auth_widget(
        &self,
        action: &str,
        authid: &str,
        auth_scene: &str,
        auth_params: Value,
        bankcheck: bool,
    ) -> Result<Value> {
        let mut body = json!({
            "tpl": "netdisk",
            "client": "",
            "clientfrom": "pc",
            "authid": authid,
            "authField": "mobile",
            "authType": "check",
            "action": action,
            "authScene": auth_scene,
            "callback": "",
            "authParams": auth_params,
            "lang": "zh_CN",
        });
        if action == "send" {
            body["sup624"] = json!(1);
        }

        let url = format!(
            "{}/v3/api/auth/widget{}",
            PASSPORT,
            if bankcheck { "?bankcheck=1" } else { "" }
        );
        let v: Value = self
            .client
            .post(&url)
            .header("X-Requested-With", "XMLHttpRequest")
            .json(&body)
            .send()
            .await
            .context("二次验证请求失败")?
            .json()
            .await
            .context("二次验证响应解析失败")?;
        Ok(v)
    }

    /// action=get：查询可用验证方式（不发短信）
    pub async fn fetch_verify_methods(&self, authid: &str) -> Result<(String, Vec<VerifyMethod>)> {
        let res = self
            .auth_widget(
                "get",
                authid,
                "",
                json!({
                    "supportThirdList": [],
                    "upsms_tel": "",
                    "dxmAuth": 0,
                    "clientPasskeysEnable": 0,
                    "nfczid": "",
                }),
                true,
            )
            .await?;

        let data = as_object(&res["data"]);
        let scene = data["scene"].as_str().unwrap_or_default().to_string();
        // methodsInfo 每项形如
        //   {"fields":["mobile"],"methods":{"mobile":{"info":{"mobile":"136********"}}},
        //    "text":{"mobile":"136********"}}
        let methods = data["methodsInfo"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        let field = m["fields"].as_array()?.first()?.as_str()?.to_string();
                        let mask = m["text"][&field]
                            .as_str()
                            .or_else(|| m["methods"][&field]["info"][&field].as_str())
                            .unwrap_or_default()
                            .to_string();
                        Some(VerifyMethod { field, mask })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok((scene, methods))
    }

    /// action=send：发送短信验证码（真实发短信），返回验证码位数
    pub async fn send_sms(&self, authid: &str, auth_scene: &str) -> Result<u32> {
        let res = self
            .auth_widget(
                "send",
                authid,
                auth_scene,
                json!({"banktype": "", "type": "vcode", "secret": ""}),
                false,
            )
            .await?;

        let code = res["code"].as_str().map(|s| s.to_string()).unwrap_or_else(|| {
            res["code"]
                .as_i64()
                .map(|c| c.to_string())
                .unwrap_or_default()
        });
        if code != "110000" {
            return Err(anyhow!(
                "发送短信失败：{}",
                res["message"].as_str().unwrap_or("百度未返回原因")
            ));
        }

        let data = as_object(&res["data"]);
        Ok(data["processRes"]["smsCodeLength"].as_u64().unwrap_or(6) as u32)
    }

    /// action=check：提交短信验证码；成功后收 Cookie
    pub async fn verify_sms(
        &self,
        authid: &str,
        auth_scene: &str,
        code: &str,
        loginproxy: &str,
    ) -> Result<String> {
        let res = self
            .auth_widget(
                "check",
                authid,
                auth_scene,
                json!({"vcode": code, "bankCardType": "", "type": "vcode", "secret": ""}),
                false,
            )
            .await?;

        let ret = res["code"].as_str().map(|s| s.to_string()).unwrap_or_else(|| {
            res["code"]
                .as_i64()
                .map(|c| c.to_string())
                .unwrap_or_default()
        });
        if ret != "110000" {
            return Err(anyhow!(
                "验证码校验失败：{}",
                res["message"].as_str().unwrap_or("请确认验证码是否正确")
            ));
        }

        // BDUSS 在 check 这步已由 Set-Cookie 下发；loginproxy 只是收尾，失败可忽略
        if !loginproxy.is_empty() {
            if let Err(e) = self.client.get(loginproxy).send().await {
                warn!("loginproxy 收尾请求失败（不影响登录）: {}", e);
            }
        }

        let cookies = self.collected_cookies();
        if cookies.is_empty() {
            return Err(anyhow!("验证通过但未拿到 BDUSS，请重新登录"));
        }
        Ok(cookies)
    }

    /// 拼出可交给 Cookie 登录流程的 Cookie 串（无 BDUSS 时返回空串）
    pub(super) fn collected_cookies(&self) -> String {
        let jar = self.jar.snapshot();
        if !jar.contains_key("BDUSS") {
            return String::new();
        }
        ["BDUSS", "STOKEN", "PTOKEN", "BAIDUID", "PANPSC", "csrfToken"]
            .iter()
            .filter_map(|k| jar.get(*k).map(|v| format!("{}={}", k, v)))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_jsonp() {
        let v = parse_jsonp("bd__cbs__x({\"data\":{\"token\":\"abc\"}})").unwrap();
        assert_eq!(v["data"]["token"], "abc");
        assert!(parse_jsonp("no json here").is_none());
    }

    /// getapi 真实响应里 loginrecord 的 key 是单引号，需走兜底解析
    #[test]
    fn test_parse_jsonp_single_quoted_keys() {
        let raw = "bd__cbs__x({\"data\":{\"token\":\"abc\",\"loginrecord\":{'email':[],'phone':[]}}})";
        let v = parse_jsonp(raw).expect("单引号响应应能兜底解析");
        assert_eq!(v["data"]["token"], "abc");
    }

    #[test]
    fn test_extract_login_fields() {
        let html = r#"<script>window.location.replace("https://pan.baidu.com/x?err_no=120021&authid=AbC-1_2&codeString=&loginproxy=https%3A%2F%2Fpassport.baidu.com%2Fv2%3Floginproxy%26ltoken%3Dxx&traceid=");</script>"#;
        assert_eq!(extract(html, "err_no"), "120021");
        assert_eq!(extract(html, "authid"), "AbC-1_2");
        assert_eq!(extract(html, "codeString"), "");
    }

    #[test]
    fn test_gen_gid_shape() {
        let gid = gen_gid();
        let parts: Vec<&str> = gid.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![7, 4, 4, 4, 12]
        );
    }

    /// 真实链路探测（默认不跑）：只走到 `?login` 拿 err_no，**不会发短信**。
    ///
    /// BAIDU_TEST_USER=xx BAIDU_TEST_PASS=yy \
    ///   cargo test --lib auth::password_login::tests::probe_real_login -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn probe_real_login() {
        let (user, pass) = match (
            std::env::var("BAIDU_TEST_USER"),
            std::env::var("BAIDU_TEST_PASS"),
        ) {
            (Ok(u), Ok(p)) => (u, p),
            _ => {
                eprintln!("跳过：未设置 BAIDU_TEST_USER / BAIDU_TEST_PASS");
                return;
            }
        };

        let auth = PasswordLoginAuth::new_with_proxy(None).expect("创建客户端失败");
        match auth.login(&user, &pass).await {
            Ok(LoginOutcome::Success { cookies }) => {
                println!("直接登录成功，cookie 字段数={}", cookies.split(';').count())
            }
            Ok(LoginOutcome::NeedVerify { authid, loginproxy }) => {
                println!(
                    "需二次验证（预期）：authid_len={} loginproxy={}",
                    authid.len(),
                    !loginproxy.is_empty()
                );
                // action=get 只查验证方式，不发短信
                let (scene, methods) =
                    auth.fetch_verify_methods(&authid).await.expect("查验证方式失败");
                println!("scene={} methods={:?}", scene, methods);
                assert!(
                    methods.iter().any(|m| m.field == "mobile"),
                    "未解析出 mobile 验证方式"
                );
            }
            Err(e) => panic!("登录链路失败: {}", e),
        }
    }

    #[test]
    fn test_describe_err_no() {
        assert_eq!(describe_err_no("4", ""), "用户名或密码错误");
        assert!(describe_err_no("9999", "abc").contains("图形验证码"));
        assert!(describe_err_no("9999", "").contains("9999"));
    }
}
