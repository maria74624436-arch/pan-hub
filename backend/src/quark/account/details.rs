//! Display metadata from the official account/member APIs; never infer VIP from capacity.
use super::*;

pub(super) fn avatar_url(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.len() > 2048 {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    let host = url.host_str()?;
    if !["quark.cn", "uc.cn", "alicdn.com"]
        .iter()
        .any(|root| host == *root || host.ends_with(&format!(".{root}")))
        || !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url.into())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MemberType {
    Normal,
    MiniVip,
    Vip,
    SuperVip,
    ExpVip,
    ExpSvip,
    ZVip,
    Unknown,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    pub member_type: MemberType,
    pub expires_at: Option<i64>,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
}
fn timestamp(value: Option<&Value>) -> Option<i64> {
    let value = value?.as_i64()?;
    let seconds = if value > 100_000_000_000 {
        value / 1000
    } else {
        value
    };
    (seconds > 0 && seconds <= 32_503_680_000).then_some(seconds)
}
impl Membership {
    pub(super) fn from_member(data: &Value) -> Option<Self> {
        let raw = data.get("member_type")?.as_str()?;
        let (member_type, expiry) = match raw {
            "NORMAL" => (MemberType::Normal, None),
            "MINI_VIP" => (MemberType::MiniVip, Some("mini_vip_exp_at")),
            "VIP" => (MemberType::Vip, Some("vip_exp_at")),
            "SUPER_VIP" => (MemberType::SuperVip, Some("super_vip_exp_at")),
            "EXP_VIP" => (MemberType::ExpVip, Some("exp_vip_exp_at")),
            "EXP_SVIP" => (MemberType::ExpSvip, Some("exp_svip_exp_at")),
            "Z_VIP" => (MemberType::ZVip, Some("z_vip_exp_at")),
            _ => (MemberType::Unknown, None),
        };
        let expires_at = expiry
            .and_then(|key| timestamp(data.get(key)).or_else(|| timestamp(data.get("exp_at"))));
        let capacity = |key| {
            data.get(key)
                .and_then(Value::as_u64)
                .filter(|v| *v <= 9_007_199_254_740_991)
        };
        Some(Self {
            member_type,
            expires_at,
            total_bytes: capacity("total_capacity"),
            used_bytes: capacity("use_capacity"),
        })
    }
    pub(super) fn validate(&self) -> Result<()> {
        if self
            .expires_at
            .is_some_and(|v| v <= 0 || v > 32_503_680_000)
            || [self.total_bytes, self.used_bytes]
                .into_iter()
                .flatten()
                .any(|v| v > 9_007_199_254_740_991)
        {
            return Err(Error::Invalid("invalid account membership metadata".into()));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PhoneSource {
    Provider,
    Sms,
    Note,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Phone {
    pub number: String,
    pub source: PhoneSource,
}
impl Phone {
    pub(super) fn normalized(value: &str, source: PhoneSource) -> Option<Self> {
        let value = value.trim();
        let value = value
            .strip_prefix("+86")
            .or_else(|| value.strip_prefix("0086"))
            .unwrap_or(value)
            .trim();
        if value.len() != 11 || !value.starts_with('1') {
            return None;
        }
        let bytes = value.as_bytes();
        let plain = bytes.iter().all(u8::is_ascii_digit);
        let masked = bytes[..3].iter().all(u8::is_ascii_digit)
            && &bytes[3..7] == b"****"
            && bytes[7..].iter().all(u8::is_ascii_digit);
        if !plain && !masked {
            return None;
        }
        Some(Self {
            number: format!("{}****{}", &value[..3], &value[7..]),
            source,
        })
    }
    pub(super) fn from_info(data: &Value) -> Option<Self> {
        ["security_mobile", "mobile", "phone", "masked_mobile"]
            .into_iter()
            .find_map(|key| Self::normalized(data.get(key)?.as_str()?, PhoneSource::Provider))
    }
    pub(super) fn validate(&self) -> Result<()> {
        if Self::normalized(&self.number, self.source.clone()).as_ref() != Some(self) {
            return Err(Error::Invalid("invalid account phone metadata".into()));
        }
        Ok(())
    }
}
pub(super) fn retain_phone(profile: &mut AccountProfile, previous: Option<&AccountProfile>) {
    if profile.phone.is_none() {
        profile.phone = previous
            .filter(|p| p.fingerprint == profile.fingerprint)
            .and_then(|p| p.phone.clone());
    }
}
impl QuarkApi {
    pub(in crate::quark) async fn set_phone_note(
        &self,
        expected: &str,
        value: &str,
    ) -> Result<AccountProfile> {
        let phone = if value.trim().is_empty() {
            None
        } else {
            Some(
                Phone::normalized(value, PhoneSource::Note)
                    .ok_or_else(|| Error::Invalid("请输入11位手机号或已脱敏的手机号".into()))?,
            )
        };
        let mut state = self.session.lock().await;
        let mut profile = state
            .config
            .account_profile
            .clone()
            .filter(|p| p.fingerprint == expected)
            .ok_or_else(|| Error::Conflict("账号身份不匹配，请先重新验证".into()))?;
        profile.phone = phone;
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
        if profile.phone.as_ref().map(|p| &p.number)
            == state
                .config
                .account_profile
                .as_ref()
                .and_then(|p| p.phone.as_ref())
                .map(|p| &p.number)
        {
            profile.phone = state
                .config
                .account_profile
                .as_ref()
                .and_then(|p| p.phone.clone());
        }
        let expired = self.account_snapshot().expired;
        self.save_session(&mut state, cookie, Some(profile.clone()))?;
        self.account_meta
            .write()
            .expect("account metadata poisoned")
            .expired = expired;
        Ok(profile)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn avatars_are_https_and_only_from_official_image_hosts() {
        assert_eq!(
            avatar_url(Some("http://image.quark.cn/avatar.png")),
            Some("https://image.quark.cn/avatar.png".into())
        );
        assert_eq!(
            avatar_url(Some("https://img.alicdn.com/a.png")),
            Some("https://img.alicdn.com/a.png".into())
        );
        for value in [
            "https://evilquark.cn/a.png",
            "https://image.quark.cn.evil.example/a.png",
            "http://127.0.0.1/a.png",
            "https://user:secret@image.quark.cn/a.png",
            "data:image/png;base64,a",
        ] {
            assert!(avatar_url(Some(value)).is_none());
        }
    }
    #[tokio::test]
    async fn phone_note_preserves_header_authentication_and_expired_state() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session.json");
        let legacy = json!({"fingerprint":"a".repeat(64),"nickname":"test","verified_at":1});
        let profile: AccountProfile = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(profile).unwrap(), legacy);
        let raw = json!({"api_base":"http://127.0.0.1:9","headers":{"Cookie":"__pus=test; __puus=test-session"},"account_profile":legacy});
        storage::atomic_json(&session, &raw).unwrap();
        let api = QuarkApi::new(raw, Some(session.clone()), true).unwrap();
        api.account_meta.write().unwrap().expired = true;
        let profile = api
            .set_phone_note(&"a".repeat(64), "13800001234")
            .await
            .unwrap();
        assert_eq!(profile.phone.unwrap().number, "138****1234");
        assert!(api.account_snapshot().expired);
        let raw: Value = serde_json::from_slice(&storage::read_private(&session).unwrap()).unwrap();
        assert_eq!(raw["cookie"], "__pus=test; __puus=test-session");
        assert!(raw["headers"].get("Cookie").is_none());
        assert!(!serde_json::to_string(&raw).unwrap().contains("13800001234"));
    }
    #[test]
    fn member_type_and_corresponding_expiry_follow_app_fields() {
        for (raw, key, kind) in [
            ("VIP", "vip_exp_at", MemberType::Vip),
            ("SUPER_VIP", "super_vip_exp_at", MemberType::SuperVip),
            ("EXP_VIP", "exp_vip_exp_at", MemberType::ExpVip),
            ("EXP_SVIP", "exp_svip_exp_at", MemberType::ExpSvip),
            ("Z_VIP", "z_vip_exp_at", MemberType::ZVip),
        ] {
            let mut data = json!({"member_type":raw,"total_capacity":1024,"use_capacity":512,"exp_at":1900000000000i64});
            data[key] = json!(1800000000000i64);
            let member = Membership::from_member(&data).unwrap();
            assert_eq!(member.member_type, kind);
            assert_eq!(member.expires_at, Some(1800000000));
        }
        assert_eq!(
            Membership::from_member(
                &json!({"member_type":"NORMAL","total_capacity":6601096298496u64})
            )
            .unwrap()
            .member_type,
            MemberType::Normal
        );
        assert_eq!(
            Membership::from_member(&json!({"member_type":"future"}))
                .unwrap()
                .member_type,
            MemberType::Unknown
        );
        assert!(Membership::from_member(&json!({"total_capacity":6601096298496u64})).is_none());
    }
    #[test]
    fn phone_accepts_verified_numbers_but_never_authentication_tokens() {
        assert_eq!(
            Phone::normalized("+86 13812345678", PhoneSource::Sms)
                .unwrap()
                .number,
            "138****5678"
        );
        assert_eq!(
            Phone::from_info(&json!({"security_mobile":"138****5678","mobilekps":"private-token"}))
                .unwrap()
                .number,
            "138****5678"
        );
        assert!(Phone::from_info(&json!({"mobilekps":"13812345678"})).is_none());
        for value in ["credential", "1381234é78", "138****5678\nsecret"] {
            assert!(Phone::normalized(value, PhoneSource::Note).is_none());
        }
    }
}
