//! Normalize pasted shares, verify credentials and browse without saving to the cloud.
use super::{api::QuarkApi, model::ShareRef, plan, Error, Result};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecognizeRequest {
    pub text: String,
    pub passcode: Option<String>,
}
#[derive(Serialize)]
pub struct RecognizedShare {
    pub url: String,
    pub has_passcode: bool,
    pub error: Option<String>,
}
#[derive(Serialize)]
pub struct Recognition {
    pub shares: Vec<RecognizedShare>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseRequest {
    pub url: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "first_page")]
    pub page: u32,
}
fn first_page() -> u32 {
    1
}
#[derive(Serialize)]
pub struct ShareEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}
#[derive(Serialize)]
pub struct SharePage {
    pub entries: Vec<ShareEntry>,
    pub has_more: bool,
}
fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}
fn reference(url: &str, path: &str) -> ShareRef {
    ShareRef {
        url: url.into(),
        path: path.into(),
    }
}
fn code(value: &str) -> Result<()> {
    if value.len() != 4 || !value.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid("提取码应为4位字母或数字"));
    }
    Ok(())
}
fn merge(existing: &mut Option<String>, supplied: &str) -> Result<()> {
    code(supplied)?;
    if existing.as_deref().is_some_and(|old| old != supplied) {
        return Err(invalid("同一分享出现不同提取码，请核对后重试"));
    }
    *existing = Some(supplied.into());
    Ok(())
}
// Passwords are deliberately neither Debug nor Serialize. They never enter TaskView or URLs.
fn parse(request: &RecognizeRequest) -> Result<BTreeMap<String, Option<String>>> {
    if request.text.is_empty()
        || request.text.len() > 16_384
        || request
            .text
            .chars()
            .any(|c| c.is_control() && !"\r\n\t".contains(c))
    {
        return Err(invalid("请粘贴分享链接或文案，最多16KB"));
    }
    static URLS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static LABELS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let urls = URLS.get_or_init(|| {
        Regex::new(r#"(?i)(?:https?://)?pan\.quark\.cn/[^\s<>"，。；！）】]+"#).unwrap()
    });
    let labels = LABELS.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s，。；,;])(?:提取码|提取碼|访问码|访问碼|密码|密碼|passcode|password|pwd)\s*[:：=]?\s*([a-z0-9]{4})(?:\b|$)").unwrap()
    });
    let mut links = BTreeMap::new();
    let mut positions = Vec::new();
    for found in urls.find_iter(&request.text) {
        if request.text[..found.start()]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || "@/._-".contains(c))
        {
            continue;
        }
        let raw = found
            .as_str()
            .trim_end_matches(|c: char| ".,;!)]}:".contains(c));
        let absolute = if raw.to_ascii_lowercase().starts_with("http") {
            raw.into()
        } else {
            format!("https://{raw}")
        };
        let raw_path = absolute
            .split_once("://")
            .unwrap()
            .1
            .split_once('/')
            .unwrap()
            .1
            .split(['?', '#'])
            .next()
            .unwrap();
        if raw_path
            .split('/')
            .any(|part| matches!(part, "." | "..") || part.contains('%'))
        {
            return Err(invalid("分享链接路径无效"));
        }
        let mut url = Url::parse(&absolute).map_err(|_| invalid("分享链接格式无效"))?;
        let mut supplied = None;
        for (key, value) in url.query_pairs() {
            if key.eq_ignore_ascii_case("pwd") && !value.is_empty() {
                merge(&mut supplied, &value)?;
            }
        }
        url.set_scheme("https")
            .map_err(|_| invalid("分享链接格式无效"))?;
        url.set_query(None);
        url.set_fragment(None);
        let canonical = url.as_str().trim_end_matches('/').to_string();
        reference(&canonical, "_")
            .pwd_id()
            .map_err(|_| invalid("目前支持pan.quark.cn/s/文件分享链接"))?;
        let existing = links.entry(canonical.clone()).or_insert(None);
        if let Some(supplied) = supplied {
            merge(existing, &supplied)?;
        }
        positions.push((found.start(), canonical));
        if positions.len() > 64 || links.len() > 16 {
            return Err(invalid("一次最多识别16个不同分享"));
        }
    }
    for found in labels.captures_iter(&request.text) {
        let position = found.get(0).unwrap().start();
        let target = positions
            .iter()
            .rev()
            .find(|(start, _)| *start <= position)
            .or_else(|| {
                if links.len() == 1 {
                    positions.first()
                } else {
                    None
                }
            });
        if let Some((_, url)) = target {
            merge(links.get_mut(url).unwrap(), &found[1])?;
        } else if !links.is_empty() {
            return Err(invalid(
                "无法确定提取码所属链接，请将提取码放在对应链接之后",
            ));
        }
    }
    if let Some(supplied) = request.passcode.as_deref().filter(|s| !s.is_empty()) {
        if links.len() > 1 {
            return Err(invalid("多个分享请在各链接中附带提取码，不能共用输入框"));
        }
        code(supplied)?;
        if let Some(existing) = links.values_mut().next() {
            merge(existing, supplied)?;
        }
    }
    Ok(links)
}
fn friendly(error: Error) -> Error {
    match error {
        Error::Api(41008 | 41002) => invalid("提取码错误或缺失，请填写后重新识别"),
        Error::Api(41003 | 41004 | 41019) => invalid("分享已失效或无法访问，请检查链接"),
        other => other,
    }
}
impl QuarkApi {
    pub async fn recognize_shares(
        &self,
        request: RecognizeRequest,
        cancel: &CancellationToken,
    ) -> Result<Recognition> {
        let links = parse(&request)?;
        if links.is_empty() {
            static COMMANDS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
            let commands =
                COMMANDS.get_or_init(|| Regex::new(r"(?:/~|~)[A-Za-z0-9]{6,128}~(?::/)?").unwrap());
            let matches: Vec<_> = commands.find_iter(&request.text).collect();
            if matches.len() > 1 {
                return Err(invalid("多个纯口令请分别识别；多个分享链接可以同时粘贴"));
            }
            let command = matches
                .first()
                .map(|m| m.as_str())
                .unwrap_or(request.text.trim());
            if command.len() == 4 && command.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return Err(invalid("只有提取码无法定位分享，请同时提供链接或口令"));
            }
            let resolved = self
                .resolve_command(command, cancel)
                .await
                .map_err(friendly)?;
            let saved = self
                .share_passcode(reference(&resolved.url, "_").pwd_id()?, cancel)
                .await?;
            if request
                .passcode
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|s| s != saved)
            {
                return Err(invalid("输入的提取码与口令解析结果不一致"));
            }
            // The official resolver has already authorized and persisted this share's passcode.
            return Ok(Recognition {
                shares: vec![RecognizedShare {
                    url: resolved.url,
                    has_passcode: resolved.has_passcode,
                    error: None,
                }],
            });
        }
        let mut shares = Vec::new();
        for (url, supplied) in links {
            let share = reference(&url, "_");
            let id = share.pwd_id()?;
            let saved = self.share_passcode(id, cancel).await?;
            let result = self
                .authorize_command_share(id, supplied.as_deref().unwrap_or(&saved), cancel)
                .await
                .map_err(friendly);
            let has_passcode = !self.share_passcode(id, cancel).await?.is_empty();
            shares.push(RecognizedShare {
                url,
                has_passcode,
                error: result.err().map(|e| e.to_string()),
            });
        }
        Ok(Recognition { shares })
    }
    pub async fn browse_share(
        &self,
        request: BrowseRequest,
        cancel: &CancellationToken,
    ) -> Result<SharePage> {
        if !(1..=100).contains(&request.page) {
            return Err(invalid("页码必须为1到100"));
        }
        if !request.path.is_empty() {
            plan::path_parts(&request.path)?;
        }
        let share = reference(
            &request.url,
            if request.path.is_empty() {
                "_"
            } else {
                &request.path
            },
        );
        let access = self.share_access(&share, cancel).await.map_err(friendly)?;
        let parent = if request.path.is_empty() {
            "0".into()
        } else {
            let entry = self.find_share(&share, &access, cancel).await?;
            if entry.get("dir").and_then(Value::as_bool) != Some(true) {
                return Err(invalid("请选择分享中的目录"));
            }
            entry
                .get("fid")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("目录缺少文件标识"))?
                .to_string()
        };
        let items = self
            .share_page(&access, &parent, request.page, cancel)
            .await
            .map_err(friendly)?;
        let has_more = items.len() == 100;
        let mut entries = Vec::new();
        let mut names = HashSet::new();
        for item in items {
            let name = item
                .get("file_name")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("分享文件名无效"))?;
            super::model::safe_filename(name)?;
            if !names.insert(name.to_string()) {
                return Err(invalid("分享中存在同名条目，无法安全选择"));
            }
            let path = if request.path.is_empty() {
                name.into()
            } else {
                format!("{}/{name}", request.path)
            };
            plan::path_parts(&path)?;
            let is_dir = item
                .get("dir")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("分享文件类型无效"))?;
            let size = if is_dir {
                0
            } else {
                item.get("size")
                    .and_then(Value::as_u64)
                    .filter(|size| *size <= 9_007_199_254_740_991)
                    .ok_or_else(|| invalid("分享文件大小无效"))?
            };
            entries.push(ShareEntry {
                name: name.into(),
                path,
                is_dir,
                size,
            });
        }
        Ok(SharePage { entries, has_more })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(text: &str, passcode: Option<&str>) -> RecognizeRequest {
        RecognizeRequest {
            text: text.into(),
            passcode: passcode.map(str::to_string),
        }
    }
    #[test]
    fn links_and_codes_are_normalized_without_returning_credentials() {
        for text in [
            "https://pan.quark.cn/s/abc?pwd=Ab12",
            "文案\n链接：https://pan.quark.cn/s/abc\n提取码：Ab12",
            "提取码:Ab12\nHTTP://PAN.QUARK.CN/s/abc/?other=x&pwd=Ab12#list",
        ] {
            assert_eq!(
                parse(&request(text, None)).unwrap(),
                [("https://pan.quark.cn/s/abc".into(), Some("Ab12".into()))].into()
            );
        }
        assert_eq!(
            parse(&request("pan.quark.cn/s/abc", Some("Ab12"))).unwrap()
                ["https://pan.quark.cn/s/abc"],
            Some("Ab12".into())
        );
    }
    #[test]
    fn batch_links_keep_separate_codes_and_deduplicate_repeated_urls() {
        let parsed=parse(&request("https://pan.quark.cn/s/a\n提取码:Ab12\nhttps://pan.quark.cn/s/b?pwd=Cd34\nhttps://pan.quark.cn/s/a",None)).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed["https://pan.quark.cn/s/a"], Some("Ab12".into()));
        assert_eq!(parsed["https://pan.quark.cn/s/b"], Some("Cd34".into()));
        for text in [
            "https://pan.quark.cn/s/a?pwd=Ab12\n提取码:Cd34",
            "https://pan.quark.cn/s/a?pwd=Ab12&pwd=Cd34",
            "https://pan.quark.cn/s/a?pwd=toolong",
        ] {
            assert!(parse(&request(text, None)).is_err());
        }
        assert!(parse(&request(
            "https://pan.quark.cn/s/a https://pan.quark.cn/s/b",
            Some("Ab12")
        ))
        .is_err());
    }
    #[test]
    fn unsafe_or_excessive_input_never_becomes_a_share() {
        for text in [
            "https://evil.example/pan.quark.cn/s/a",
            "https://evilpan.quark.cn/s/a",
            "https://user@pan.quark.cn/s/a",
            "https://pan.quark.cn/s/a/../b",
            "https://pan.quark.cn/p/a",
        ] {
            let parsed = parse(&request(text, None));
            assert!(parsed.is_err() || parsed.unwrap().is_empty(), "{text}");
        }
        assert!(parse(&request(&"a".repeat(16385), None)).is_err());
        assert!(parse(&request(
            &((0..17)
                .map(|n| format!("https://pan.quark.cn/s/{n}"))
                .collect::<Vec<_>>()
                .join(" ")),
            None
        ))
        .is_err());
    }
}
