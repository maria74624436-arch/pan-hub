// 百度 passport 登录指纹字段（离线实现）
//
// 移植自 research/baidu-login/baidu_sign.py（moonshad.js 签名层）
// 与 research/baidu-login/baidu_dv.py（g.min.js 设备指纹 dv）。
// 两者在 Python 侧已用 node 加载真实 JS 对拍逐字节一致，本文件保留同款对拍向量做单测。

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockEncrypt, KeyInit};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rand::Rng;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// moonshad 登录场景默认 AES-128 密钥（moonshadV3.OOOO00）
const SIG_KEY: &[u8; 16] = b"moonshad5moonsh2";
/// 签名算法版本
pub const ALG_VERSION: &str = "v3";

/// 字符替换表（moonshad.b.js @1020-1057）
const DMAP_FROM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
const DMAP_TO: &[u8] = b"3459871260abcdefgzyxwvuopqstrhijklmn";

/// 固定上报屏幕尺寸（宽, 高）
pub const SCREEN: (u32, u32) = (1920, 1080);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_sec() -> u64 {
    now_ms() / 1000
}

fn md5_hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

fn sha1_hex(s: &str) -> String {
    let mut h = Sha1::new();
    h.update(s.as_bytes());
    hex::encode(h.finalize())
}

// ============================================================================
// 签名层：sig / shaOne / elapsed / rinfo / time / alg
// ============================================================================

/// 一个 passport 请求的签名字段集合
#[derive(Debug, Clone)]
pub struct SignFields {
    pub time: u64,
    pub alg: &'static str,
    pub sig: String,
    /// shaOne 工作量证明耗时（0ms 时为空串，与 JS 侧一致）
    pub elapsed: String,
    pub sha_one: String,
    pub rinfo: String,
}

/// u(c,h) @1070：逐字符交替，较长者补尾
fn interleave(c: &str, h: &str) -> String {
    let (cb, hb) = (c.as_bytes(), h.as_bytes());
    let n = cb.len().min(hb.len());
    let mut out = String::with_capacity(cb.len() + hb.len());
    for i in 0..n {
        out.push(cb[i] as char);
        out.push(hb[i] as char);
    }
    out.push_str(if cb.len() >= hb.len() { &c[n..] } else { &h[n..] });
    out
}

/// o = e(14) @1018：排序参数串取 md5，屏幕宽高走字符映射，两者交织
fn preprocess(params: &BTreeMap<String, String>, screen: (u32, u32)) -> String {
    let joined = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("&");
    let mapped: String = format!("{}{}", screen.0, screen.1)
        .bytes()
        .map(|b| {
            DMAP_FROM
                .iter()
                .position(|&c| c == b)
                .map(|i| DMAP_TO[i] as char)
                .unwrap_or(b as char)
        })
        .collect();
    interleave(&md5_hex(&joined), &mapped)
}

fn aes128_ecb_pkcs7(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let cipher = aes::Aes128::new(GenericArray::from_slice(key));
    let pad = 16 - data.len() % 16;
    let mut buf = data.to_vec();
    buf.extend(std::iter::repeat_n(pad as u8, pad));
    for chunk in buf.chunks_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    buf
}

/// encryption @1006：base64(base64(AES-ECB 密文))
fn encrypt_sig(params: &BTreeMap<String, String>, screen: (u32, u32)) -> String {
    let plain = preprocess(params, screen);
    let inner = B64.encode(aes128_ecb_pkcs7(SIG_KEY, plain.as_bytes()));
    B64.encode(inner.as_bytes())
}

/// @2461-2470 本地工作量证明：反复 sha1(md5(a)) 直到结果以 "00" 开头
fn make_sha_one() -> (String, u128) {
    let mut a = now_ms().to_string();
    let t0 = Instant::now();
    loop {
        a = sha1_hex(&md5_hex(&a));
        if a.starts_with("00") {
            break;
        }
    }
    (a, t0.elapsed().as_millis())
}

