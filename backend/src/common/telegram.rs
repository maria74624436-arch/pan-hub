//! Telegram Bot 消息推送
//!
//! 配置见 `config::TelegramConfig`；未启用或凭证为空时静默跳过。

use crate::config::TelegramConfig;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// 配置是否足以发送消息
pub fn is_configured(cfg: &TelegramConfig) -> bool {
    cfg.enabled && !cfg.bot_token.trim().is_empty() && !cfg.chat_id.trim().is_empty()
}

/// 发送纯文本消息（不使用 parse_mode，避免用户名等内容需要转义）
///
/// 未配置时返回 `Ok(false)`；发送成功返回 `Ok(true)`。
pub async fn send_message(cfg: &TelegramConfig, text: &str) -> Result<bool> {
    if !is_configured(cfg) {
        return Ok(false);
    }

    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(20));
    let proxy_url = cfg.proxy_url.trim();
    if !proxy_url.is_empty() {
        builder = builder.proxy(
            reqwest::Proxy::all(proxy_url)
                .with_context(|| format!("Telegram 代理地址无效: {proxy_url}"))?,
        );
    }
    let client = builder.build().context("构建 Telegram HTTP 客户端失败")?;

    let url = format!(
        "{}/bot{}/sendMessage",
        cfg.api_base.trim().trim_end_matches('/'),
        cfg.bot_token.trim()
    );
    // 错误信息里不带 url，避免 Bot Token 落到日志
    let resp = client
        .post(&url)
        .json(&json!({
            "chat_id": cfg.chat_id.trim(),
            "text": text,
            "disable_web_page_preview": true,
        }))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("Telegram 请求失败: {}", e.without_url()))?;

    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() || body["ok"].as_bool() != Some(true) {
        bail!(
            "Telegram 返回错误: HTTP {} {}",
            status.as_u16(),
            body["description"].as_str().unwrap_or("")
        );
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_configured() {
        let mut cfg = TelegramConfig::default();
        assert!(!is_configured(&cfg));
        cfg.enabled = true;
        assert!(!is_configured(&cfg));
        cfg.bot_token = "123:abc".into();
        cfg.chat_id = " ".into();
        assert!(!is_configured(&cfg));
        cfg.chat_id = "42".into();
        assert!(is_configured(&cfg));
    }
}
