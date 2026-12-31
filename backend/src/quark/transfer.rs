use super::{
    api::{quark_host, validate_url, QuarkApi, Ticket},
    log_network_error,
    model::{Phase, Receipt, Record, Status, TaskView},
    storage::{self, Store},
    Error, Result,
};
use futures::{stream::FuturesOrdered, FutureExt, StreamExt};
use reqwest::{
    header::{HeaderMap, HeaderValue},
    Client, Url,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    sync::OnceLock,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const CHUNK: u64 = 1024 * 1024;
type RangeBody = (Vec<u8>, Option<String>, String);

fn cdn_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .pool_max_idle_per_host(16)
        .build()
        .map_err(|e| log_network_error("cdn_client_build", &e))?;
    Ok(CLIENT.get_or_init(|| client))
}

const fn crc_table() -> [u64; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u64;
        let mut n = 0;
        while n < 8 {
            v = (v >> 1) ^ if v & 1 != 0 { 0xc96c5795d7870f42 } else { 0 };
            n += 1;
        }
        table[i] = v;
        i += 1;
    }
    table
}
const CRC_TABLE: [u64; 256] = crc_table();
pub struct Crc64(u64);
impl Default for Crc64 {
    fn default() -> Self {
        Self(u64::MAX)
    }
}
impl Crc64 {
    pub fn update(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = CRC_TABLE[((self.0 ^ *b as u64) & 255) as usize] ^ (self.0 >> 8);
        }
    }
    pub fn value(&self) -> u64 {
        self.0 ^ u64::MAX
    }
}
fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
pub fn persist(
    store: &Store,
    record: &mut Record,
    next: Record,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    store.save(&next)?;
    *record = next;
    emit(TaskView::from(&*record));
    Ok(())
}
async fn persist_async(
    store: &Store,
    record: &mut Record,
    next: Record,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    store.save_async(&next).await?;
    *record = next;
    emit(TaskView::from(&*record));
    Ok(())
}
async fn phase(
    store: &Store,
    r: &mut Record,
    phase: Phase,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    let mut next = r.clone();
    next.status = Status::Downloading;
    next.phase = phase;
    next.error = None;
    persist_async(store, r, next, emit).await
}
fn text_header<'a>(headers: &'a HeaderMap, key: &str) -> Result<Option<&'a str>> {
    headers
        .get(key)
        .map(|h| {
            h.to_str()
                .map_err(|_| Error::Protocol("non-ASCII response header".into()))
        })
        .transpose()
}
pub fn redirect_headers(headers: &mut HeaderMap, old: &Url, new: &Url) {
    if old.origin() != new.origin() {
        headers.remove("authorization");
        let allowed_cookie = headers
            .get("cookie")
            .and_then(|c| c.to_str().ok())
            .is_some_and(|c| {
                c.split(';').all(|p| {
                    p.trim()
                        .split_once('=')
                        .is_some_and(|(k, _)| matches!(k, "__pus" | "__puus"))
                })
            });
        if !(old.scheme() == "https"
            && new.scheme() == "https"
            && quark_host(old.host_str().unwrap_or(""))
            && quark_host(new.host_str().unwrap_or(""))
            && allowed_cookie)
        {
            headers.remove("cookie");
        }
    }
}
async fn request(
    client: &Client,
    ticket: &Ticket,
    start: u64,
    end: u64,
    etag: Option<&str>,
    allow_loopback: bool,
) -> Result<reqwest::Response> {
    let mut url = ticket.url.clone();
    let mut headers = ticket.headers.clone();
    headers.insert(
        "range",
        HeaderValue::from_str(&format!("bytes={start}-{end}"))
            .map_err(|_| Error::Protocol("invalid range".into()))?,
    );
    headers.insert("accept-encoding", HeaderValue::from_static("identity"));
    if let Some(etag) = etag {
        headers.insert(
            "if-range",
            HeaderValue::from_str(etag).map_err(|_| Error::Protocol("invalid ETag".into()))?,
        );
    }
    for _ in 0..6 {
        let response = client
            .get(url.clone())
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| log_network_error("cdn_range_send", &e))?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let next = text_header(response.headers(), "location")?
            .and_then(|s| url.join(s).ok())
            .ok_or_else(|| Error::Protocol("invalid CDN redirect".into()))?;
        validate_url(&next, allow_loopback)?;
        if url.scheme() == "https" && next.scheme() != "https" {
            return Err(Error::Protocol("HTTPS downgrade".into()));
        }
        redirect_headers(&mut headers, &url, &next);
        url = next;
    }
    Err(Error::Protocol("too many CDN redirects".into()))
}
async fn range(
    client: &Client,
    ticket: &Ticket,
    start: u64,
    end: u64,
    expected_etag: Option<String>,
    expected_crc: Option<String>,
    base_view: Option<TaskView>,
    emit: &impl Fn(TaskView),
    allow_loopback: bool,
) -> Result<RangeBody> {
    let mut response = request(
        client,
        ticket,
        start,
        end,
        expected_etag.as_deref(),
        allow_loopback,
    )
    .await?;
    let status = response.status().as_u16();
    if status == 206 {
        let expected = format!("bytes {start}-{end}/{}", ticket.identity.size);
        if text_header(response.headers(), "content-range")? != Some(expected.as_str()) {
            return Err(Error::Protocol("incorrect Content-Range".into()));
        }
    } else if !(status == 200 && start == 0 && end + 1 == ticket.identity.size) {
        return Err(if status == 200 {
            Error::Protocol("CDN ignored Range".into())
        } else {
            Error::Http(status)
        });
    }
    let expected = (end - start + 1) as usize;
    let headers = response.headers();
    if text_header(headers, "content-encoding")?
        .is_some_and(|e| !e.is_empty() && !e.eq_ignore_ascii_case("identity"))
        || headers.contains_key("transfer-encoding")
    {
        return Err(Error::Protocol(
            "encoded response cannot be used for ranges".into(),
        ));
    }
    if text_header(headers, "content-length")?.is_some_and(|s| s != expected.to_string()) {
        return Err(Error::Protocol("incorrect Content-Length".into()));
    }
    let etag = text_header(headers, "etag")?
        .filter(|s| !s.starts_with("W/"))
        .map(str::to_owned);
    if let (Some(old), Some(new)) = (&expected_etag, &etag) {
        if old != new {
            return Err(Error::Integrity("ETag changed".into()));
        }
    }
    // Every response needs the whole-object checksum. Web API MD5 is never substituted.
    let crc = text_header(headers, "x-oss-hash-crc64ecma")?
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| Error::Protocol("missing or invalid CDN CRC64".into()))?
        .to_string();
    if expected_crc.as_ref().is_some_and(|old| old != &crc) {
        return Err(Error::Integrity("CRC64 version changed".into()));
    }
    let mut body = Vec::with_capacity(expected);
    while let Some(block) = response
        .chunk()
        .await
        .map_err(|e| log_network_error("cdn_range_body", &e))?
    {
        if body.len() + block.len() > expected {
            return Err(Error::Protocol("response exceeds requested range".into()));
        }
        body.extend_from_slice(&block);
        if let Some(base) = &base_view {
            let mut view = base.clone();
            view.received_bytes += body.len() as u64;
            emit(view);
        }
    }
    if body.len() != expected {
        return Err(Error::Protocol("short range body".into()));
    }
    Ok((body, etag.or(expected_etag), crc))
}