/// 为一个 passport 请求生成签名字段。
///
/// `params` 是该请求的业务参数（不含 sig/traceid/callback/elapsed/shaOne），
/// 函数内部补 `alg`/`time` 后参与签名。
pub fn sign_request(params: &[(&str, String)], screen: (u32, u32), fuid: &str) -> SignFields {
    let time = now_sec();
    let mut map: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    map.insert("alg".to_string(), ALG_VERSION.to_string());
    map.insert("time".to_string(), time.to_string());

    let (sha_one, elapsed) = make_sha_one();
    SignFields {
        time,
        alg: ALG_VERSION,
        sig: encrypt_sig(&map, screen),
        elapsed: if elapsed == 0 {
            String::new()
        } else {
            elapsed.to_string()
        },
        sha_one,
        rinfo: format!("{{\"fuid\":\"{}\"}}", md5_hex(fuid)),
    }
}

// ============================================================================
// 设备指纹 dv
// ============================================================================

/// 自定义字典字符区间：0-9 A-Z a-z - ~
const DV_RANGES: &[(u8, u8)] = &[(48, 57), (65, 90), (97, 122), (45, 45), (126, 126)];

/// dv 字段编号（g.min.js FIELD 表）
const DV_FIELDS: &[(&str, i64)] = &[
    ("flashInfo", 0),
    ("mouseDown", 1),
    ("keyDown", 2),
    ("mouseMove", 3),
    ("version", 4),
    ("loadTime", 5),
    ("browserInfo", 6),
    ("token", 7),
    ("location", 8),
    ("screenInfo", 9),
];

/// dv 待编码字段的值
#[derive(Debug, Clone)]
pub enum DvValue {
    Str(String),
    Int(i64),
}

struct DvCodec {
    dict: Vec<u8>,
    dict2: Vec<u8>,
}

impl DvCodec {
    fn new(token: &str) -> Self {
        Self {
            dict: Self::permute(Self::expand(DV_RANGES), token),
            dict2: Self::permute(Self::expand(&DV_RANGES[1..]), token),
        }
    }

    fn expand(ranges: &[(u8, u8)]) -> Vec<u8> {
        ranges.iter().flat_map(|&(a, b)| a..=b).collect()
    }

    /// 用 token 打乱字典（逐位与 token 字符取模交换）
    fn permute(mut e: Vec<u8>, t: &str) -> Vec<u8> {
        let tb = t.as_bytes();
        if tb.is_empty() {
            return e;
        }
        for i in 0..e.len() {
            let o = tb[i % tb.len()] as usize % e.len();
            e.swap(i, o);
        }
        e
    }

    fn base(value: i64, dict: &[u8]) -> String {
        let mut r = value.unsigned_abs();
        if r == 0 {
            return (dict[0] as char).to_string();
        }
        let base = dict.len() as u64;
        let mut out = String::new();
        while r > 0 {
            out.push(dict[(r % base) as usize] as char);
            r /= base;
        }
        out
    }

    fn int(&self, value: i64) -> String {
        Self::base(value, &self.dict)
    }

    fn iary(&self, values: &[i64]) -> String {
        let mut out = String::new();
        for &v in values {
            let r = Self::base(v, &self.dict2);
            if r.len() > 1 {
                out.push_str(&(r.len() - 2).to_string());
            }
            out.push_str(&r);
        }
        out
    }

    /// 字符串编码：UTF-8 展开后按 6bit 查字典（base64 变体，尾部补 `_`）
    fn str(&self, e: &str) -> String {
        let mut t: Vec<u32> = Vec::new();
        for ch in e.chars() {
            let r = ch as u32;
            if (1..=127).contains(&r) {
                t.push(r);
            } else if r > 2047 {
                t.push(224 | (r >> 12 & 15));
                t.push(128 | (r >> 6 & 63));
                t.push(128 | (r & 63));
            } else {
                t.push(192 | (r >> 6 & 31));
                t.push(128 | (r & 63));
            }
        }

        let d = |idx: u32| self.dict[idx as usize] as char;
        let (mut out, mut n, a) = (String::new(), 0usize, t.len());
        while a > n {
            let i = t[n];
            n += 1;
            if n >= a {
                out.push(d(i >> 2));
                out.push(d((3 & i) << 4));
                out.push_str("__");
                break;
            }
            let dd = t[n];
            n += 1;
            if n >= a {
                out.push(d(i >> 2));
                out.push(d((3 & i) << 4 | (240 & dd) >> 4));
                out.push(d((15 & dd) << 2));
                out.push('_');
                break;
            }
            let c = t[n];
            n += 1;
            out.push(d(i >> 2));
            out.push(d((3 & i) << 4 | (240 & dd) >> 4));
            out.push(d((15 & dd) << 2 | (192 & c) >> 6));
            out.push(d(63 & c));
        }
        out
    }
}

