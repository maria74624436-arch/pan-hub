//! Quark owns its tasks, checkpoints and publication. No Baidu account or WAL is used.
pub mod account;
pub mod accounts;
pub mod api;
pub mod groups;
pub mod manager;
pub mod model;
pub mod plan;
pub mod routes;
mod scan;
mod verification;
mod scheduler;
mod share;
pub mod share_import;
#[cfg(test)]
mod share_link_tests;
pub mod share_links;
mod credential_export;
pub mod preflight;
pub mod storage;
mod tickets;
pub mod transfer;
pub mod utoken;

use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error, Clone, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Error {
    #[error("cancelled")]
    Cancelled,
    #[error("network request failed")]
    Network,
    #[error("HTTP {0}")]
    Http(u16),
    #[error("Quark API code {0}")]
    Api(i64),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("integrity: {0}")]
    Integrity(String),
    #[error("storage operation failed")]
    Storage,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("请先登录夸克网盘账号")]
    AccountRequired,
    #[error("task not found")]
    NotFound,
}
impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        tracing::warn!(
            kind = ?err.kind(),
            os_code = err.raw_os_error(),
            "quark storage I/O error"
        );
        Self::Storage
    }
}
pub(crate) fn log_network_error(context: &str, err: &reqwest::Error) -> Error {
    tracing::warn!(
        context,
        is_timeout = err.is_timeout(),
        is_connect = err.is_connect(),
        is_body = err.is_body(),
        status = ?err.status().map(|s| s.as_u16()),
        "quark network error"
    );
    Error::Network
}
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod share_tests;

#[cfg(test)]
mod group_tests;

#[cfg(test)]
mod concurrency_tests;

#[cfg(test)]
mod scan_tests;
