//! Docker accounting (Spike 2) + the Engine API transport.
//!
//! Accounting talks to the Docker Engine API with two GET requests —
//! `/version` and `/system/df` — and turns the response into a
//! [`DockerReport`] with per-type totals, Docker's own reclaimable
//! estimates, top items by size, and safety labels following the MVP
//! rules. The accounting surface stays read-only; the only mutating
//! calls in the crate are the four Phase 3 reclaim requests issued by
//! `docker_reclaim` through [`http_request`] (crate-private), each
//! re-proved immediately before it runs. See
//! `docs/v0.2/phase-3-design.md`.
//!
//! Transport choice: raw synchronous HTTP/1.1 over the unix socket /
//! Windows named pipe / TCP, instead of the `bollard` crate. Bollard
//! 0.22.0 (Apache-2.0) was evaluated: it pulls ~70 crates and an async
//! runtime (tokio + hyper) into the core for what is, in v0.1, two GET
//! requests. The raw client adds zero dependencies (serde_json was
//! already in the tree), keeps the core synchronous for CLI and GUI, and
//! is trivially testable against a mock socket. Revisit bollard in v0.2
//! if prune actions / streaming endpoints make the async machinery pay
//! for itself. See `docs/spike-2-docker-results.md`.
//!
//! Endpoint resolution, in Docker CLI precedence order: `DOCKER_HOST`
//! (`unix://`, `npipe://`, `tcp://`, `http://`), then the current
//! Docker context (`currentContext` in `~/.docker/config.json` →
//! `~/.docker/contexts/meta/*/meta.json` endpoint host — this is how
//! Docker Desktop on Windows points at
//! `npipe:////./pipe/dockerDesktopLinuxEngine`), then the platform
//! default (`unix:///var/run/docker.sock` /
//! `npipe:////./pipe/docker_engine`). TLS (`https://`) and `ssh://`
//! endpoints are reported as unsupported rather than silently
//! downgraded. Context reading is Phase 7 prep: unit-tested against
//! fixture files, not yet run against a real Docker Desktop install.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

/// Safety label, shared by all adapters (defined in `item`).
pub use crate::item::Verdict;

/// Docker's marker on volumes it created without a name (Engine 23 /
/// API 1.42+). Anonymous proof is this label **and** a lowercase
/// 64-hex name; either alone is not proof (a person can name a
/// volume with 64 hex characters, and pre-23 anonymous volumes have
/// no label — those stay Check-first, never deleted).
pub const ANONYMOUS_VOLUME_LABEL: &str = "com.docker.volume.anonymous";

/// Display labels come from the daemon (names/tags/descriptions):
/// strip control characters so a crafted label cannot inject
/// terminal escapes into CLI output.
pub(crate) fn clean_label(label: &str) -> String {
    label.chars().filter(|c| !c.is_control()).collect()
}

