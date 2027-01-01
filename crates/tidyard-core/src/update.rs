//! Manual update check (v0.2 Phase 9, decision D8).
//!
//! The v0.2 auto-update route is deliberately the manual one:
//! when — and only when — the user asks (Settings button or
//! `tidyard update-check`), Tidyard asks GitHub Releases for the
//! latest published version and answers plainly. It never checks
//! in the background, never downloads, and never installs or
//! replaces itself. The signed Tauri updater stays deferred until
//! releases are signed and there is an installer to update; a
//! silent updater without signing would be a supply-chain hole.
//!
//! Transport is injected (same pattern as `CommandRunner`). The
//! real transport is the system `curl`: core has no TLS stack by
//! design, and adding rustls + a root store for one manual request
//! would grow the binary and audit surface (the usual root bundle
//! is also MPL-2.0, outside the license allow-list). curl ships
//! with Windows 10+, macOS, and effectively every Linux; when it
//! is missing or the request fails the answer is a plain "could
//! not check" plus the releases address — never a retry loop.
//!
//! The request carries nothing about the machine or user: an
//! unauthenticated GET with a `tidyard/<version>` user agent, no
//! cookies, no redirect following, timeouts, and a size cap.

use crate::scheduled::{windows_system_program, CommandRunner, RealCommandRunner};
use serde::Serialize;
use std::cmp::Ordering;
use std::time::Duration;

/// This build's version (workspace version; bumped at Phase 10).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GitHub Releases API endpoint for the latest published release.
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/mzubairsiraj/tidyard/releases/latest";

/// Human releases page, shown with every answer.
pub const RELEASES_PAGE_URL: &str = "https://github.com/mzubairsiraj/tidyard/releases";

/// A release link from the API is only trusted under this prefix;
/// anything else is replaced with [`RELEASES_PAGE_URL`].
const TRUSTED_RELEASE_PREFIX: &str = "https://github.com/mzubairsiraj/tidyard/releases/";

/// Response size cap: a latest-release JSON is a few KB.
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// One HTTP response, as the transport saw it.
#[derive(Debug, Clone)]
pub struct UpdateHttpResponse {
    pub status: u16,
    pub body: String,
}

/// Fetches one URL. Injected so tests use canned responses and
/// never touch the network.
pub trait UpdateTransport {
    fn get(&self, url: &str) -> Result<UpdateHttpResponse, String>;
}

/// Real transport: system `curl`, hardened flags, via the shared
/// command runner (no shell, hard timeout).
pub struct CurlTransport {
    runner: RealCommandRunner,
}

impl Default for CurlTransport {
    fn default() -> CurlTransport {
        CurlTransport {
            runner: RealCommandRunner::with_timeout(Duration::from_secs(20)),
        }
    }
}

/// The curl program to run. On Windows always the System32 copy
/// that ships with the OS (via `windows_system_program`, which
/// validates the system root) — never a bare `curl.exe` a PATH
/// entry or the working directory could shadow. If that copy is
/// absent (pre-1803 Windows) the check fails plainly instead of
/// running an unknown binary.
fn curl_program() -> String {
    curl_program_for(cfg!(windows))
}

fn curl_program_for(windows: bool) -> String {
    if windows {
        windows_system_program("curl.exe")
    } else {
        "curl".to_string()
    }
}

