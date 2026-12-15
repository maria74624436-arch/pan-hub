// 百度短信验证码登录（手机号 + 动态码，纯 HTTP，无浏览器）
//
// 对应 pan.baidu.com 登录框的「短信登录」Tab（loginv5_tangram.js 的 sms 分支），
// 与账密登录共用同一套 passport 会话与指纹字段（见 password_login.rs）：
//   getapi(token) → getphonestatus(是否已注册) → cap/init(s,k) + viewlog(tk,ds)
//   → GET /v2/api/senddpass 发短信 → POST /v2/api/?login（isdpass=1，password=短信码）
//   → err_no=0，Set-Cookie 下发 BDUSS/STOKEN/PTOKEN

use crate::auth::baidu_fp::{self, SCREEN};
use crate::auth::password_login::{
    describe_err_no, extract, gen_callback, parse_jsonp, PasswordLoginAuth, PASSPORT, PENDING_TTL,
};
use anyhow::{anyhow, Context, Result};
use dashmap::DashMap;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tracing::{info, warn};

/// 已发出短信、等待用户填验证码的登录会话
///
/// 发码与提交必须走同一个 passport 会话（同一 Cookie Jar / gid / token），
/// 所以整个客户端跟着会话一起存。
pub struct PendingSmsLogin {
    pub auth: PasswordLoginAuth,
    pub token: String,
    pub phone: String,
    created_at: Instant,
}

static PENDING: OnceLock<DashMap<String, Arc<PendingSmsLogin>>> = OnceLock::new();

fn pending_store() -> &'static DashMap<String, Arc<PendingSmsLogin>> {
    PENDING.get_or_init(DashMap::new)
}

/// 存入待验证会话，返回 session_id（顺带清理过期会话）
pub fn put_pending(auth: PasswordLoginAuth, token: String, phone: String) -> String {
    let store = pending_store();
    store.retain(|_, v| v.created_at.elapsed() < PENDING_TTL);
    let session_id = uuid::Uuid::new_v4().to_string();
    store.insert(
        session_id.clone(),
        Arc::new(PendingSmsLogin {
            auth,
            token,
            phone,
            created_at: Instant::now(),
        }),
    );
    session_id
}

/// 取出待验证会话（不移除；登录成功后由调用方 `drop_pending`，验证码输错可原会话重试）
pub fn get_pending(session_id: &str) -> Option<Arc<PendingSmsLogin>> {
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

/// 规整手机号：去掉空格/连字符和 +86 前缀，校验为大陆 11 位手机号
///
/// 目前只支持大陆号码（countrycode 留空），港澳台/海外号码需要额外的区号字段。
pub fn normalize_phone(input: &str) -> Result<String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let digits = digits
        .strip_prefix("+86")
        .or_else(|| digits.strip_prefix("0086"))
        .unwrap_or(&digits);
    let valid = digits.len() == 11
        && digits.starts_with('1')
        && digits.bytes().all(|b| b.is_ascii_digit());
    if !valid {
        return Err(anyhow!("请输入 11 位中国大陆手机号"));
    }
    Ok(digits.to_string())
}

/// senddpass 的 `moonshad` 字段：md5(手机号 + "Moonshadow") 后按固定顺序各做一次首次替换
/// （loginv5_tangram.js 发码处的 cryptdata）
fn moonshad(phone: &str) -> String {
    let mut out = format!("{:x}", md5::compute(format!("{}Moonshadow", phone)));
    for (from, to) in [
        ("o", "ow"),
        ("d", "do"),
        ("a", "ad"),
        ("h", "ha"),
        ("s", "sh"),
        ("n", "ns"),
        ("m", "mo"),
    ] {
        out = out.replacen(from, to, 1);
    }
    out
}

/// 数字或数字字符串统一成字符串（百度各接口对 errno 的类型不一致）
fn num_str(v: &Value) -> String {
    v.as_str()
        .map(|s| s.to_string())
        .or_else(|| v.as_i64().map(|n| n.to_string()))
        .unwrap_or_default()
}

/// senddpass errno → 用户可读提示
fn describe_send_errno(errno: &str, msg: &str) -> String {
    match errno {
        "18" | "19" | "50052" => {
            "百度要求完成图形/滑块验证后才能发送短信，当前不支持，请稍后重试或改用扫码登录".to_string()
        }
        "50051" | "71100" => {
            "百度要求用该手机号发送上行短信验证，当前不支持，请改用扫码登录".to_string()
        }
        _ if !msg.is_empty() => msg.to_string(),
        _ => format!("发送短信失败（errno={}）", errno),
    }
}

impl PasswordLoginAuth {
    /// 建立 passport 会话并取 token（发码、提交都要带）
    pub async fn sms_prepare(&self) -> Result<String> {
        self.bootstrap().await?;
        self.getapi().await
    }