fn short_ref(reference: &str) -> String {
    let hex = reference.strip_prefix("sha256:").unwrap_or(reference);
    let short: String = hex.chars().take(12).collect();
    if reference.starts_with("sha256:") {
        format!("sha256:{short}…")
    } else if hex.chars().count() > 12 {
        format!("{short}…")
    } else {
        reference.to_string()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DaemonInfo {
    pub version: Option<String>,
    pub api_version: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
}

/// Totals for one Docker object type, mirroring `docker system df`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TypeTotals {
    pub total: u64,
    pub active: u64,
    pub size_bytes: u64,
    /// Docker's estimate of bytes a prune could free. Shared layers mean
    /// actual freed bytes can differ — see `DockerReport::caveats`.
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageItem {
    pub id: String,
    pub tags: Vec<String>,
    /// Meaningful `RepoDigests` references (`<none>@<none>` removed).
    /// A digest reference means the image is named by content even
    /// when it has no tag, so it is not dangling.
    pub repo_digests: Vec<String>,
    pub dangling: bool,
    pub created_unix: i64,
    pub size_bytes: u64,
    pub shared_bytes: u64,
    /// `size - shared`: bytes freed if only this image goes (estimate).
    pub unique_bytes: u64,
    /// Containers using this image. `None` = Docker did not report
    /// it (missing or negative): unknown, therefore Check-first.
    pub containers: Option<i64>,
    pub verdict: Verdict,
    pub reason: String,
}

impl ImageItem {
    /// Human label: tag(s), else digest reference(s), else a short
    /// unnamed-image id. Never the full hash alone when Docker gave
    /// the image a name a person can recognise.
    pub fn display_label(&self) -> String {
        let tags: Vec<&str> = self
            .tags
            .iter()
            .map(String::as_str)
            .filter(|t| !t.is_empty() && *t != "<none>:<none>" && *t != "<none>")
            .collect();
        if !tags.is_empty() {
            return clean_label(&tags.join(", "));
        }
        if !self.repo_digests.is_empty() {
            return clean_label(&self.repo_digests.join(", "));
        }
        format!("unnamed image {}", short_ref(&self.id))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerItem {
    pub id: String,
    pub names: Vec<String>,
    pub image: String,
    pub state: String,
    pub status: String,
    pub created_unix: i64,
    /// Writable-layer size (`SizeRw`); the reclaimable part.
    pub size_rw_bytes: u64,
    /// Total size incl. image layers (`SizeRootFs`), if reported.
    pub size_rootfs_bytes: Option<u64>,
    pub verdict: Verdict,
    pub reason: String,
}

impl ContainerItem {
    /// Human label: container name(s) with image and state, so a
    /// person approving deletion sees *which* container it is.
    pub fn display_label(&self) -> String {
        let name = if self.names.is_empty() {
            format!("container {}", short_ref(&self.id))
        } else {
            self.names.join(", ")
        };
        let mut detail = Vec::new();
        if !self.image.is_empty() {
            detail.push(self.image.clone());
        }
        if !self.state.is_empty() {
            detail.push(self.state.clone());
        }
        if detail.is_empty() {
            clean_label(&name)
        } else {
            clean_label(&format!("{name} ({})", detail.join(", ")))
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VolumeItem {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    /// Docker labels as reported (`Labels`); empty when absent/null.
    pub labels: BTreeMap<String, String>,
    /// `com.docker.volume.anonymous` label present.
    pub anonymous_label: bool,
    /// Proven anonymous: anonymous label **and** lowercase 64-hex
    /// name. Anything else is treated as named saved data.
    pub anonymous: bool,
    /// `None` when Docker reports usage as unknown (-1/missing).
    pub size_bytes: Option<u64>,
    /// Containers referencing the volume. `None` = not reported
    /// (missing `UsageData`/`RefCount`, or negative): unknown,
    /// therefore Check-first.
    pub ref_count: Option<i64>,
    pub verdict: Verdict,
    pub reason: String,
}

impl VolumeItem {
    pub fn display_label(&self) -> String {
        if self.anonymous {
            format!("unnamed saved data {}", short_ref(&self.name))
        } else {
            clean_label(&self.name)
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildCacheItem {
    pub id: String,
    pub cache_type: String,
    pub description: String,
    /// Parent record ids (`Parents`, or deprecated `Parent`).
    pub parents: Vec<String>,
    /// `None` = Docker did not report `InUse`: unknown, Check-first.
    pub in_use: Option<bool>,
    /// `None` = Docker did not report `Shared`: unknown, Check-first.
    pub shared: Option<bool>,
    pub size_bytes: u64,
    pub created_at: Option<String>,
    pub last_used_at: Option<String>,
    pub usage_count: u64,
    pub verdict: Verdict,
    pub reason: String,
}

impl BuildCacheItem {
    pub fn display_label(&self) -> String {
        let description = self.description.trim();
        clean_label(&if description.is_empty() {
            format!(
                "build leftover {} ({})",
                short_ref(&self.id),
                self.cache_type
            )
        } else {
            format!(
                "{description} ({}, {})",
                self.cache_type,
                short_ref(&self.id)
            )
        })
    }

    /// `exec.cachemount` records are saved build cache folders
    /// (`RUN --mount=type=cache`): deleting one can mean the next
    /// build re-downloads/rebuilds what it held. Plain output must
    /// say so, not call it a generic leftover.
    pub fn is_cache_mount(&self) -> bool {
        self.cache_type == "exec.cachemount"
    }
}

/// The contract shared by CLI `--json` output and, later, the GUI.
#[derive(Debug, Clone, Serialize)]
pub struct DockerReport {
    /// Endpoint the data came from, e.g. `unix:///var/run/docker.sock`.
    pub endpoint: String,
    pub daemon: DaemonInfo,
    pub images: TypeTotals,
    pub containers: TypeTotals,
    pub volumes: TypeTotals,
    pub build_cache: TypeTotals,
    /// Largest first, truncated to the requested top-N.
    pub top_images: Vec<ImageItem>,
    pub top_containers: Vec<ContainerItem>,
    pub top_volumes: Vec<VolumeItem>,
    pub top_build_cache: Vec<BuildCacheItem>,
    pub caveats: Vec<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug)]
pub enum DockerError {
    /// Daemon could not be reached at all (socket missing, refused, …).
    Unreachable {
        endpoint: String,
        source: io::Error,
    },
    /// `DOCKER_HOST` scheme we deliberately do not speak (https/ssh).
    UnsupportedEndpoint(String),
    /// Daemon answered with a non-200 status.
    Http {
        endpoint: String,
        status: u16,
        body: String,
    },
    /// Response was not the JSON shape the Engine API documents.
    Parse {
        endpoint: String,
        message: String,
    },
    Io {
        endpoint: String,
        source: io::Error,
    },
}

impl fmt::Display for DockerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DockerError::Unreachable { endpoint, source } => write!(
                f,
                "Docker not reachable at {endpoint} ({source}). \
                 Is Docker Desktop / the Docker daemon running?"
            ),
            DockerError::UnsupportedEndpoint(value) => write!(
                f,
                "unsupported DOCKER_HOST {value:?}: Tidyard speaks unix://, \
                 npipe:// and tcp:// (no TLS/ssh yet)"
            ),
            DockerError::Http {
                endpoint,
                status,
                body,
            } => {
                write!(f, "Docker at {endpoint} answered HTTP {status}: {body}")
            }
            DockerError::Parse { endpoint, message } => {
                write!(
                    f,
                    "could not parse Docker response from {endpoint}: {message}"
                )
            }
            DockerError::Io { endpoint, source } => {
                write!(f, "I/O error talking to Docker at {endpoint}: {source}")
            }
        }
    }
}

impl std::error::Error for DockerError {}

/// Where the daemon lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerEndpoint {
    Unix(String),
    NamedPipe(String),
    Tcp(String),
}

impl DockerEndpoint {
    /// Human/JSON label, e.g. `unix:///var/run/docker.sock`.
    pub fn label(&self) -> String {
        match self {
            DockerEndpoint::Unix(path) => format!("unix://{path}"),
            DockerEndpoint::NamedPipe(path) => format!("npipe://{path}"),
            DockerEndpoint::Tcp(addr) => format!("tcp://{addr}"),
        }
    }

    /// Resolve from a `DOCKER_HOST` value (`None` = platform default).
    pub fn from_docker_host(value: Option<&str>) -> Result<Self, DockerError> {
        let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            return Ok(Self::platform_default());
        };
        if let Some(path) = value.strip_prefix("unix://") {
            Ok(DockerEndpoint::Unix(path.to_string()))
        } else if let Some(path) = value.strip_prefix("npipe://") {
            Ok(DockerEndpoint::NamedPipe(path.to_string()))
        } else if let Some(addr) = value
            .strip_prefix("tcp://")
            .or_else(|| value.strip_prefix("http://"))
        {
            Ok(DockerEndpoint::Tcp(addr.trim_end_matches('/').to_string()))
        } else {
            Err(DockerError::UnsupportedEndpoint(value.to_string()))
        }
    }

    pub fn platform_default() -> Self {
        #[cfg(windows)]
        {
            DockerEndpoint::NamedPipe("//./pipe/docker_engine".to_string())
        }
        #[cfg(not(windows))]
        {
            DockerEndpoint::Unix("/var/run/docker.sock".to_string())
        }
    }

    /// Resolve from the process environment: `DOCKER_HOST`, else the
    /// current Docker context, else the platform default.
    pub fn from_env() -> Result<Self, DockerError> {
        if let Ok(host) = std::env::var("DOCKER_HOST") {
            if !host.trim().is_empty() {
                return Self::from_docker_host(Some(&host));
            }
        }
        if let Some(host) = current_context_host(&docker_config_dir()) {
            return Self::from_docker_host(Some(&host));
        }
        Ok(Self::platform_default())
    }
}

/// `$DOCKER_CONFIG` or `~/.docker` — where the Docker CLI keeps
/// `config.json` and context metadata.
fn docker_config_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("DOCKER_CONFIG").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(dir);
    }
    crate::config::home_dir()
        .map(|h| h.join(".docker"))
        .unwrap_or_else(|| std::path::PathBuf::from(".docker"))
}

/// Host of the current Docker context, if any. Reads
/// `<dir>/config.json` `currentContext`, then scans
/// `<dir>/contexts/meta/*/meta.json` for the entry whose `Name`
/// matches (the directory name is a hash of the context name; scanning
/// avoids reimplementing it) and returns its docker endpoint `Host`.
/// Any missing/malformed file ⇒ `None` (fall through to default) —
/// context metadata is a hint, never a hard failure. The built-in
/// `default` context has no meta entry and yields `None`.
fn current_context_host(dir: &std::path::Path) -> Option<String> {
    let config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).ok()?).ok()?;
    let current = config.get("currentContext")?.as_str()?;
    if current.is_empty() || current == "default" {
        return None;
    }
    let meta_root = dir.join("contexts").join("meta");
    for entry in std::fs::read_dir(&meta_root).ok()?.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("meta.json")) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if meta.get("Name").and_then(|n| n.as_str()) == Some(current) {
            return meta
                .get("Endpoints")?
                .get("docker")?
                .get("Host")?
                .as_str()
                .map(str::to_string);
        }
    }
    None
}

