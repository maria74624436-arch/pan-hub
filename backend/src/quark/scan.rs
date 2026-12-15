//! Quark's server-side directory scan, as used by the mobile app's folder download: one task
//! walks the whole tree and publishes the files as JSON batches on Quark's object storage.
//!
//! `POST /1/clouddrive/download/list` starts the task, `GET /1/clouddrive/task` reports its
//! status (0/1 running, 2 done, 3 failed, 4 stopped) and the batches published so far. Batches are
//! fetched while the scan runs. Entries are files only: directories are implied by their
//! `relative_path`, so empty directories are not reported. The entries' `md5` is not the
//! download API's identity hash and must never be used as one.
use super::{
    api::{cookie_header, cookies, header_value, quark_host, validate_url, QuarkApi},
    Error, Result,
};
use reqwest::{header::HeaderMap, header::HeaderValue, Method, Url};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Upper bound on published batches (about 1000 files each).
pub(super) const MAX_SCAN_LISTS: usize = 256;
const MAX_LIST_BYTES: usize = 32 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Default, serde::Serialize, PartialEq, Eq)]
pub struct ScanProgress {
    /// Files received so far.
    pub files: usize,
    /// Batches received so far.
    pub lists: usize,
}

pub(super) type Progress<'a> = &'a (dyn Fn(ScanProgress) + Send + Sync);

pub(super) struct ScanPoll {
    pub done: bool,
    pub urls: Vec<Url>,
}

impl QuarkApi {
    pub(super) async fn create_scan(
        &self,
        fid: &str,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let data = self
            .request(
                Method::POST,
                "/1/clouddrive/download/list",
                &[("uc_param_str", String::new())],
                Some(json!({"scene":"mobile_cloudlist","include_fids":[fid],"version":"v3"})),
                cancel,
            )
            .await?;
        data.get("task_id")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && t.len() <= 256 && !t.chars().any(char::is_control))
            .map(str::to_owned)
            .ok_or_else(|| Error::Protocol("directory scan returned no task".into()))
    }

    pub(super) async fn poll_scan(
        &self,
        task_id: &str,
        retry: u32,
        cancel: &CancellationToken,
    ) -> Result<ScanPoll> {
        let data = self
            .request(
                Method::GET,
                "/1/clouddrive/task",
                &[
                    ("task_id", task_id.into()),
                    ("retry_index", retry.to_string()),
                    ("uc_param_str", String::new()),
                ],
                None,
                cancel,
            )
            .await?;
        let done = match data.get("status").and_then(Value::as_u64) {
            Some(0 | 1) => false,
            Some(2) => true,
            Some(3) => return Err(Error::Protocol("directory scan failed".into())),
            Some(4) => return Err(Error::Protocol("directory scan was stopped".into())),
            _ => return Err(Error::Protocol("invalid directory scan status".into())),
        };
        let urls = match data.get("download_url_list") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) if items.len() <= MAX_SCAN_LISTS => items
                .iter()
                .map(|item| {
                    let url = item
                        .as_str()
                        .and_then(|s| Url::parse(s).ok())
                        .ok_or_else(|| Error::Protocol("invalid directory scan list".into()))?;
                    self.check_list_url(&url)?;
                    Ok(url)
                })
                .collect::<Result<_>>()?,
            Some(_) => return Err(Error::Protocol("invalid directory scan lists".into())),
        };
        Ok(ScanPoll { done, urls })
    }

    fn check_list_url(&self, url: &Url) -> Result<()> {
        validate_url(url, self.allow_loopback)?;
        if !quark_host(url.host_str().unwrap_or("")) && !self.loopback(url) {
            return Err(Error::Protocol(
                "directory scan list is not on Quark storage".into(),
            ));
        }
        Ok(())
    }

    fn loopback(&self, url: &Url) -> bool {
        self.allow_loopback && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
    }

    /// One published batch. Only the rotating `__pus`/`__puus` session cookies are sent, and only
    /// to Quark hosts; redirects are never followed.
    pub(super) async fn fetch_scan_list(
        &self,
        url: &Url,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        self.check_list_url(url)?;
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_static("Mozilla/5.0"));
        headers.insert("referer", HeaderValue::from_static("https://pan.quark.cn/"));
        {
            let session = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                lock = self.session.lock() => lock,
            };
            let config = &session.config;
            let source = if !config.cookie.is_empty() {
                config.cookie.as_str()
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
        let operation = async {
            let mut response = self
                .client
                .request(Method::GET, url.clone())
                .headers(headers)
                .timeout(Duration::from_secs(60))
                .send()
                .await
                .map_err(|e| super::log_network_error("scan_list_send", &e))?;
            let status = response.status().as_u16();
            if status != 200 {
                return Err(Error::Http(status));
            }
            let mut bytes = Vec::new();
            while let Some(block) = response
                .chunk()
                .await
                .map_err(|e| super::log_network_error("scan_list_body", &e))?
            {
                if bytes.len() + block.len() > MAX_LIST_BYTES {
                    return Err(Error::Protocol("directory scan list too large".into()));
                }
                bytes.extend_from_slice(&block);
            }
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Array(items)) if items.iter().all(Value::is_object) => Ok(items),
                _ => Err(Error::Protocol(
                    "directory scan list is not a JSON list".into(),
                )),
            }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = operation => result,
        }
    }

    /// Runs a scan of `fid` to completion, fetching batches as they are published.
    ///
    /// `Ok(None)` means the scan service is unavailable (rejected or failed scan) and the caller
    /// may fall back to listing the tree itself. More than `max_files` files, a deadline or any
    /// invalid batch is an error.
    pub(super) async fn scan_directory(
        &self,
        fid: &str,
        max_files: usize,
        deadline: Duration,
        progress: Progress<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<Value>>> {
        let started = Instant::now();
        let task_id = match self.create_scan(fid, cancel).await {
            Ok(task_id) => task_id,
            Err(Error::Api(code)) => {
                tracing::info!(code, "directory scan unavailable");
                return Ok(None);
            }
            Err(Error::Http(status)) => {
                tracing::info!(status, "directory scan unavailable");
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let mut entries = Vec::new();
        let mut fetched = 0;
        for retry in 0u32.. {
            if retry > 0 {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    _ = tokio::time::sleep(POLL_INTERVAL) => {}
                }
            }
            let poll = match self.poll_scan(&task_id, retry, cancel).await {
                Ok(poll) => poll,
                // Fall back only before any batch arrived: a scan that failed midway is not a
                // missing service, and listing a large tree would only hit the listing limit.
                Err(Error::Protocol(reason))
                    if fetched == 0
                        && matches!(
                            reason.as_str(),
                            "directory scan failed" | "directory scan was stopped"
                        ) =>
                {
                    tracing::info!(reason, "directory scan unavailable");
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            // Published batches only grow; a shrinking list means the task was replaced.
            if poll.urls.len() < fetched {
                return Err(Error::Protocol("directory scan lists changed".into()));
            }
            for url in &poll.urls[fetched..] {
                entries.extend(self.fetch_scan_list(url, cancel).await?);
                fetched += 1;
                if entries.len() > max_files {
                    return Err(Error::Invalid(format!(
                        "directory exceeds {max_files}-file limit"
                    )));
                }
                progress(ScanProgress {
                    files: entries.len(),
                    lists: fetched,
                });
            }
            if poll.done {
                return Ok(Some(entries));
            }
            if started.elapsed() > deadline {
                return Err(Error::Invalid(
                    "directory scan exceeded its time limit".into(),
                ));
            }
        }
        unreachable!("unbounded poll loop returns")
    }
}