    /// 给请求参数补签名字段与 JSONP callback
    fn with_sign(&self, params: Vec<(&'static str, String)>) -> Vec<(&'static str, String)> {
        let sig = baidu_fp::sign_request(&params, SCREEN, &self.fuid);
        let mut out = params;
        out.extend([
            ("traceid", String::new()),
            ("time", sig.time.to_string()),
            ("alg", sig.alg.to_string()),
            ("sig", sig.sig),
            ("elapsed", sig.elapsed),
            ("shaOne", sig.sha_one),
            ("rinfo", sig.rinfo),
            ("callback", gen_callback()),
        ]);
        out
    }

    /// GET /v2/?getphonestatus：手机号是否已注册百度账号
    ///
    /// 短信登录对未注册手机号会**自动创建新账号**，调用方应先用它拦一道。
    pub async fn phone_registered(&self, token: &str, phone: &str) -> Result<bool> {
        let query = self.with_sign(vec![
            ("token", token.to_string()),
            ("tpl", "netdisk".to_string()),
            ("subpro", "netdisk_web".to_string()),
            ("apiver", "v3".to_string()),
            ("tt", baidu_fp::now_ms().to_string()),
            ("gid", self.gid.clone()),
            ("phone", phone.to_string()),
            ("loginversion", "v5".to_string()),
            ("countrycode", String::new()),
            ("mobileencryption", String::new()),
        ]);
        let text = self
            .client
            .get(format!("{}/v2/?getphonestatus", PASSPORT))
            .query(&query)
            .send()
            .await
            .context("查询手机号状态失败")?
            .text()
            .await?;
        let v = parse_jsonp(&text).ok_or_else(|| anyhow!("查询手机号状态失败（响应异常）"))?;
        // no=0「已存在」；其余（含 no=7 未注册）一律按未注册处理
        Ok(num_str(&v["errInfo"]["no"]) == "0")
    }

    /// GET /v2/api/senddpass：向手机号发送登录短信验证码（真实发短信）
    pub async fn send_login_sms(&self, token: &str, phone: &str) -> Result<()> {
        let (s_val, k_val) = self.cap_init().await?;
        let (tk_val, ds_val) = self.viewlog().await?;

        let query = self.with_sign(vec![
            ("gid", self.gid.clone()),
            ("username", phone.to_string()),
            ("countrycode", String::new()),
            ("bdstoken", token.to_string()),
            ("tpl", "netdisk".to_string()),
            ("loginVersion", "v5".to_string()),
            ("flag_code", "0".to_string()),
            ("client", String::new()),
            ("mkey", String::new()),
            ("moonshad", moonshad(phone)),
            ("ds", ds_val),
            ("tk", tk_val),
            ("s", s_val),
            ("k", k_val),
            ("supportdv", "1".to_string()),
            ("dv", baidu_fp::gen_dv()),
            ("apiver", "v3".to_string()),
            ("tt", baidu_fp::now_ms().to_string()),
        ]);
        let text = self
            .client
            .get(format!("{}/v2/api/senddpass", PASSPORT))
            .query(&query)
            .send()
            .await
            .context("发送短信请求失败")?
            .text()
            .await?;

        // 响应是扁平的 {"errno":0,"msg":"",...}
        let v = parse_jsonp(&text).ok_or_else(|| {
            anyhow!(
                "发送短信失败（响应异常）: {}",
                text.chars().take(200).collect::<String>()
            )
        })?;
        let errno = num_str(&v["errno"]);
        info!("短信登录 senddpass: errno={}", errno);
        if errno != "0" {
            return Err(anyhow!(describe_send_errno(
                &errno,
                v["msg"].as_str().unwrap_or_default()
            )));
        }
        Ok(())
    }

    /// POST /v2/api/?login（isdpass=1）：用短信验证码登录，成功返回 Cookie 串
    pub async fn login_with_sms(&self, token: &str, phone: &str, code: &str) -> Result<String> {
        // 签名只覆盖核心业务参数（与账密登录同款）
        let sig = baidu_fp::sign_request(
            &[
                ("username", phone.to_string()),
                ("token", token.to_string()),
                ("tpl", "netdisk".to_string()),
                ("subpro", "netdisk_web".to_string()),
                ("apiver", "v3".to_string()),
                ("gid", self.gid.clone()),
                ("loginversion", "v5".to_string()),
                ("isdpass", "1".to_string()),
            ],
            SCREEN,
            &self.fuid,
        );

        let form: Vec<(&str, String)> = vec![
            (
                "staticpage",
                "https://pan.baidu.com/res/static/thirdparty/pass_v3_jump.html".to_string(),
            ),
            ("charset", "UTF-8".to_string()),
            ("token", token.to_string()),
            ("tpl", "netdisk".to_string()),
            ("subpro", "netdisk_web".to_string()),
            ("apiver", "v3".to_string()),
            ("tt", baidu_fp::now_ms().to_string()),
            ("u", "https://pan.baidu.com/disk/home".to_string()),
            ("idc", String::new()),
            ("isdpass", "1".to_string()),
            ("gid", self.gid.clone()),
            ("switchuname", String::new()),
            ("smscodestring", String::new()),
            ("smsvcodesign", String::new()),
            ("smsvcodestr", String::new()),
            ("is_voice_sms", "0".to_string()),
            ("voice_sms_flag", "0".to_string()),
            ("mkey", String::new()),
            ("username", phone.to_string()),
            ("password", code.to_string()),
            ("mem_pass", "on".to_string()),
            ("smsisagree", "on".to_string()),
            ("fp_uid", String::new()),
            ("fp_info", String::new()),
            ("client", String::new()),
            ("isupsms", String::new()),
            ("channelid", String::new()),
            ("countrycode", String::new()),
            ("loginversion", "v5".to_string()),
            ("dv", baidu_fp::gen_dv()),
            ("bdint_sync_cookie", String::new()),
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
            .context("提交短信登录请求失败")?
            .text()
            .await?;

        let err_no = extract(&html, "err_no");
        let code_string = extract(&html, "codeString");
        info!("短信登录 ?login: err_no={}", err_no);

        match err_no.as_str() {
            "0" => {
                let loginproxy = extract(&html, "loginproxy");
                if !loginproxy.is_empty() {
                    let url = urlencoding::decode(&loginproxy)
                        .map(|s| s.into_owned())
                        .unwrap_or(loginproxy);
                    if let Err(e) = self.client.get(&url).send().await {
                        warn!("loginproxy 收尾请求失败（不影响登录）: {}", e);
                    }
                }
                let cookies = self.collected_cookies();
                if cookies.is_empty() {
                    return Err(anyhow!("登录成功但未拿到 BDUSS，请重试或改用扫码登录"));
                }
                Ok(cookies)
            }
            "3" | "4" => Err(anyhow!("短信验证码错误或已失效，请核对后重试")),
            "120021" => Err(anyhow!(
                "百度要求对本次短信登录再做二次验证，当前不支持，请改用扫码登录"
            )),
            other => Err(anyhow!(describe_err_no(other, &code_string))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 对拍向量来自真实浏览器抓包（pan.baidu.com 短信登录 senddpass 请求）
    #[test]
    fn test_moonshad() {
        assert_eq!(
            moonshad("13800138000"),
            "dod3e394bdfeadfa7fcd03169576db2fc3"
        );
    }

    #[test]
    fn test_normalize_phone() {
        assert_eq!(normalize_phone("138 0013 8000").unwrap(), "13800138000");
        assert_eq!(normalize_phone("+8613800138000").unwrap(), "13800138000");
        assert_eq!(normalize_phone("138-0013-8000").unwrap(), "13800138000");
        assert!(normalize_phone("1380013800").is_err());
        assert!(normalize_phone("23800138000").is_err());
        assert!(normalize_phone("1380013800a").is_err());
    }

    #[test]
    fn test_describe_send_errno() {
        assert_eq!(describe_send_errno("16", "获取验证码次数过多"), "获取验证码次数过多");
        assert!(describe_send_errno("18", "x").contains("滑块"));
        assert!(describe_send_errno("999", "").contains("999"));
    }

    /// 真实链路探测（默认不跑）：只查手机号注册状态，**不会发短信**。
    ///
    /// BAIDU_TEST_PHONE=1xxxxxxxxxx \
    ///   cargo test --lib auth::sms_login::tests::probe_phone_status -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn probe_phone_status() {
        let Ok(phone) = std::env::var("BAIDU_TEST_PHONE") else {
            eprintln!("跳过：未设置 BAIDU_TEST_PHONE");
            return;
        };
        let auth = PasswordLoginAuth::new_with_proxy(None).expect("创建客户端失败");
        let token = auth.sms_prepare().await.expect("获取 token 失败");
        let registered = auth
            .phone_registered(&token, &phone)
            .await
            .expect("查询手机号状态失败");
        println!("registered={}", registered);
    }

    /// 真实发码探测（默认不跑）：**会向 BAIDU_TEST_PHONE 发真实短信**。
    ///
    /// BAIDU_TEST_PHONE=1xxxxxxxxxx \
    ///   cargo test --lib auth::sms_login::tests::probe_send_sms -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn probe_send_sms() {
        let Ok(phone) = std::env::var("BAIDU_TEST_PHONE") else {
            eprintln!("跳过：未设置 BAIDU_TEST_PHONE");
            return;
        };
        let auth = PasswordLoginAuth::new_with_proxy(None).expect("创建客户端失败");
        let token = auth.sms_prepare().await.expect("获取 token 失败");
        match auth.send_login_sms(&token, &phone).await {
            Ok(()) => println!("senddpass 成功，短信已发出"),
            Err(e) => println!("senddpass 被拒: {}", e),
        }
    }
}