/// Fetch a report from the daemon named by `DOCKER_HOST` / context / default.
pub fn docker_report(top_n: usize) -> Result<DockerReport, DockerError> {
    let endpoint = DockerEndpoint::from_env()?;
    docker_report_at(&endpoint, top_n)
}

/// Fetch a report from a specific endpoint. Read-only: two GETs.
pub fn docker_report_at(
    endpoint: &DockerEndpoint,
    top_n: usize,
) -> Result<DockerReport, DockerError> {
    let started = Instant::now();
    let version = http_get(endpoint, "/version")?;
    let df = http_get(endpoint, "/system/df")?;
    let mut report =
        report_from_json(&version, &df, top_n).map_err(|message| DockerError::Parse {
            endpoint: endpoint.label(),
            message,
        })?;
    report.endpoint = endpoint.label();
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// Fresh full `/system/df` as a report (untruncated item lists), for
/// Phase 3 re-proof immediately before a mutating call. Read-only:
/// one GET. `endpoint`/`elapsed_ms` are filled like
/// [`docker_report_at`]; daemon info is left empty (no `/version`
/// call — re-proof needs object state, not daemon identity).
pub(crate) fn system_df_report(endpoint: &DockerEndpoint) -> Result<DockerReport, DockerError> {
    let started = Instant::now();
    let df = http_get(endpoint, "/system/df")?;
    let mut report =
        report_from_json("{}", &df, usize::MAX).map_err(|message| DockerError::Parse {
            endpoint: endpoint.label(),
            message,
        })?;
    report.endpoint = endpoint.label();
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Transport: minimal synchronous HTTP/1.1. GET for accounting/re-proof;
// the four Phase 3 mutating calls go through `http_request` below.
// ---------------------------------------------------------------------------

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

fn connect(endpoint: &DockerEndpoint) -> Result<Box<dyn ReadWrite>, DockerError> {
    let label = endpoint.label();
    let unreachable = |source: io::Error| DockerError::Unreachable {
        endpoint: label.clone(),
        source,
    };
    match endpoint {
        DockerEndpoint::Unix(path) => {
            #[cfg(unix)]
            {
                let stream = std::os::unix::net::UnixStream::connect(path).map_err(unreachable)?;
                // /system/df can take a while on a big daemon; be patient
                // reading, but never hang forever.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                Ok(Box::new(stream))
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                Err(unreachable(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "unix sockets are not available on this platform",
                )))
            }
        }
        DockerEndpoint::NamedPipe(path) => {
            #[cfg(windows)]
            {
                // A named pipe can be opened like a file on Windows.
                // Docker Desktop serves //./pipe/docker_engine.
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .map_err(unreachable)?;
                Ok(Box::new(file))
            }
            #[cfg(not(windows))]
            {
                let _ = path;
                Err(unreachable(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "named pipes are only available on Windows",
                )))
            }
        }
        DockerEndpoint::Tcp(addr) => {
            let stream = std::net::TcpStream::connect(addr).map_err(unreachable)?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
            Ok(Box::new(stream))
        }
    }
}

