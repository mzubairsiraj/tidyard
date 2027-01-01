//! CLI acceptance (v0.2 Phase 3): `tidyard clean --docker` is a
//! dry-run by default, `--yes` alone is refused, and only
//! `--yes --irreversible` deletes — against a mock Docker daemon
//! over TCP (`DOCKER_HOST`). Named volumes are never deleted.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

const IMG: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const CONTAINER: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const ANON_VOL: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn df_json() -> String {
    serde_json::json!({
        "LayersSize": 4200,
        "Images": [
            {"Id": IMG, "RepoTags": ["<none>:<none>"], "Created": 1,
             "Size": 1000, "SharedSize": 400, "Containers": 0},
            {"Id": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
             "RepoTags": ["postgres:16"], "Created": 1, "Size": 700,
             "SharedSize": 0, "Containers": 0},
        ],
        "Containers": [
            {"Id": CONTAINER, "Names": ["/old-job"], "Image": "myapp:latest",
             "Created": 1, "State": "exited", "Status": "Exited (0)",
             "SizeRw": 500, "SizeRootFs": 1500},
        ],
        "Volumes": [
            {"Name": ANON_VOL, "Driver": "local", "Mountpoint": "/v/anon",
             "Labels": {"com.docker.volume.anonymous": ""},
             "UsageData": {"Size": 250, "RefCount": 0}},
            {"Name": "old_project_data", "Driver": "local", "Mountpoint": "/v/named",
             "UsageData": {"Size": 5000, "RefCount": 0}},
        ],
        "BuildCache": [
            {"ID": "cache-a", "Type": "regular", "Description": "x",
             "InUse": false, "Shared": false, "Size": 300,
             "CreatedAt": "2024-11-11T10:00:00Z", "LastUsedAt": "2024-11-21T10:00:00Z",
             "UsageCount": 1},
            {"ID": "cache-shared", "Type": "regular", "Description": "x",
             "InUse": false, "Shared": true, "Size": 9999,
             "CreatedAt": "2024-11-11T10:00:00Z", "LastUsedAt": "2024-11-21T10:00:00Z",
             "UsageCount": 1},
        ],
    })
    .to_string()
}

struct MockDaemon {
    host: String,
    requests: Arc<Mutex<Vec<String>>>,
}