fn check_version(
    current_etag: &Option<String>,
    current_crc: &Option<String>,
    next_etag: &Option<String>,
    next_crc: &str,
) -> Result<()> {
    if matches!((current_etag.as_ref(), next_etag.as_ref()), (Some(old), Some(new)) if old != new) {
        return Err(Error::Integrity("ETag changed".into()));
    }
    if current_crc.as_deref().is_some_and(|old| old != next_crc) {
        return Err(Error::Integrity("CRC64 version changed".into()));
    }
    Ok(())
}

async fn prefix(file: File, r: &Record, cancel: &CancellationToken) -> Result<(File, Sha256)> {
    let committed = r.committed;
    let expected_sha = r.prefix_sha256.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let mut file = file;
        if file.metadata()?.len() < committed {
            return Err(Error::Integrity("data is shorter than checkpoint".into()));
        }
        file.seek(SeekFrom::Start(0))?;
        let mut hash = Sha256::new();
        let mut left = committed;
        let mut buffer = vec![0; CHUNK as usize];
        while left > 0 {
            check(&cancel)?;
            let n = file.read(&mut buffer[..left.min(CHUNK) as usize])?;
            if n == 0 {
                return Err(Error::Integrity("checkpoint data truncated".into()));
            }
            hash.update(&buffer[..n]);
            left -= n as u64;
        }
        if hex::encode(hash.clone().finalize()) != expected_sha {
            return Err(Error::Integrity("checkpoint prefix SHA256 mismatch".into()));
        }
        // Only a validated, owned checkpoint permits removal of an uncommitted tail.
        file.set_len(committed)?;
        file.sync_all()?;
        file.seek(SeekFrom::Start(committed))?;
        Ok((file, hash))
    })
    .await
    .map_err(|_| Error::Storage)?
}