fn http_get(endpoint: &DockerEndpoint, path: &str) -> Result<String, DockerError> {
    let (status, body) = http_request(endpoint, "GET", path)?;
    if status == 200 {
        Ok(body)
    } else {
        Err(DockerError::Http {
            endpoint: endpoint.label(),
            status,
            body: error_message(&body),
        })
    }
}

/// One HTTP request, returning `(status, body)` for any status the
/// daemon answered with — callers of the mutating Phase 3 calls must
/// distinguish 200/204 (done), 404 (already gone) and 409 (in use)
/// themselves. Transport failures are `DockerError`. Crate-private:
/// the only mutating requests that exist are built in
/// `docker_reclaim`, never from user input.
pub(crate) fn http_request(
    endpoint: &DockerEndpoint,
    method: &str,
    path: &str,
) -> Result<(u16, String), DockerError> {
    // Windows named pipes have no read/write timeout on a plain File
    // handle, and a wedged Docker Desktop would hang Tidyard forever.
    // Run the exchange on a worker thread with a hard deadline. On
    // timeout the thread stays blocked on the pipe until the daemon
    // responds or the process exits — leaked, but bounded to one
    // thread per wedged call and never a hung UI/CLI. (Overlapped I/O
    // would avoid the leak; revisit if it ever bites in practice.)
    #[cfg(windows)]
    if let DockerEndpoint::NamedPipe(_) = endpoint {
        let endpoint = endpoint.clone();
        let method = method.to_string();
        let path = path.to_string();
        let label = endpoint.label();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(http_request_blocking(&endpoint, &method, &path));
        });
        return match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(result) => result,
            Err(_) => Err(DockerError::Io {
                endpoint: label,
                source: io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Docker named pipe did not respond within 120s                      (is Docker Desktop running/wedged?)",
                ),
            }),
        };
    }
    http_request_blocking(endpoint, method, path)
}

