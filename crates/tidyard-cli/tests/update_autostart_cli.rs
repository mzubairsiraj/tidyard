//! v0.2 Phase 9 CLI acceptance: `tidyard update-check` (explicit
//! network only, against a loopback fixture server — never the
//! real GitHub in tests) and `tidyard autostart` dry-run / apply /
//! status round-trip in a fixture home.

#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, "").unwrap();
    Fixture {
        home,
        config,
        _dir: dir,
    }
}

fn run(fx: &Fixture, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tidyard"))
        .args(args)
        .env("HOME", &fx.home)
        .env("TIDYARD_CONFIG", &fx.config)
        .env_remove("TIDYARD_NO_CLEAN")
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn curl_available() -> bool {
    Command::new("curl")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// One-shot loopback HTTP server answering `status` + `body`.
/// Returns the URL to query. Also asserts the request carried the
/// tidyard user agent and no credentials.
fn serve_once(status: u16, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0u8; 4096];
            let n = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..n]).into_owned();
            assert!(
                request.contains("User-Agent: tidyard/"),
                "request: {request}"
            );
            assert!(
                !request.to_ascii_lowercase().contains("authorization"),
                "no credentials sent: {request}"
            );
            let reason = if status == 200 { "OK" } else { "Not Found" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("http://{addr}/repos/mzubairsiraj/tidyard/releases/latest")
}

#[test]
fn update_check_reports_available_update_and_downloads_nothing() {
    if !curl_available() {
        eprintln!("skipping: curl not available");
        return;
    }
    let fx = fixture();
    let url = serve_once(
        200,
        r#"{"tag_name":"v99.0.0","html_url":"https://github.com/mzubairsiraj/tidyard/releases/tag/v99.0.0","published_at":"2027-02-01T10:00:00Z"}"#,
    );
    let out = run(&fx, &["update-check", "--api-url", &url]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Tidyard 99.0.0 is available"), "{text}");
    assert!(text.contains("does not download"), "{text}");
    assert!(
        text.contains("https://github.com/mzubairsiraj/tidyard/releases/tag/v99.0.0"),
        "{text}"
    );
}

#[test]
fn update_check_no_releases_yet_is_an_answer_not_an_error() {
    if !curl_available() {
        eprintln!("skipping: curl not available");
        return;
    }
    let fx = fixture();
    let url = serve_once(404, r#"{"message":"Not Found"}"#);
    let out = run(&fx, &["update-check", "--api-url", &url, "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["status"], "no_releases");
    assert_eq!(
        value["releases_url"],
        "https://github.com/mzubairsiraj/tidyard/releases"
    );
}

#[test]
fn update_check_refuses_plain_http_off_this_computer() {
    let fx = fixture();
    let out = run(
        &fx,
        &["update-check", "--api-url", "http://example.com/latest"],
    );
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("refusing to query"),
        "{}",
        stdout(&out)
    );
}

fn registration_path(fx: &Fixture) -> PathBuf {
    if cfg!(target_os = "macos") {
        fx.home
            .join("Library/LaunchAgents/dev.zubairsiraj.tidyard.plist")
    } else {
        fx.home.join(".config/autostart/tidyard.desktop")
    }
}

#[test]
fn autostart_dry_run_apply_status_round_trip() {
    let fx = fixture();
    let exe = "/opt/tidyard/tidyard-app";
    // Status first: off, and config agrees.
    let out = run(&fx, &["autostart", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("does not start when you sign in"),
        "{}",
        stdout(&out)
    );
    // Dry-run changes nothing.
    let out = run(&fx, &["autostart", "on", "--exe", exe]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Dry run — nothing was changed"), "{text}");
    assert!(!registration_path(&fx).exists());
    assert!(
        !fs::read_to_string(&fx.config)
            .unwrap()
            .contains("start_at_login = true"),
        "dry-run must not record intent"
    );
    // Apply: registration written, config records it.
    let out = run(&fx, &["autostart", "on", "--yes", "--exe", exe]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("will start when you sign in"),
        "{}",
        stdout(&out)
    );
    assert!(registration_path(&fx).exists());
    assert!(fs::read_to_string(&fx.config)
        .unwrap()
        .contains("start_at_login = true"));
    // Status JSON agrees on both legs.
    let out = run(&fx, &["autostart", "status", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["configured"], true);
    assert_eq!(value["registered"], true);
    assert_eq!(value["registered_program"], exe);
    // Off removes both.
    let out = run(&fx, &["autostart", "off", "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!registration_path(&fx).exists());
    assert!(fs::read_to_string(&fx.config)
        .unwrap()
        .contains("start_at_login = false"));
}

#[test]
fn autostart_status_shows_disagreement() {
    let fx = fixture();
    // Config claims on, nothing registered.
    fs::write(&fx.config, "start_at_login = true\n").unwrap();
    let out = run(&fx, &["autostart", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("They disagree"), "{text}");
    assert!(text.contains("autostart on --yes"), "{text}");
}

#[test]
fn autostart_on_without_app_binary_refuses_plainly() {
    // No --exe and no tidyard-app sibling next to the test
    // binary: registering the CLI itself would be a no-op at
    // sign-in, so it must refuse and change nothing.
    let fx = fixture();
    let out = run(&fx, &["autostart", "on", "--yes"]);
    if out.status.success() {
        // A tidyard-app binary happens to sit next to the test
        // binary in this build layout; then registration is the
        // correct outcome and there is nothing to assert here.
        return;
    }
    assert!(
        stderr(&out).contains("could not find the Tidyard app program"),
        "{}",
        stderr(&out)
    );
    assert!(!registration_path(&fx).exists());
}