async fn hash_file(
    mut file: File,
    r: &Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<(File, Receipt)> {
    let size = r
        .identity
        .as_ref()
        .ok_or_else(|| Error::Integrity("missing identity".into()))?
        .size;
    let mut sha = Sha256::new();
    let mut crc = Crc64::default();
    let mut count = 0u64;
    file = tokio::task::spawn_blocking(move || -> Result<File> {
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    })
    .await
    .map_err(|_| Error::Storage)??;

    loop {
        check(cancel)?;
        let cancel_step = cancel.clone();
        let (returned_file, returned_sha, returned_crc, read_bytes) =
            tokio::task::spawn_blocking(move || -> Result<(File, Sha256, Crc64, u64)> {
                let mut file = file;
                let mut sha = sha;
                let mut crc = crc;
                let mut buffer = vec![0; CHUNK as usize];
                let mut step_bytes = 0u64;
                // Process up to 4 MiB per blocking hop to minimize scheduling overhead while
                // keeping cancellation and verification progress responsive.
                for _ in 0..4 {
                    check(&cancel_step)?;
                    let n = file.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    sha.update(&buffer[..n]);
                    crc.update(&buffer[..n]);
                    step_bytes += n as u64;
                }
                Ok((file, sha, crc, step_bytes))
            })
            .await
            .map_err(|_| Error::Storage)??;
        file = returned_file;
        sha = returned_sha;
        crc = returned_crc;
        if read_bytes == 0 {
            break;
        }
        count += read_bytes;
        if count > size {
            return Err(Error::Integrity("file grew during verification".into()));
        }
        let mut view = TaskView::from(r);
        view.phase = Phase::Verifying;
        view.verification_bytes = count;
        emit(view);
    }
    check(cancel)?;
    let (file, file_len) = tokio::task::spawn_blocking(move || -> Result<(File, u64)> {
        let len = file.metadata()?.len();
        Ok((file, len))
    })
    .await
    .map_err(|_| Error::Storage)??;
    if count != size || file_len != size {
        return Err(Error::Integrity("size mismatch".into()));
    }
    let receipt = Receipt {
        sha256: hex::encode(sha.finalize()),
        crc64: crc.value().to_string(),
        bytes: size,
    };
    if receipt.sha256 != r.prefix_sha256 || (size > 0 && r.crc64.as_ref() != Some(&receipt.crc64)) {
        return Err(Error::Integrity("content checksum mismatch".into()));
    }
    Ok((file, receipt))
}

/// Whether both paths are the same regular file. A missing path is never the same file (it is
/// not a storage failure, which would stop a whole group).
fn same_file(a: &std::path::Path, b: &std::path::Path) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = |p: &std::path::Path| match fs::symlink_metadata(p) {
            Ok(m) => Ok(Some(m)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::from(e)),
        };
        let (Some(a), Some(b)) = (meta(a)?, meta(b)?) else {
            return Ok(false);
        };
        Ok(a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        Err(Error::Storage)
    }
}
/// Moves data left in an external ledger next to the outputs, so that it can be published.
async fn settle_data(store: &Store, r: &Record, cancel: &CancellationToken) -> Result<()> {
    let Some((from, to)) = store.stranded_data(&r.id)? else {
        return Ok(());
    };
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        storage::relocate_data(&from, &to, || cancel.is_cancelled())
    })
    .await
    .map_err(|_| Error::Storage)?
}
async fn finish(
    store: &Store,
    r: &mut Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    let target = store.output_path(r)?;
    settle_data(store, r, cancel).await?;
    let data = store.data_path(&r.id);
    let exists = storage::regular(&target)?;
    let has_data = storage::regular(&data)?;
    if exists && has_data && !same_file(&data, &target)? {
        return Err(Error::Conflict(
            "target already exists and is not this task's publication".into(),
        ));
    }
    if r.status == Status::Completed && !exists {
        return Err(Error::Integrity("completed target is missing".into()));
    }
    // The data is dropped once published, so a file already in place is checked by content.
    let file = if exists && !has_data {
        storage::open_published(&target)?
    } else {
        storage::open_data(&data)?
    };
    let (_file, receipt) = hash_file(file, r, cancel, emit).await?;
    if r.receipt.as_ref() != Some(&receipt) {
        return Err(Error::Integrity("publication receipt mismatch".into()));
    }
    publish(store, r, cancel, emit, exists).await
}
async fn publish(
    store: &Store,
    r: &mut Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
    exists: bool,
) -> Result<()> {
    check(cancel)?;
    let target = store.output_path(r)?;
    let data = store.data_path(&r.id);
    tokio::task::spawn_blocking(move || -> Result<()> {
        if !exists {
            fs::hard_link(&data, &target).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::Conflict("target already exists".into())
                } else {
                    Error::from(e)
                }
            })?;
        }
        storage::sync_dir(target.parent().ok_or(Error::Storage)?)
    })
    .await
    .map_err(|_| Error::Storage)??;
    let mut next = r.clone();
    next.status = Status::Completed;
    next.phase = Phase::Publishing;
    next.error = None;
    // The published link and its ledger are durable now; only then is the other link dropped.
    let id = r.id.clone();
    store.save_async(&next).await?;
    if let Err(error) = store.remove_data(&id) {
        tracing::warn!(%id, %error, "download data left behind; retried at the next start");
    }
    *r = next;
    emit(TaskView::from(&*r));
    Ok(())
}