fn http_request_blocking(
    endpoint: &DockerEndpoint,
    method: &str,
    path: &str,
) -> Result<(u16, String), DockerError> {
    let label = endpoint.label();
    let mut stream = connect(endpoint)?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: docker\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|source| DockerError::Io {
            endpoint: label.clone(),
            source,
        })?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|source| DockerError::Io {
            endpoint: label.clone(),
            source,
        })?;
    parse_http_response(&raw).map_err(|message| DockerError::Parse {
        endpoint: label.clone(),
        message,
    })
}

/// Engine API errors are JSON like `{"message":"..."}`; surface the
/// message if present, else the raw body, truncated.
pub(crate) fn error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message")?.as_str().map(str::to_string))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

/// Parse a complete HTTP/1.1 response (status, headers, body) where the
/// body is framed by Content-Length, chunked encoding, or connection
/// close — the three shapes the Engine API / proxies produce.
fn parse_http_response(raw: &[u8]) -> Result<(u16, String), String> {
    let split = find_subslice(raw, b"\r\n\r\n").ok_or("no header terminator".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad status line {status_line:?}"))?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = value.parse().ok(),
                "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                _ => {}
            }
        }
    }
    let body = &raw[split + 4..];
    let decoded = if chunked {
        decode_chunked(body)?
    } else if let Some(len) = content_length {
        body[..len.min(body.len())].to_vec()
    } else {
        body.to_vec()
    };
    let text = String::from_utf8_lossy(&decoded).into_owned();
    Ok((status, text))
}

fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let line_end = find_subslice(rest, b"\r\n").ok_or("truncated chunk header".to_string())?;
        let size_str = String::from_utf8_lossy(&rest[..line_end]);
        let size = usize::from_str_radix(size_str.trim().split(';').next().unwrap_or(""), 16)
            .map_err(|_| format!("bad chunk size {size_str:?}"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size {
            return Err("truncated chunk body".to_string());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---------------------------------------------------------------------------
// Engine API wire shapes (only the fields accounting needs). All fields
// default so older/newer daemons degrade gracefully instead of failing.
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawVersion {
    version: Option<String>,
    api_version: Option<String>,
    os: Option<String>,
    arch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawSystemDf {
    layers_size: i64,
    images: Vec<RawImage>,
    containers: Vec<RawContainer>,
    volumes: Vec<RawVolume>,
    build_cache: Vec<RawBuildCache>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawImage {
    id: String,
    repo_tags: Option<Vec<String>>,
    repo_digests: Option<Vec<String>>,
    created: i64,
    size: i64,
    shared_size: i64,
    containers: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawContainer {
    id: String,
    names: Option<Vec<String>>,
    image: String,
    created: i64,
    state: String,
    status: String,
    size_rw: i64,
    size_root_fs: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawVolume {
    name: String,
    driver: String,
    mountpoint: String,
    labels: Option<BTreeMap<String, String>>,
    usage_data: Option<RawVolumeUsage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawVolumeUsage {
    size: Option<i64>,
    ref_count: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RawBuildCache {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Type")]
    cache_type: String,
    description: String,
    parents: Option<Vec<String>>,
    parent: Option<String>,
    in_use: Option<bool>,
    shared: Option<bool>,
    size: i64,
    created_at: Option<String>,
    last_used_at: Option<String>,
    usage_count: u64,
}

fn non_negative(value: i64) -> u64 {
    value.max(0) as u64
}

// ---------------------------------------------------------------------------
// Report building + safety labels (MVP §3.3). Pure functions over the wire
// shapes, so fixture tests cover them without a daemon.
// ---------------------------------------------------------------------------

/// Build a report from raw `/version` and `/system/df` JSON bodies.
/// Public so tests (and future recorded-fixture tooling) can drive it
/// without a daemon; `endpoint`/`elapsed_ms` are filled by the caller.
pub fn report_from_json(
    version_json: &str,
    df_json: &str,
    top_n: usize,
) -> Result<DockerReport, String> {
    let version: RawVersion =
        serde_json::from_str(version_json).map_err(|e| format!("/version: {e}"))?;
    let df: RawSystemDf = serde_json::from_str(df_json).map_err(|e| format!("/system/df: {e}"))?;
    Ok(build_report(version, df, top_n))
}

fn build_report(version: RawVersion, df: RawSystemDf, top_n: usize) -> DockerReport {
    let mut images: Vec<ImageItem> = df.images.iter().map(image_item).collect();
    let mut containers: Vec<ContainerItem> = df.containers.iter().map(container_item).collect();
    let mut volumes: Vec<VolumeItem> = df.volumes.iter().map(volume_item).collect();
    let mut build_cache: Vec<BuildCacheItem> =
        df.build_cache.iter().map(build_cache_item).collect();

    let image_totals = TypeTotals {
        total: images.len() as u64,
        active: images
            .iter()
            .filter(|i| matches!(i.containers, Some(n) if n > 0))
            .count() as u64,
        // Docker's own headline number: total layer bytes on disk.
        size_bytes: if df.layers_size > 0 {
            non_negative(df.layers_size)
        } else {
            images.iter().map(|i| i.unique_bytes).sum()
        },
        // Unique bytes of images no container uses. `docker image prune`
        // removes only the dangling subset by default; `-a` takes all.
        reclaimable_bytes: images
            .iter()
            .filter(|i| i.containers == Some(0))
            .map(|i| i.unique_bytes)
            .sum(),
    };
    let container_totals = TypeTotals {
        total: containers.len() as u64,
        active: containers
            .iter()
            .filter(|c| c.state.eq_ignore_ascii_case("running"))
            .count() as u64,
        size_bytes: containers.iter().map(|c| c.size_rw_bytes).sum(),
        reclaimable_bytes: containers
            .iter()
            .filter(|c| c.verdict == Verdict::Remove)
            .map(|c| c.size_rw_bytes)
            .sum(),
    };
    let volume_totals = TypeTotals {
        total: volumes.len() as u64,
        active: volumes
            .iter()
            .filter(|v| matches!(v.ref_count, Some(n) if n > 0))
            .count() as u64,
        size_bytes: volumes.iter().filter_map(|v| v.size_bytes).sum(),
        // Only anonymous, unreferenced volumes count as reclaimable.
        // Named volumes are never auto-deleted (MVP non-goal), so their
        // bytes are deliberately excluded even when unreferenced.
        reclaimable_bytes: volumes
            .iter()
            .filter(|v| v.verdict == Verdict::Remove)
            .filter_map(|v| v.size_bytes)
            .sum(),
    };
    let cache_totals = TypeTotals {
        total: build_cache.len() as u64,
        active: build_cache
            .iter()
            .filter(|c| c.in_use == Some(true))
            .count() as u64,
        size_bytes: build_cache.iter().map(|c| c.size_bytes).sum(),
        // Phase C: align with `docker system df`. A cache record with
        // `Shared: true` is also referenced by image layers, so
        // `docker builder prune` does not free its bytes while those
        // images exist — Docker excludes it from reclaimable, and so
        // do we. Validation evidence: 118 records, 0 active, total
        // 14.19GB; df reclaimable 10.82GB, not the full total.
        reclaimable_bytes: build_cache
            .iter()
            .filter(|c| c.in_use == Some(false) && c.shared == Some(false))
            .map(|c| c.size_bytes)
            .sum(),
    };

    images.sort_by_key(|i| std::cmp::Reverse(i.unique_bytes));
    containers.sort_by_key(|c| std::cmp::Reverse(c.size_rw_bytes));
    volumes.sort_by_key(|v| std::cmp::Reverse(v.size_bytes.unwrap_or(0)));
    build_cache.sort_by_key(|c| std::cmp::Reverse(c.size_bytes));
    images.truncate(top_n);
    containers.truncate(top_n);
    volumes.truncate(top_n);
    build_cache.truncate(top_n);

    DockerReport {
        endpoint: String::new(),
        daemon: DaemonInfo {
            version: version.version,
            api_version: version.api_version,
            os: version.os,
            arch: version.arch,
        },
        images: image_totals,
        containers: container_totals,
        volumes: volume_totals,
        build_cache: cache_totals,
        top_images: images,
        top_containers: containers,
        top_volumes: volumes,
        top_build_cache: build_cache,
        caveats: vec![
            "Reclaimable bytes are Docker's estimate: images share layers, \
             so actually freed bytes can differ from the sum shown."
                .to_string(),
            "Named volumes are never auto-deleted; their bytes are excluded \
             from reclaimable totals even when unreferenced. Only volumes \
             Docker marks anonymous (com.docker.volume.anonymous label, \
             Engine 23+) with a lowercase 64-hex name count as unnamed; \
             older unlabelled volumes stay Check-first."
                .to_string(),
            "On Docker Desktop / WSL2, reclaiming inside Docker does not \
             shrink the VM disk image (vhdx) on the host — that needs a \
             separate, consented compaction step."
                .to_string(),
            "Build-cache reclaimable excludes records Docker marks Shared \
             (also referenced by image layers); builder prune would not \
             free those bytes while the images exist — matching \
             `docker system df`."
                .to_string(),
            "Labels are read-only advice here; cleaning Docker is a separate, explicitly confirmed step (`tidyard clean --docker`).".to_string(),
        ],
        elapsed_ms: 0,
    }
}

fn meaningful_refs(refs: &[String]) -> Vec<String> {
    refs.iter()
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty() && r != "<none>:<none>" && r != "<none>" && r != "<none>@<none>")
        .collect()
}

/// Dangling means no name at all: no meaningful tag **and** no
/// meaningful digest reference. An untagged image still referenced
/// by `RepoDigests` is named by content and stays Check-first.
fn is_dangling(tags: &[String], repo_digests: &[String]) -> bool {
    meaningful_refs(tags).is_empty() && meaningful_refs(repo_digests).is_empty()
}

fn known_count(value: Option<i64>) -> Option<i64> {
    value.filter(|n| *n >= 0)
}

fn image_item(raw: &RawImage) -> ImageItem {
    let tags = raw.repo_tags.clone().unwrap_or_default();
    let repo_digests = meaningful_refs(&raw.repo_digests.clone().unwrap_or_default());
    let dangling = is_dangling(&tags, &repo_digests);
    let containers = known_count(raw.containers);
    let size = non_negative(raw.size);
    let shared = non_negative(raw.shared_size);
    let (verdict, reason) = match containers {
        Some(n) if n > 0 => (Verdict::KeepActive, format!("used by {n} container(s)")),
        None => (
            Verdict::NeedsDecision,
            "Docker did not report container usage; unknown = unsafe".to_string(),
        ),
        Some(_) if dangling => (
            Verdict::Remove,
            "dangling image (no tag or digest reference), no container uses it".to_string(),
        ),
        Some(_) if meaningful_refs(&tags).is_empty() => (
            Verdict::NeedsDecision,
            "image has no tag but is still referenced by digest; not dangling — \
             a human decides"
                .to_string(),
        ),
        Some(_) => (
            Verdict::NeedsDecision,
            "tagged image not used by any container; may be a pulled base \
             image — age/last-use policy decides"
                .to_string(),
        ),
    };
    ImageItem {
        id: raw.id.clone(),
        tags,
        repo_digests,
        dangling,
        created_unix: raw.created,
        size_bytes: size,
        shared_bytes: shared,
        unique_bytes: size.saturating_sub(shared),
        containers,
        verdict,
        reason,
    }
}

fn container_item(raw: &RawContainer) -> ContainerItem {
    let state = raw.state.to_ascii_lowercase();
    let (verdict, reason) = match state.as_str() {
        "running" | "paused" | "restarting" | "removing" => {
            (Verdict::KeepActive, format!("container is {state}"))
        }
        "exited" | "created" | "dead" => (
            Verdict::Remove,
            format!(
                "container is {state}; its writable layer is reclaimable \
                 (logs/state go with it — plan re-checks first)"
            ),
        ),
        _ => (
            Verdict::NeedsDecision,
            format!(
                "unrecognised container state {:?}; unknown = unsafe",
                raw.state
            ),
        ),
    };
    ContainerItem {
        id: raw.id.clone(),
        names: raw
            .names
            .clone()
            .unwrap_or_default()
            .iter()
            .map(|n| n.trim_start_matches('/').to_string())
            .collect(),
        image: raw.image.clone(),
        state: raw.state.clone(),
        status: raw.status.clone(),
        created_unix: raw.created,
        size_rw_bytes: non_negative(raw.size_rw),
        size_rootfs_bytes: raw.size_root_fs.map(non_negative),
        verdict,
        reason,
    }
}

/// Shape half of anonymous proof: Docker generates lowercase 64-hex
/// names for unnamed volumes. Uppercase or any other shape was
/// named by a human/compose file and may hold wanted data. Shape
/// alone is never enough — see [`is_anonymous_volume`].
pub(crate) fn is_anonymous_volume_name(name: &str) -> bool {
    name.len() == 64
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// Proven anonymous: the `com.docker.volume.anonymous` label Docker
/// sets on unnamed volumes (Engine 23 / API 1.42+) **and** a
/// lowercase 64-hex name. A hand-named 64-hex volume has no label;
/// a pre-23 anonymous volume has no label either. Both stay
/// Check-first and are never deleted.
pub(crate) fn is_anonymous_volume(name: &str, labels: &BTreeMap<String, String>) -> bool {
    is_anonymous_volume_name(name) && labels.contains_key(ANONYMOUS_VOLUME_LABEL)
}

fn volume_item(raw: &RawVolume) -> VolumeItem {
    let labels = raw.labels.clone().unwrap_or_default();
    let anonymous_label = labels.contains_key(ANONYMOUS_VOLUME_LABEL);
    let anonymous = is_anonymous_volume(&raw.name, &labels);
    let (size_bytes, ref_count) = match &raw.usage_data {
        Some(usage) => (
            usage.size.filter(|n| *n >= 0).map(non_negative),
            known_count(usage.ref_count),
        ),
        None => (None, None),
    };
    let (verdict, reason) = match ref_count {
        Some(n) if n > 0 => (
            Verdict::KeepActive,
            format!("referenced by {n} container(s)"),
        ),
        _ if !anonymous => {
            let reason = if is_anonymous_volume_name(&raw.name) {
                "volume name looks anonymous but Docker does not mark it \
                 anonymous (no com.docker.volume.anonymous label; pre-23 \
                 volumes and hand-named hex volumes look like this): \
                 never auto-deleted, a human decides"
                    .to_string()
            } else {
                "named volume: never auto-deleted, a human decides".to_string()
            };
            (Verdict::NeedsDecision, reason)
        }
        Some(0) => (
            Verdict::Remove,
            "anonymous volume (Docker-labelled, lowercase 64-hex name), \
             no container references it"
                .to_string(),
        ),
        _ => (
            Verdict::NeedsDecision,
            "Docker did not report volume references; unknown = unsafe".to_string(),
        ),
    };
    VolumeItem {
        name: raw.name.clone(),
        driver: raw.driver.clone(),
        mountpoint: raw.mountpoint.clone(),
        labels,
        anonymous_label,
        anonymous,
        size_bytes,
        ref_count,
        verdict,
        reason,
    }
}

fn build_cache_item(raw: &RawBuildCache) -> BuildCacheItem {
    let (verdict, reason) = match (raw.in_use, raw.shared) {
        (Some(true), _) => (Verdict::KeepActive, "build cache in use".to_string()),
        (_, Some(true)) => {
            // Shared with image layers: prune would not free these
            // bytes while the referencing images exist (Phase C,
            // matches `docker system df` reclaimable). Never
            // planned as reclaim.
            (
                Verdict::NeedsDecision,
                "unused but shared with image layers — builder prune would \
                 not free these bytes while those images exist"
                    .to_string(),
            )
        }
        (Some(false), Some(false)) => (
            Verdict::Remove,
            "unused build cache; age/last-use policy applies at plan time".to_string(),
        ),
        _ => (
            Verdict::NeedsDecision,
            "Docker did not report whether this build cache is in use/shared; \
             unknown = unsafe"
                .to_string(),
        ),
    };
    let mut parents = raw.parents.clone().unwrap_or_default();
    if parents.is_empty() {
        if let Some(parent) = &raw.parent {
            if !parent.is_empty() {
                parents.push(parent.clone());
            }
        }
    }
    BuildCacheItem {
        id: raw.id.clone(),
        cache_type: raw.cache_type.clone(),
        description: raw.description.clone(),
        parents,
        in_use: raw.in_use,
        shared: raw.shared,
        size_bytes: non_negative(raw.size),
        created_at: raw.created_at.clone(),
        last_used_at: raw.last_used_at.clone(),
        usage_count: raw.usage_count,
        verdict,
        reason,
    }
}

#[cfg(test)]
mod context_tests {
    use super::current_context_host;

    fn write(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn desktop_linux_context_host_is_found() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("config.json"),
            r#"{"currentContext":"desktop-linux"}"#,
        );
        // Meta dir name is a hash in real installs; scanning must not care.
        write(
            &dir.path().join("contexts/meta/abc123/meta.json"),
            r#"{"Name":"desktop-linux","Endpoints":{"docker":{"Host":"npipe:////./pipe/dockerDesktopLinuxEngine"}}}"#,
        );
        write(
            &dir.path().join("contexts/meta/def456/meta.json"),
            r#"{"Name":"other","Endpoints":{"docker":{"Host":"tcp://10.0.0.1:2375"}}}"#,
        );
        assert_eq!(
            current_context_host(dir.path()).as_deref(),
            Some("npipe:////./pipe/dockerDesktopLinuxEngine")
        );
    }

    #[test]
    fn default_missing_and_malformed_contexts_yield_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(current_context_host(dir.path()), None); // no config.json
        write(
            &dir.path().join("config.json"),
            r#"{"currentContext":"default"}"#,
        );
        assert_eq!(current_context_host(dir.path()), None);
        write(&dir.path().join("config.json"), "not json");
        assert_eq!(current_context_host(dir.path()), None);
        write(
            &dir.path().join("config.json"),
            r#"{"currentContext":"ghost"}"#,
        );
        assert_eq!(current_context_host(dir.path()), None); // no meta entry
    }
}