/// Exact curl arguments for one update-check GET. Pure, so the
/// hardening is testable: `-q` first (ignore user curlrc), https
/// only (http only for an explicit loopback override), no
/// redirects, timeouts, size cap, status code appended on its own
/// final line via `-w`.
pub fn curl_args(url: &str) -> Vec<String> {
    let proto = if url.starts_with("http://") {
        "=http"
    } else {
        "=https"
    };
    [
        "-q",
        // No URL globbing: `{a,b}` / `[1-9]` in an override URL
        // must never fan out into extra requests.
        "--globoff",
        "--silent",
        "--show-error",
        "--proto",
        proto,
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "--max-filesize",
        "262144",
        "--header",
        "Accept: application/vnd.github+json",
        "--header",
        "X-GitHub-Api-Version: 2022-11-28",
        "--user-agent",
        concat!("tidyard/", env!("CARGO_PKG_VERSION")),
        "--write-out",
        "\n%{http_code}",
        // Everything after `--` is the URL, never an option.
        "--",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Split curl's stdout into body + trailing status line.
pub fn split_curl_output(stdout: &str) -> Result<UpdateHttpResponse, String> {
    let (body, status) = stdout
        .rsplit_once('\n')
        .ok_or_else(|| "unexpected response from the update check".to_string())?;
    let status: u16 = status
        .trim()
        .parse()
        .map_err(|_| "unexpected response from the update check".to_string())?;
    Ok(UpdateHttpResponse {
        status,
        body: body.to_string(),
    })
}

impl UpdateTransport for CurlTransport {
    fn get(&self, url: &str) -> Result<UpdateHttpResponse, String> {
        validate_api_url(url)?;
        let program = curl_program();
        let output = self
            .runner
            .run(&program, &curl_args(url), None)
            .map_err(|e| {
                if e.contains("could not run") {
                    "Tidyard could not run curl, which it uses for this one \
                 check (curl ships with Windows 10 and later, macOS and \
                 most Linux systems)"
                        .to_string()
                } else {
                    e
                }
            })?;
        if output.stdout.len() > MAX_RESPONSE_BYTES + 16 {
            return Err("the update check response was unexpectedly large".to_string());
        }
        // curl exit 63 = --max-filesize exceeded; other non-zero
        // exits (DNS, TLS, timeout) carry a plain stderr line.
        if !output.success && output.stdout.trim().is_empty() {
            let detail = output.stderr.trim().lines().next().unwrap_or("").trim();
            return Err(if detail.is_empty() {
                "the update check request failed".to_string()
            } else {
                format!("the update check request failed ({detail})")
            });
        }
        split_curl_output(&output.stdout)
    }
}

/// Only https URLs may be queried, plus http on loopback for the
/// explicit test/mirror override. Anything else is refused before
/// any request is made.
pub fn validate_api_url(url: &str) -> Result<(), String> {
    // No whitespace/control characters, quotes or backslashes
    // anywhere (they have no place in this URL and only serve to
    // confuse the transport or the log line quoting it), and no
    // userinfo in the authority — the request is unauthenticated
    // and credentials must never ride along or be echoed back.
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
    let clean = url.len() <= 2048
        && url
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '"' && c != '\\')
        && authority.is_some_and(|a| !a.is_empty() && !a.contains('@'));
    if clean && url.starts_with("https://") {
        return Ok(());
    }
    if clean {
        for prefix in ["http://127.0.0.1", "http://localhost", "http://[::1]"] {
            if let Some(rest) = url.strip_prefix(prefix) {
                // Next char must end the host (port, path, or end), so
                // "http://localhost.evil.example" does not pass.
                if rest.is_empty() || rest.starts_with([':', '/', '?', '#']) {
                    return Ok(());
                }
            }
        }
    }
    Err(format!(
        "refusing to query {url:?}: the update check only uses https \
         (http is allowed on this computer only, for testing)"
    ))
}

/// Parsed `x.y.z[-prerelease]` version. Build metadata (`+…`) is
/// ignored for ordering, as semver requires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub parts: [u64; 3],
    pub prerelease: Option<String>,
}

/// Parse a version tag: optional `v` prefix, 1–3 numeric parts
/// (missing parts are 0), optional `-prerelease`, optional
/// `+build`. Anything else is `None` — never guessed.
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    let (text, _build) = match text.split_once('+') {
        Some((head, build)) if !build.is_empty() => (head, Some(build)),
        Some(_) => return None,
        None => (text, None),
    };
    let (core, prerelease) = match text.split_once('-') {
        Some((head, pre)) => {
            if pre.is_empty()
                || !pre
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                return None;
            }
            (head, Some(pre.to_string()))
        }
        None => (text, None),
    };
    let mut parts = [0u64; 3];
    let mut count = 0;
    for piece in core.split('.') {
        if count >= 3 || piece.is_empty() || !piece.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        parts[count] = piece.parse().ok()?;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    Some(Version { parts, prerelease })
}