fn dv_encode(w: &[(&str, DvValue)], token: &str) -> String {
    let codec = DvCodec::new(token);
    let mut out = codec.iary(&[2]);
    for (k, v) in w {
        let Some(&(_, field_id)) = DV_FIELDS.iter().find(|(name, _)| name == k) else {
            continue;
        };
        let (kind, encoded) = match v {
            DvValue::Str(s) => (0, codec.str(s)),
            DvValue::Int(i) => (if *i >= 0 { 1 } else { 2 }, codec.int(*i)),
        };
        if encoded.is_empty() {
            continue;
        }
        out.push_str(&codec.iary(&[field_id, kind, encoded.len() as i64]));
        out.push_str(&encoded);
    }
    out
}

/// token = "tk" + Math.random() + Date.now()
fn gen_dv_token() -> String {
    let r: f64 = rand::thread_rng().gen();
    format!("tk{}{}", r, now_ms())
}

/// 生成 dv（无交互提交：鼠标/键盘轨迹为空，只编码环境信息）
pub fn gen_dv() -> String {
    let token = gen_dv_token();
    let w = vec![
        ("mouseDown", DvValue::Str(String::new())),
        ("keyDown", DvValue::Str(String::new())),
        ("mouseMove", DvValue::Str(String::new())),
        ("version", DvValue::Int(26)),
        ("loadTime", DvValue::Int(now_sec() as i64)),
        ("browserInfo", DvValue::Str("1,2,120".to_string())),
        ("token", DvValue::Str(String::new())),
        (
            "location",
            DvValue::Str("https%3A%2F%2Fpan.baidu.com%2F,".to_string()),
        ),
        ("flashInfo", DvValue::Int(0)),
        (
            "screenInfo",
            DvValue::Str("0,0,1905,969,1920,1080,1920,1920,1040".to_string()),
        ),
    ];
    format!("{}@{}", token, dv_encode(&w, &token))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与 node oracle（真实 moonshad.js）对拍过的固定用例
    #[test]
    fn test_sig_matches_js_oracle() {
        let params: BTreeMap<String, String> = [
            ("username", "yxnwh"),
            ("token", "81393ae352b4a650f5f27d5a38f434ef"),
            ("tpl", "netdisk"),
            ("subpro", "netdisk_web"),
            ("apiver", "v3"),
            ("gid", "A8C3A32-07DF-4206-88F5-7046A6EEB200"),
            ("loginversion", "v5"),
            ("alg", "v3"),
            ("time", "1788933165"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

        assert_eq!(
            encrypt_sig(&params, (1920, 1080)),
            "YkdtU3FjV1VPaG5IQnNoRVo1VVAwRnU4eEpOakR3c0JSVlY5KzRFaWlHYVlrTHB5RW0rMXp3N3VoZlUzVGcvRg=="
        );
    }

    #[test]
    fn test_sha_one_pow_prefix() {
        let (sha_one, _) = make_sha_one();
        assert!(sha_one.starts_with("00"));
        assert_eq!(sha_one.len(), 40);
    }

    /// 与 node（真实 g.min.js）对拍过的固定用例
    #[test]
    fn test_dv_matches_js_oracle() {
        let token = "tk0.273367344060086561788928514915";
        let w = vec![
            ("mouseDown", DvValue::Str(String::new())),
            ("keyDown", DvValue::Str(String::new())),
            ("mouseMove", DvValue::Str(String::new())),
            ("version", DvValue::Int(26)),
            ("loadTime", DvValue::Int(1788930991)),
            ("browserInfo", DvValue::Str("1,2,120".to_string())),
            ("token", DvValue::Str(String::new())),
            ("location", DvValue::Str("https%3A%2F%2Fpan.baidu.com,".to_string())),
            ("flashInfo", DvValue::Int(0)),
            (
                "screenInfo",
                DvValue::Str("0,0,1905,969,1920,1080,1920,1920,1040".to_string()),
            ),
        ];
        let expect = "syrr4~rzaj8AKhzlLBEcy0koyBq__ilK46ulJ6B3Blo3BGN3BGvcN9zjNQtev6IjNbwY0q__lrrqFlvBmcc0koxBkIf8rNx0koxB1qfBrqzBmc~8rsc0koxB1qfBrqlBq__";
        assert_eq!(dv_encode(&w, token), expect);
    }
}