/// Startup check of a completed publication without rereading it: the published file must exist
/// with the receipt's length, and be this task's inode if its download data was not removed yet.
/// A change that keeps the length is only found by `verify_completed`.
pub fn quick_check(store: &Store, r: &Record) -> Result<()> {
    let receipt = r
        .receipt
        .as_ref()
        .ok_or_else(|| Error::Integrity("missing publication receipt".into()))?;
    // Report a deleted group directory as a missing file, not as a storage I/O failure.
    if store.group_output_missing(r)? {
        return Err(Error::Integrity(storage::GROUP_OUTPUT_MISSING.into()));
    }
    let target = store.output_path(r)?;
    let data = store.data_path(&r.id);
    if !storage::regular(&target)? {
        return Err(Error::Integrity("completed target is missing".into()));
    }
    if storage::regular(&data)? && !same_file(&data, &target)? {
        return Err(Error::Conflict(
            "target already exists and is not this task's publication".into(),
        ));
    }
    if fs::symlink_metadata(&target)?.len() != receipt.bytes {
        return Err(Error::Integrity(
            "completed target length differs from its receipt".into(),
        ));
    }
    Ok(())
}
/// Full re-verification of a completed publication: `quick_check`, then rehashing the file
/// against the receipt. Writes nothing and reports no progress views.
pub async fn verify_completed(store: &Store, r: &Record, cancel: &CancellationToken) -> Result<()> {
    quick_check(store, r)?;
    let file = storage::open_published(&store.output_path(r)?)?;
    let (_file, receipt) = hash_file(file, r, cancel, &|_| {}).await?;
    if r.receipt.as_ref() != Some(&receipt) {
        return Err(Error::Integrity("publication receipt mismatch".into()));
    }
    Ok(())
}
/// A `quick_check` failure meaning a file is gone (rather than replaced or unreadable).
pub fn is_missing(error: &Error) -> bool {
    matches!(error, Error::Integrity(reason)
        if reason == "checkpoint data is missing"
            || reason == "completed target is missing"
            || reason == storage::GROUP_OUTPUT_MISSING)
}
/// A publication failure meaning this task's own local bytes no longer match its receipt
/// (edited in place, truncated, or deleted), so they can only be downloaded again. A target
/// that is someone else's file is a conflict instead and is never touched.
pub fn is_local_damage(error: &Error) -> bool {
    matches!(error, Error::Integrity(reason) if matches!(reason.as_str(),
        "content checksum mismatch"
            | "size mismatch"
            | "file grew during verification"
            | "publication receipt mismatch"
            | "checkpoint data is missing"))
}
/// Discards damaged local bytes so an explicit retry downloads the file again: the published
/// file is removed only while it is still this task's data inode (once the data was dropped,
/// a changed file is a conflict and is left for the user), then the data, and only then
/// is the checkpoint reset (a crash in between repeats the same steps). The identity, ETag and
/// CRC64 stay pinned, so the new copy must be the same remote version.
pub async fn discard_damaged(
    store: &Store,
    r: &mut Record,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    let target = store.output_path(r)?;
    let data = store.data_path(&r.id);
    tokio::task::spawn_blocking(move || -> Result<()> {
        let has_data = storage::regular(&data)?;
        if storage::regular(&target)? {
            if !(has_data && same_file(&data, &target)?) {
                return Err(Error::Conflict(
                    "target already exists and is not this task's publication".into(),
                ));
            }
            fs::remove_file(&target)?;
            storage::sync_dir(target.parent().ok_or(Error::Storage)?)?;
        }
        if has_data {
            fs::remove_file(&data)?;
            storage::sync_dir(data.parent().ok_or(Error::Storage)?)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| Error::Storage)??;
    let mut next = r.clone();
    next.receipt = None;
    next.committed = 0;
    next.prefix_sha256 = hex::encode(Sha256::digest([]));
    next.phase = Phase::Resolving;
    next.error = None;
    persist_async(store, r, next, emit).await
}
pub async fn recover_publication(
    store: &Store,
    r: &mut Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    if r.receipt.is_none() {
        return Err(Error::Integrity("missing publication receipt".into()));
    }
    finish(store, r, cancel, emit).await
}
pub async fn run(
    store: &Store,
    api: &QuarkApi,
    r: &mut Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    run_with_workers(store, api, r, cancel, emit, 1).await
}
pub async fn run_with_workers(
    store: &Store,
    api: &QuarkApi,
    r: &mut Record,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
    workers: usize,
) -> Result<()> {
    if r.receipt.is_some() {
        return finish(store, r, cancel, emit).await;
    }
    let prepared = prepare(store, api, r, &[], cancel, emit).await?;
    let file = download(store, api, r, prepared, cancel, emit, workers).await?;
    verify_and_publish(store, r, file, cancel, emit).await
}

/// A resolved download ticket plus the validated, owned checkpoint. It lives only in memory:
/// signed URLs and CDN headers never reach a checkpoint.
pub struct Prepared {
    ticket: Ticket,
    file: File,
    sha: Sha256,
    resolved_at: std::time::Instant,
}
/// A prefetched ticket older than this is re-resolved before the first byte is requested.
const TICKET_REUSE: Duration = Duration::from_secs(600);
/// Unsynced bytes allowed between durable checkpoints (each costs data + JSON + dir fsyncs).
const CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// Network-light preparation that may run ahead of the byte-transfer slot: resolve the ticket,
/// pin the identity and re-verify the durable prefix. The status is left untouched (`pending`)
/// because no bytes are flowing yet.
pub async fn prepare(
    store: &Store,
    api: &QuarkApi,
    r: &mut Record,
    mates: &[super::model::SourceRef],
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<Prepared> {
    let mut next = r.clone();
    next.phase = Phase::Resolving;
    next.error = None;
    persist_async(store, r, next, emit).await?;
    let ticket = api.resolve_source_batch(&r.source, mates, cancel).await?;
    let resolved_at = ticket.issued;
    if r.identity
        .as_ref()
        .is_some_and(|old| old != &ticket.identity)
    {
        return Err(Error::Integrity("resolved file identity changed".into()));
    }
    let mut next = r.clone();
    if !r.source.remote_id.is_empty() && r.source.remote_id != ticket.identity.remote_id {
        return Err(Error::Integrity("resolved remote ID changed".into()));
    }
    next.source.remote_id = ticket.identity.remote_id.clone();
    next.identity = Some(ticket.identity.clone());
    next.validate(&next.source.credential_ref)?;
    let target = store.output_path(&next)?;
    if storage::regular(&target)? {
        return Err(Error::Conflict("target already exists".into()));
    }
    persist_async(store, r, next, emit).await?;
    settle_data(store, r, cancel).await?;
    let data = store.data_path(&r.id);
    let file = if storage::regular(&data)? {
        storage::open_data(&data)?
    } else if r.committed == 0 {
        store.create_data(&r.id)?
    } else {
        return Err(Error::Integrity("committed data is missing".into()));
    };
    let (file, sha) = prefix(file, r, cancel).await?;
    Ok(Prepared {
        ticket,
        file,
        sha,
        resolved_at,
    })
}

/// The part that needs the account's byte-transfer slot. Returns the data file once every byte
/// is durably committed; verification and publication do not need the slot.
pub async fn download(
    store: &Store,
    api: &QuarkApi,
    r: &mut Record,
    prepared: Prepared,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
    workers: usize,
) -> Result<File> {
    if !(1..=super::manager::MAX_RANGE_WORKERS).contains(&workers) {
        return Err(Error::Invalid(
            "range workers must be between 1 and 5".into(),
        ));
    }
    let Prepared {
        mut ticket,
        file,
        mut sha,
        resolved_at,
    } = prepared;
    phase(store, r, Phase::Downloading, emit).await?;
    if r.committed < ticket.identity.size && resolved_at.elapsed() > TICKET_REUSE {
        // The ticket waited behind other files for a long time; refresh it up front instead of
        // spending a CDN round trip on a probably expired signature.
        ticket = api.resolve_source_fresh(&r.source, cancel).await?;
        if r.identity.as_ref() != Some(&ticket.identity) {
            return Err(Error::Integrity("refreshed identity changed".into()));
        }
    }
    let client = cdn_client()?;
    let task_json_path = store.task_dir(&r.id).join("task.json");
    let mut refreshes = 0;
    // `r` advances with every written batch; `durable` is the last fsynced checkpoint. Any exit
    // between checkpoints restores `durable`, so unsynced bytes are never acknowledged (resume
    // truncates the unconfirmed tail after re-verifying the prefix, as before).
    let mut durable = r.clone();
    let mut last_sync = std::time::Instant::now();
    let mut file = Some(file);
    let outcome: Result<()> = async {
    while r.committed < ticket.identity.size {
        check(cancel)?;
        let mut needs_refresh = false;
        {
            // Bounded sliding window: keep up to `workers` Range requests in flight and commit
            // strictly in order as the head completes, coalescing already-ready consecutive chunks.
            let mut pending = FuturesOrdered::new();
            let mut next_start = r.committed;

            let push_next =
                |pending: &mut FuturesOrdered<_>, next_start: &mut u64, record: &Record| {
                    while pending.len() < workers && *next_start < ticket.identity.size {
                        let start = *next_start;
                        let end = start
                            + CHUNK
                                .min(ticket.range_size)
                                .min(ticket.identity.size - start)
                            - 1;
                        let base_view = (workers == 1).then(|| TaskView::from(record));
                        pending.push_back(range(
                            client,
                            &ticket,
                            start,
                            end,
                            record.etag.clone(),
                            record.crc64.clone(),
                            base_view,
                            emit,
                            cfg!(test),
                        ));
                        *next_start = end + 1;
                    }
                };

            push_next(&mut pending, &mut next_start, r);

            while !pending.is_empty() {
                check(cancel)?;
                let head = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    result = tokio::time::timeout(Duration::from_secs(45), pending.next()) => {
                        match result {
                            Ok(Some(item)) => item,
                            Ok(None) => break,
                            Err(_) => return Err(Error::Network),
                        }
                    }
                };
                let first = match head {
                    Err(Error::Http(401 | 403)) if refreshes < 2 => {
                        needs_refresh = true;
                        break;
                    }
                    other => other?,
                };

                let mut batch = Vec::with_capacity(workers);
                let mut candidate_etag = r.etag.clone();
                let mut candidate_crc = r.crc64.clone();
                check_version(&candidate_etag, &candidate_crc, &first.1, &first.2)?;
                if candidate_etag.is_none() {
                    candidate_etag = first.1.clone();
                }
                if candidate_crc.is_none() {
                    candidate_crc = Some(first.2.clone());
                }
                batch.push(first);

                // Drain consecutive head ranges: when pinning the initial version at offset 0,
                // verify all initial parallel responses agree before committing byte 0; thereafter
                // drain only already-ready consecutive chunks without blocking on slow tail ranges.
                let mut deferred_error: Option<Error> = None;
                let pinning_initial = r.committed == 0 && workers > 1;
                while batch.len() < workers && !pending.is_empty() {
                    let next_item = if pinning_initial {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(Error::Cancelled),
                            result = tokio::time::timeout(Duration::from_secs(45), pending.next()) => {
                                match result {
                                    Ok(item) => item,
                                    Err(_) => return Err(Error::Network),
                                }
                            }
                        }
                    } else {
                        match pending.next().now_or_never() {
                            Some(item) => item,
                            None => break,
                        }
                    };
                    match next_item {
                        Some(Ok(chunk)) => {
                            if let Err(e) =
                                check_version(&candidate_etag, &candidate_crc, &chunk.1, &chunk.2)
                            {
                                if pinning_initial {
                                    return Err(e);
                                }
                                deferred_error = Some(e);
                                break;
                            }
                            if candidate_etag.is_none() {
                                candidate_etag = chunk.1.clone();
                            }
                            batch.push(chunk);
                        }
                        Some(Err(e)) => {
                            if pinning_initial {
                                if matches!(e, Error::Http(401 | 403)) && refreshes < 2 {
                                    needs_refresh = true;
                                    break;
                                }
                                return Err(e);
                            }
                            deferred_error = Some(e);
                            break;
                        }
                        None => break,
                    }
                }
                if needs_refresh {
                    break;
                }

                // Keep the network pipeline saturated while blocking disk I/O commits this batch.
                if deferred_error.is_none() {
                    let mut preview_record = r.clone();
                    preview_record.etag = candidate_etag.clone();
                    preview_record.crc64 = candidate_crc.clone();
                    push_next(&mut pending, &mut next_start, &preview_record);
                }

                check(cancel)?;
                let batch_bytes: u64 = batch.iter().map(|(body, _, _)| body.len() as u64).sum();
                let after = r.committed + batch_bytes;
                // fsync + checkpoint the first batch (pins the version), then at most every
                // CHECKPOINT_BYTES / CHECKPOINT_INTERVAL, and always at the end of the file.
                let sync_now = durable.committed == 0
                    || after >= ticket.identity.size
                    || after - durable.committed >= CHECKPOINT_BYTES
                    || last_sync.elapsed() >= CHECKPOINT_INTERVAL;
                let fail_save = sync_now && store.take_fail_save();
                let mut next = r.clone();
                let commit_path = task_json_path.clone();
                let owned = file.take().ok_or(Error::Storage)?;
                let running = sha.clone();
                let (returned_file, returned_sha, committed_record) =
                    tokio::task::spawn_blocking(move || -> Result<(File, Sha256, Record)> {
                        let mut file = owned;
                        let mut sha = running;
                        for (body, _, _) in &batch {
                            file.write_all(body)?;
                            sha.update(body);
                        }
                        next.committed += batch_bytes;
                        next.prefix_sha256 = hex::encode(sha.clone().finalize());
                        next.etag = candidate_etag.or(next.etag);
                        next.crc64 = candidate_crc;
                        if sync_now {
                            file.sync_all()?;
                            if fail_save {
                                return Err(Error::Storage);
                            }
                            storage::atomic_json(&commit_path, &next)?;
                        }
                        Ok((file, sha, next))
                    })
                    .await
                    .map_err(|_| Error::Storage)??;

                file = Some(returned_file);
                sha = returned_sha;
                *r = committed_record;
                if sync_now {
                    durable = r.clone();
                    last_sync = std::time::Instant::now();
                }
                emit(TaskView::from(&*r));

                if let Some(err) = deferred_error {
                    if matches!(err, Error::Http(401 | 403)) && refreshes < 2 {
                        needs_refresh = true;
                        break;
                    }
                    return Err(err);
                }
            }
        }

        if needs_refresh {
            refreshes += 1;
            ticket = api.resolve_source_fresh(&r.source, cancel).await?;
            if r.identity.as_ref() != Some(&ticket.identity) {
                return Err(Error::Integrity("refreshed identity changed".into()));
            }
        }
    }
    check(cancel)
    }
    .await;
    if let Err(error) = outcome {
        *r = durable;
        return Err(error);
    }
    debug_assert_eq!(r.committed, durable.committed);
    file.ok_or(Error::Storage)
}

/// Full local reread (SHA256 + CRC64), durable receipt, then no-overwrite publication.
pub async fn verify_and_publish(
    store: &Store,
    r: &mut Record,
    file: File,
    cancel: &CancellationToken,
    emit: &impl Fn(TaskView),
) -> Result<()> {
    check(cancel)?;
    phase(store, r, Phase::Verifying, emit).await?;
    let (_file, receipt) = hash_file(file, r, cancel, emit).await?;
    let mut next = r.clone();
    next.receipt = Some(receipt);
    next.phase = Phase::Publishing;
    // This is the authoritative evidence. A lost event or process death cannot lose it.
    persist_async(store, r, next, emit).await?;
    check(cancel)?;
    publish(store, r, cancel, emit, false).await
}