/// Semver ordering: numeric parts first; a prerelease sorts
/// before its release; prerelease identifiers compare numerically
/// when both numeric, lexically otherwise, fewer first.
pub fn compare_versions(a: &Version, b: &Version) -> Ordering {
    match a.parts.cmp(&b.parts) {
        Ordering::Equal => {}
        other => return other,
    }
    match (&a.prerelease, &b.prerelease) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let mut xs = x.split('.');
            let mut ys = y.split('.');
            loop {
                match (xs.next(), ys.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(xi), Some(yi)) => {
                        let ord = match (xi.parse::<u64>(), yi.parse::<u64>()) {
                            (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => xi.cmp(yi),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

/// The plain answer to one update check.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    /// up_to_date | update_available | newer_than_latest |
    /// no_releases | check_failed
    pub status: String,
    pub current_version: String,
    /// Latest published version (tag without the `v`), when known.
    pub latest_version: Option<String>,
    /// Release date from GitHub (`published_at`), when known.
    pub published_at: Option<String>,
    /// Where to get it. Always present; only ever a trusted
    /// GitHub releases address (see `TRUSTED_RELEASE_PREFIX`).
    pub releases_url: String,
    /// One plain sentence (or two) for the user.
    pub plain_summary: String,
}

/// A release link is trusted only under the releases prefix
/// *and* with a plain path suffix: unreserved characters and
/// `/` only — no spaces, quotes, control characters, `%`
/// escapes, query, fragment, backslashes, empty segments or
/// `.`/`..` segments that could normalise away from the prefix
/// when clicked. Anything fancier falls back to the releases
/// page (a real GitHub tag link always fits this shape).
fn trusted_release_url(url: &str) -> bool {
    if url.len() > 300 {
        return false;
    }
    let Some(suffix) = url.strip_prefix(TRUSTED_RELEASE_PREFIX) else {
        return false;
    };
    !suffix.is_empty()
        && suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '/'))
        && suffix
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn failed(current: &str, reason: &str) -> UpdateCheck {
    UpdateCheck {
        status: "check_failed".to_string(),
        current_version: current.to_string(),
        latest_version: None,
        published_at: None,
        releases_url: RELEASES_PAGE_URL.to_string(),
        plain_summary: format!(
            "Could not check for updates: {reason}. You are on Tidyard \
             {current}. You can look yourself at {RELEASES_PAGE_URL} — \
             Tidyard never downloads or installs updates by itself."
        ),
    }
}

/// Interpret one GitHub latest-release response. Pure.
pub fn interpret_response(current_version: &str, response: &UpdateHttpResponse) -> UpdateCheck {
    if response.body.len() > MAX_RESPONSE_BYTES {
        return failed(current_version, "the response was unexpectedly large");
    }
    match response.status {
        404 => {
            return UpdateCheck {
                status: "no_releases".to_string(),
                current_version: current_version.to_string(),
                latest_version: None,
                published_at: None,
                releases_url: RELEASES_PAGE_URL.to_string(),
                plain_summary: format!(
                    "No Tidyard release has been published yet, so there is \
                     nothing to update to. You are on Tidyard \
                     {current_version}. Releases will appear at \
                     {RELEASES_PAGE_URL}."
                ),
            };
        }
        403 | 429 => {
            return failed(
                current_version,
                "GitHub asked Tidyard to slow down (rate limit) — try again later",
            );
        }
        200 => {}
        other => {
            return failed(
                current_version,
                &format!("GitHub answered with status {other}"),
            );
        }
    }
    let json: serde_json::Value = match serde_json::from_str(&response.body) {
        Ok(v) => v,
        Err(_) => return failed(current_version, "GitHub's answer could not be read"),
    };
    let tag = json.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
    let Some(latest) = parse_version(tag) else {
        return failed(
            current_version,
            "the latest release has an unrecognised version tag",
        );
    };
    let Some(current) = parse_version(current_version) else {
        return failed(current_version, "this build's version could not be read");
    };
    let latest_version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    let published_at = json
        .get("published_at")
        .and_then(|v| v.as_str())
        .filter(|s| s.len() <= 40 && s.chars().all(|c| c.is_ascii_graphic()))
        .map(|s| s.to_string());
    let releases_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|u| trusted_release_url(u))
        .map(|u| u.to_string())
        .unwrap_or_else(|| RELEASES_PAGE_URL.to_string());
    let date_note = published_at
        .as_deref()
        .map(|d| format!(" (published {})", &d[..d.len().min(10)]))
        .unwrap_or_default();
    let (status, plain_summary) = match compare_versions(&latest, &current) {
        Ordering::Greater => (
            "update_available",
            format!(
                "Tidyard {latest_version} is available{date_note}; you are \
                 on {current_version}. Tidyard does not download or \
                 install updates by itself — get it from {releases_url} \
                 when you are ready."
            ),
        ),
        Ordering::Equal => (
            "up_to_date",
            format!(
                "You are up to date: Tidyard {current_version} is the \
                 latest published release{date_note}."
            ),
        ),
        Ordering::Less => (
            "newer_than_latest",
            format!(
                "This build ({current_version}) is newer than the latest \
                 published release ({latest_version}{date_note}). Nothing \
                 to update."
            ),
        ),
    };
    UpdateCheck {
        status: status.to_string(),
        current_version: current_version.to_string(),
        latest_version: Some(latest_version),
        published_at,
        releases_url,
        plain_summary,
    }
}

/// Run one explicit update check through `transport`. This is the
/// only entry point, and it is only called from an explicit user
/// action (Settings button / CLI command) — never on a timer,
/// never at startup.
pub fn check_for_updates(
    transport: &dyn UpdateTransport,
    api_url: &str,
    current_version: &str,
) -> UpdateCheck {
    if let Err(reason) = validate_api_url(api_url) {
        return failed(current_version, &reason);
    }
    match transport.get(api_url) {
        Ok(response) => interpret_response(current_version, &response),
        Err(reason) => failed(current_version, &reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, body: &str) -> UpdateHttpResponse {
        UpdateHttpResponse {
            status,
            body: body.to_string(),
        }
    }

    #[test]
    fn version_parsing_and_ordering() {
        let v = |s: &str| parse_version(s).unwrap();
        assert_eq!(v("v0.2.0").parts, [0, 2, 0]);
        assert_eq!(v("1").parts, [1, 0, 0]);
        assert_eq!(v("1.2").parts, [1, 2, 0]);
        assert!(parse_version("").is_none());
        assert!(parse_version("v").is_none());
        assert!(parse_version("1.2.3.4").is_none());
        assert!(parse_version("1.x.0").is_none());
        assert!(parse_version("release-1").is_none());
        assert!(parse_version("1.2.3-").is_none());
        assert_eq!(
            compare_versions(&v("0.2.0"), &v("0.1.9")),
            Ordering::Greater
        );
        assert_eq!(compare_versions(&v("v1.0.0"), &v("1.0.0")), Ordering::Equal);
        assert_eq!(
            compare_versions(&v("1.0.0-rc.1"), &v("1.0.0")),
            Ordering::Less,
            "prerelease before release"
        );
        assert_eq!(
            compare_versions(&v("1.0.0-rc.2"), &v("1.0.0-rc.10")),
            Ordering::Less,
            "numeric prerelease identifiers compare numerically"
        );
        assert_eq!(
            compare_versions(&v("1.0.0+build5"), &v("1.0.0")),
            Ordering::Equal,
            "build metadata ignored"
        );
    }

    #[test]
    fn interpret_up_to_date_update_and_newer() {
        let body = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/mzubairsiraj/tidyard/releases/tag/v0.2.0","published_at":"2027-02-01T10:00:00Z"}"#;
        let check = interpret_response("0.1.0", &resp(200, body));
        assert_eq!(check.status, "update_available");
        assert_eq!(check.latest_version.as_deref(), Some("0.2.0"));
        assert!(check.plain_summary.contains("does not download"));
        assert!(check.releases_url.ends_with("/tag/v0.2.0"));

        let check = interpret_response("0.2.0", &resp(200, body));
        assert_eq!(check.status, "up_to_date");
        let check = interpret_response("0.3.0-dev", &resp(200, body));
        assert_eq!(check.status, "newer_than_latest");
    }

    #[test]
    fn interpret_no_releases_rate_limit_and_garbage() {
        let check = interpret_response("0.1.0", &resp(404, r#"{"message":"Not Found"}"#));
        assert_eq!(check.status, "no_releases");
        assert!(check.plain_summary.contains("No Tidyard release"));
        assert_eq!(
            interpret_response("0.1.0", &resp(403, "{}")).status,
            "check_failed"
        );
        assert_eq!(
            interpret_response("0.1.0", &resp(500, "{}")).status,
            "check_failed"
        );
        assert_eq!(
            interpret_response("0.1.0", &resp(200, "not json")).status,
            "check_failed"
        );
        assert_eq!(
            interpret_response("0.1.0", &resp(200, r#"{"tag_name":"banana"}"#)).status,
            "check_failed",
            "unparseable tag is never guessed"
        );
        assert_eq!(
            interpret_response("0.1.0", &resp(200, "{}")).status,
            "check_failed"
        );
    }

    #[test]
    fn untrusted_release_link_is_replaced() {
        let body = r#"{"tag_name":"v9.9.9","html_url":"https://evil.example/tidyard.exe"}"#;
        let check = interpret_response("0.1.0", &resp(200, body));
        assert_eq!(check.status, "update_available");
        assert_eq!(check.releases_url, RELEASES_PAGE_URL);
        assert!(!check.plain_summary.contains("evil.example"));
    }

    #[test]
    fn release_link_charset_is_strict() {
        let with_url = |url: &str| {
            let body = format!(
                r#"{{"tag_name":"v9.9.9","html_url":{}}}"#,
                serde_json::to_string(url).unwrap()
            );
            interpret_response("0.1.0", &resp(200, &body)).releases_url
        };
        let good = "https://github.com/mzubairsiraj/tidyard/releases/tag/v9.9.9";
        assert_eq!(with_url(good), good);
        for evil in [
            "https://github.com/mzubairsiraj/tidyard/releases/tag/v9.9.9 \" onclick=\"x",
            "https://github.com/mzubairsiraj/tidyard/releases/tag/v9.9.9\nSet-Cookie: x",
            "https://github.com/mzubairsiraj/tidyard/releases/../../evil",
            "https://github.com/mzubairsiraj/tidyard/releases/%2e%2e/%2e%2e/evil",
            "https://github.com/mzubairsiraj/tidyard/releases/tag/v9?next=evil",
            "https://github.com/mzubairsiraj/tidyard/releases/tag/v9#frag",
            "https://github.com/mzubairsiraj/tidyard/releases//tag/v9",
            "https://github.com/mzubairsiraj/tidyard/releases/",
            "https://github.com/mzubairsiraj/tidyard/releases/tag\\v9",
        ] {
            assert_eq!(with_url(evil), RELEASES_PAGE_URL, "{evil:?}");
        }
    }

    #[test]
    fn curl_program_is_system32_on_windows() {
        let windows = curl_program_for(true);
        assert!(
            windows.ends_with("\\System32\\curl.exe"),
            "never a PATH-shadowable bare curl.exe: {windows}"
        );
        assert_eq!(curl_program_for(false), "curl");
    }

    #[test]
    fn api_url_validation() {
        assert!(validate_api_url(RELEASES_API_URL).is_ok());
        assert!(validate_api_url("http://127.0.0.1:8080/latest").is_ok());
        assert!(validate_api_url("http://localhost/latest").is_ok());
        assert!(validate_api_url("http://[::1]:9/x").is_ok());
        assert!(validate_api_url("http://example.com/latest").is_err());
        assert!(validate_api_url("http://localhost.evil.example/").is_err());
        assert!(validate_api_url("file:///etc/passwd").is_err());
        assert!(validate_api_url("https://").is_err());
        assert!(validate_api_url("https://user:pass@api.github.com/x").is_err());
        assert!(validate_api_url("https://api.github.com/x y").is_err());
        assert!(validate_api_url("https://api.github.com/x\\y").is_err());
        assert!(validate_api_url("http://127.0.0.1:9/x y").is_err());
    }

    #[test]
    fn curl_args_are_hardened() {
        let args = curl_args(RELEASES_API_URL);
        assert_eq!(args[0], "-q", "curlrc ignored, must be first");
        assert!(args.windows(2).any(|w| w == ["--proto", "=https"]));
        assert!(args.iter().any(|a| a == "--max-time"));
        assert!(args.iter().any(|a| a == "--max-filesize"));
        assert!(!args.iter().any(|a| a == "-L" || a == "--location"));
        assert!(args.iter().any(|a| a == "--globoff"), "no URL globbing");
        assert_eq!(args[args.len() - 2], "--", "URL is never an option");
        assert_eq!(args.last().unwrap(), RELEASES_API_URL);
        let args = curl_args("http://127.0.0.1:9/x");
        assert!(args.windows(2).any(|w| w == ["--proto", "=http"]));
    }

    #[test]
    fn split_curl_output_reads_trailing_status() {
        let r = split_curl_output("{\"a\":1}\n200").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "{\"a\":1}");
        // Body containing newlines: only the last line is status.
        let r = split_curl_output("line1\nline2\n404").unwrap();
        assert_eq!(r.status, 404);
        assert_eq!(r.body, "line1\nline2");
        assert!(split_curl_output("no status").is_err());
        assert!(split_curl_output("body\nabc").is_err());
    }

    struct FakeTransport(Result<UpdateHttpResponse, String>);
    impl UpdateTransport for FakeTransport {
        fn get(&self, _url: &str) -> Result<UpdateHttpResponse, String> {
            self.0.clone()
        }
    }

    #[test]
    fn check_for_updates_never_fails_silently() {
        let check = check_for_updates(
            &FakeTransport(Err("dns exploded".to_string())),
            RELEASES_API_URL,
            "0.1.0",
        );
        assert_eq!(check.status, "check_failed");
        assert!(check.plain_summary.contains("dns exploded"));
        assert!(check.plain_summary.contains(RELEASES_PAGE_URL));
        // A refused URL never reaches the transport.
        let check = check_for_updates(
            &FakeTransport(Ok(resp(200, "{}"))),
            "http://example.com/",
            "0.1.0",
        );
        assert_eq!(check.status, "check_failed");
        assert!(check.plain_summary.contains("refusing to query"));
    }
}
