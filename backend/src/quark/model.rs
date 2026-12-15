use super::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub provider: Provider,
    pub credential_ref: String,
    pub remote_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<ShareRef>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ShareRef {
    pub url: String,
    pub path: String,
}
impl ShareRef {
    pub fn pwd_id(&self) -> Result<&str> {
        let id = self
            .url
            .strip_prefix("https://pan.quark.cn/s/")
            .filter(|id| {
                !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .ok_or_else(|| {
                Error::Invalid("use a canonical Quark share URL without query or passcode".into())
            })?;
        if self.path.is_empty()
            || self.path.len() > 4096
            || self.path.split('/').count() > 32
            || self.path.chars().any(|c| c.is_control() || c == '\\')
            || self.path.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(Error::Invalid(
                "use an exact share file path without empty, . or .. components".into(),
            ));
        }
        Ok(id)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Quark,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub remote_id: String,
    pub file_name: String,
    pub size: u64,
    // Web API MD5 is an identity field, never an expected content hash.
    pub api_md5: Option<String>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Downloading,
    Paused,
    Completed,
    Failed,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Resolving,
    Downloading,
    Verifying,
    Publishing,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub sha256: String,
    pub crc64: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub version: u32,
    pub id: String,
    pub source: SourceRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<super::plan::GroupTarget>,
    pub identity: Option<Identity>,
    pub status: Status,
    pub phase: Phase,
    pub committed: u64,
    pub prefix_sha256: String,
    pub etag: Option<String>,
    pub crc64: Option<String>,
    pub receipt: Option<Receipt>,
    pub created_at: i64,
    pub error: Option<String>,
}
impl Record {
    pub fn validate(&self, credential_ref: &str) -> Result<()> {
        if !(1..=3).contains(&self.version)
            || (self.source.share.is_some() && self.version < 2)
            || (self.group.is_some() != (self.version == 3))
            || self.source.credential_ref != credential_ref
            || (self.source.remote_id.is_empty() && self.source.share.is_none())
            || self.source.remote_id.chars().any(char::is_control)
            || self.source.remote_id.len() > 256
            || uuid::Uuid::parse_str(&self.id)
                .map(|id| id.to_string() != self.id)
                .unwrap_or(true)
            || !valid_hash(&self.prefix_sha256, 64)
        {
            return Err(Error::Invalid(
                "invalid checkpoint or account namespace".into(),
            ));
        }
        if let Some(share) = &self.source.share {
            share.pwd_id()?;
        }
        if let Some(group) = &self.group {
            if !super::plan::uuid(&group.id) {
                return Err(Error::Invalid("invalid group ID".into()));
            }
            let parts = super::plan::path_parts(&group.path)?;
            if let Some(identity) = &self.identity {
                if identity.size != group.expected_size
                    || parts.last().copied() != Some(identity.file_name.as_str())
                    || group
                        .api_md5
                        .as_ref()
                        .is_some_and(|md5| identity.api_md5.as_ref() != Some(md5))
                {
                    return Err(Error::Integrity(
                        "group identity differs from its plan".into(),
                    ));
                }
            }
        }
        match &self.identity {
            Some(i) => {
                safe_filename(&i.file_name)?;
                if i.remote_id.is_empty()
                    || i.remote_id != self.source.remote_id
                    || self.committed > i.size
                    || i.size > 9_007_199_254_740_991
                    || i.api_md5.as_ref().is_some_and(|h| !valid_hash(h, 32))
                {
                    return Err(Error::Invalid("invalid checkpoint identity".into()));
                }
            }
            None if self.committed != 0 || self.receipt.is_some() => {
                return Err(Error::Invalid("checkpoint has no identity".into()));
            }
            None => {}
        }
        if self
            .crc64
            .as_ref()
            .is_some_and(|c| c.parse::<u64>().is_err())
        {
            return Err(Error::Invalid("invalid checkpoint CRC64".into()));
        }
        if let Some(r) = &self.receipt {
            if !valid_hash(&r.sha256, 64)
                || r.crc64.parse::<u64>().is_err()
                || self.identity.as_ref().map(|i| i.size) != Some(r.bytes)
                || self.committed != r.bytes
                || r.sha256 != self.prefix_sha256
                || (r.bytes > 0 && self.crc64.as_ref() != Some(&r.crc64))
            {
                return Err(Error::Invalid("invalid completion receipt".into()));
            }
        }
        if self.status == Status::Completed && self.receipt.is_none() {
            return Err(Error::Invalid("completed task has no receipt".into()));
        }
        Ok(())
    }
}
pub fn valid_hash(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}
pub fn safe_filename(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 240
        || value == "."
        || value == ".."
        || value == ".quark-work"
        || value
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err(Error::Invalid(format!(
            "文件名无法安全保存：{:?}（请检查名称长度、控制字符或路径分隔符）",
            value.chars().take(80).collect::<String>()
        )));
    }
    let stem = value.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    {
        return Err(Error::Invalid("reserved filename".into()));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskView {
    pub id: String,
    pub source: SourceRef,
    pub filename: String,
    pub group: Option<super::plan::GroupTarget>,
    pub total_size: u64,
    pub downloaded_size: u64,
    pub received_bytes: u64,
    pub verification_bytes: u64,
    pub status: Status,
    pub phase: Phase,
    pub created_at: i64,
    pub error: Option<String>,
    pub receipt: Option<Receipt>,
}
impl From<&Record> for TaskView {
    fn from(r: &Record) -> Self {
        Self {
            id: r.id.clone(),
            source: r.source.clone(),
            group: r.group.clone(),
            filename: r
                .identity
                .as_ref()
                .map(|i| i.file_name.clone())
                .unwrap_or_else(|| {
                    r.group
                        .as_ref()
                        .and_then(|g| g.path.rsplit('/').next().map(str::to_owned))
                        .or_else(|| r.source.share.as_ref().map(|s| s.path.clone()))
                        .unwrap_or_else(|| r.source.remote_id.clone())
                }),
            total_size: r
                .identity
                .as_ref()
                .map(|i| i.size)
                .or_else(|| r.group.as_ref().map(|g| g.expected_size))
                .unwrap_or(0),
            downloaded_size: r.committed,
            received_bytes: r.committed,
            verification_bytes: 0,
            status: r.status,
            phase: r.phase,
            created_at: r.created_at,
            error: r.error.clone(),
            receipt: r.receipt.clone(),
        }
    }
}