fn mock_daemon() -> MockDaemon {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let server_requests = Arc::clone(&requests);
    let routes: HashMap<String, (u16, String)> = HashMap::from([
        (
            "GET /version".to_string(),
            (
                200,
                r#"{"Version":"27.3.1","ApiVersion":"1.47","Os":"linux","Arch":"amd64"}"#.into(),
            ),
        ),
        ("GET /system/df".to_string(), (200, df_json())),
        (
            "POST /build/prune?filters=%7B%22id%22%3A%5B%22cache-a%22%5D%7D".to_string(),
            (
                200,
                r#"{"CachesDeleted":["cache-a"],"SpaceReclaimed":300}"#.into(),
            ),
        ),
        (
            format!("DELETE /images/{IMG}?noprune=1"),
            (200, format!(r#"[{{"Deleted":"{IMG}"}}]"#)),
        ),
        (
            format!("DELETE /containers/{CONTAINER}"),
            (204, String::new()),
        ),
        (format!("DELETE /volumes/{ANON_VOL}"), (204, String::new())),
    ]);
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf).into_owned();
            let line = request.lines().next().unwrap_or_default().to_string();
            let key = line
                .rsplit_once(' ')
                .map(|(head, _)| head.to_string())
                .unwrap_or(line);
            server_requests.lock().unwrap().push(key.clone());
            let (status, body) = routes
                .get(&key)
                .cloned()
                .unwrap_or((500, format!(r#"{{"message":"unexpected {key}"}}"#)));
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    MockDaemon {
        host: format!("tcp://{addr}"),
        requests,
    }
}

impl MockDaemon {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
    fn mutating(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter(|r| !r.starts_with("GET "))
            .collect()
    }
}

fn run(home: &Path, daemon: &MockDaemon, args: &[&str]) -> Output {
    run_env(home, daemon, args, &[])
}

fn run_env(home: &Path, daemon: &MockDaemon, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tidyard"));
    cmd.args(args)
        .env("HOME", home)
        .env("DOCKER_HOST", &daemon.host)
        .env("TIDYARD_DATA_DIR", home.join("data"))
        .env_remove("TIDYARD_NO_CLEAN")
        .env_remove("TIDYARD_QUARANTINE_DIR")
        .env_remove("DOCKER_CONFIG");
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn fixture() -> (tempfile::TempDir, MockDaemon, String) {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "min_age_days = 30\n").unwrap();
    let config = home
        .path()
        .join("config.toml")
        .to_string_lossy()
        .into_owned();
    (home, mock_daemon(), config)
}

#[test]
fn docker_dry_run_by_default_and_irreversible_alone() {
    let (home, daemon, config) = fixture();
    let h = home.path();

    let out = run(h, &daemon, &["clean", "--docker", "--config", &config]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("DRY RUN, nothing was deleted"), "{text}");
    assert!(text.contains("Docker: tcp://"), "endpoint shown: {text}");
    assert!(
        text.contains("old-job (myapp:latest, exited)"),
        "container label: {text}"
    );
    assert!(text.contains("unnamed saved data"), "{text}");
    assert!(text.contains("cannot be put back"), "{text}");
    assert!(
        text.contains("tidyard clean --docker --yes --irreversible"),
        "{text}"
    );
    assert!(text.contains("Check-first"), "{text}");
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());
    assert!(!h.join("data").exists(), "dry-run creates no store/history");

    // --irreversible alone still dry-runs.
    let out = run(
        h,
        &daemon,
        &["clean", "--docker", "--irreversible", "--config", &config],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("DRY RUN"));
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());

    // JSON shape.
    let out = run(
        h,
        &daemon,
        &["clean", "--docker", "--config", &config, "--json"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(value["docker_clean"]["dry_run"], true);
    assert_eq!(value["docker_clean"]["irreversible"], true);
    assert_eq!(value["docker_clean"]["totals"]["would_delete"], 4);
    assert!(value["docker_clean"]["endpoint"]
        .as_str()
        .unwrap()
        .starts_with("tcp://"));
    assert!(value["docker_clean"]["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|o| o["display_label"].as_str().is_some_and(|l| !l.is_empty())));
    assert!(value["docker_clean"]["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|o| o.get("measured_space_reclaimed_bytes").is_none()));
    assert!(value["docker_clean"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().contains("disk file")));
    assert!(daemon.mutating().is_empty());
}

#[test]
fn docker_yes_without_irreversible_is_refused_before_daemon() {
    let (home, daemon, config) = fixture();
    let out = run(
        home.path(),
        &daemon,
        &["clean", "--docker", "--yes", "--config", &config],
    );
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("cannot be put back"), "{err}");
    assert!(err.contains("--irreversible"), "{err}");
    assert!(
        daemon.requests().is_empty(),
        "refusal happens before any daemon contact: {:?}",
        daemon.requests()
    );
}

#[test]
fn docker_yes_irreversible_deletes_safe_only() {
    let (home, daemon, config) = fixture();
    let out = run(
        home.path(),
        &daemon,
        &[
            "clean",
            "--docker",
            "--yes",
            "--irreversible",
            "--config",
            &config,
        ],
    );
    assert!(out.status.success(), "{}\n{}", stdout(&out), stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("Deleted 4 Docker thing(s) for good"),
        "{text}"
    );
    assert!(text.contains("Docker: tcp://"), "endpoint shown: {text}");
    assert!(text.contains("old-job (myapp:latest, exited)"), "{text}");
    assert!(text.contains("measured"), "{text}");
    let mutating = daemon.mutating();
    assert_eq!(
        mutating,
        vec![
            "POST /build/prune?filters=%7B%22id%22%3A%5B%22cache-a%22%5D%7D",
            &format!("DELETE /images/{IMG}?noprune=1"),
            &format!("DELETE /containers/{CONTAINER}"),
            &format!("DELETE /volumes/{ANON_VOL}"),
        ]
    );
    for request in &mutating {
        assert!(!request.contains("force"), "{request}");
        assert!(!request.contains("old_project_data"), "{request}");
        assert!(!request.contains("cache-shared"), "{request}");
    }
}

#[test]
fn docker_kill_switch_and_flag_guards() {
    let (home, daemon, config) = fixture();
    let h = home.path();

    // Kill switch env: even full consent deletes nothing.
    let out = run_env(
        h,
        &daemon,
        &[
            "clean",
            "--docker",
            "--yes",
            "--irreversible",
            "--config",
            &config,
        ],
        &[("TIDYARD_NO_CLEAN", "1")],
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());

    // Roots do not apply to Docker.
    let out = run(
        h,
        &daemon,
        &[
            "clean",
            "--docker",
            h.to_str().unwrap(),
            "--config",
            &config,
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("no folder scope"));

    // --irreversible without --docker is refused (filesystem clean
    // is reversible quarantine; the flag would mislead).
    let out = run(
        h,
        &daemon,
        &["clean", "--irreversible", "--config", &config],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--docker"));

    // --only naming a Check-first/named item refuses the batch.
    let out = run(
        h,
        &daemon,
        &[
            "clean",
            "--docker",
            "--only",
            "docker:volume:old_project_data",
            "--yes",
            "--irreversible",
            "--config",
            &config,
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not in the Safe Docker list"));
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());
}

#[test]
fn docker_dry_run_truncation_warns_unshown_would_delete() {
    let (home, daemon, config) = fixture();
    let out = run(
        home.path(),
        &daemon,
        &["clean", "--docker", "--config", &config, "--top", "1"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("more Safe item(s) not shown here"), "{text}");
    assert!(text.contains("would delete those too"), "{text}");
    assert!(daemon.mutating().is_empty());
}
