//! Spike 2 tests: fixture parsing/aggregation, safety labels, endpoint
//! resolution, and an end-to-end mock-daemon run over a unix socket.
//! No real Docker daemon is required (or touched).

use tidyard_core::docker::{report_from_json, DockerEndpoint, Verdict};
#[cfg(unix)]
use tidyard_core::docker_report_at;
use tidyard_core::DockerError;

const VERSION: &str = include_str!("fixtures/version.json");
const DF: &str = include_str!("fixtures/system-df.json");

#[test]
fn fixture_totals_match_docker_df_shape() {
    let report = report_from_json(VERSION, DF, 20).expect("fixture parses");
    assert_eq!(report.daemon.version.as_deref(), Some("27.3.1"));
    assert_eq!(report.daemon.api_version.as_deref(), Some("1.47"));
    assert_eq!(report.daemon.os.as_deref(), Some("linux"));

    // Images: headline size is LayersSize; reclaimable is unique bytes
    // of images with no containers (dangling 0.7G + postgres 0.7G).
    assert_eq!(report.images.total, 3);
    assert_eq!(report.images.active, 1);
    assert_eq!(report.images.size_bytes, 4_200_000_000);
    assert_eq!(report.images.reclaimable_bytes, 1_400_000_000);

    // Containers: size is writable layers; reclaimable is stopped ones.
    assert_eq!(report.containers.total, 3);
    assert_eq!(report.containers.active, 1);
    assert_eq!(report.containers.size_bytes, 350_000_000);
    assert_eq!(report.containers.reclaimable_bytes, 300_000_000);

    // Volumes: the 5 GB unreferenced *named* volume must NOT count as
    // reclaimable — only the 0.2 GB anonymous one does.
    assert_eq!(report.volumes.total, 3);
    assert_eq!(report.volumes.active, 1);
    assert_eq!(report.volumes.size_bytes, 6_100_000_000);
    assert_eq!(report.volumes.reclaimable_bytes, 200_000_000);

    assert_eq!(report.build_cache.total, 3);
    assert_eq!(report.build_cache.active, 1);
    assert_eq!(report.build_cache.size_bytes, 1_600_000_000);
    // Phase C: reclaimable excludes the 1.2 GB unused-but-Shared record
    // (also referenced by image layers), matching `docker system df`.
    // Only the 0.3 GB unused unshared record counts.
    assert_eq!(report.build_cache.reclaimable_bytes, 300_000_000);

    assert!(!report.caveats.is_empty());
}

#[test]
fn fixture_safety_labels() {
    let report = report_from_json(VERSION, DF, 20).unwrap();

    let by_tag = |tag: &str| {
        report
            .top_images
            .iter()
            .find(|i| i.tags.iter().any(|t| t == tag))
            .unwrap()
    };
    assert_eq!(by_tag("myapp:latest").verdict, Verdict::KeepActive);
    assert_eq!(by_tag("postgres:16").verdict, Verdict::NeedsDecision);
    let dangling = report.top_images.iter().find(|i| i.dangling).unwrap();
    assert_eq!(dangling.verdict, Verdict::Remove);
    assert_eq!(dangling.unique_bytes, 700_000_000);

    let by_name = |name: &str| {
        report
            .top_containers
            .iter()
            .find(|c| c.names.iter().any(|n| n == name))
            .unwrap()
    };
    assert_eq!(by_name("myapp-web-1").verdict, Verdict::KeepActive);
    assert_eq!(by_name("act-runner-xyz").verdict, Verdict::Remove);
    assert_eq!(by_name("never-started").verdict, Verdict::Remove);

    let by_volume = |name: &str| report.top_volumes.iter().find(|v| v.name == name).unwrap();
    assert_eq!(by_volume("myapp_pgdata").verdict, Verdict::KeepActive);
    assert_eq!(
        by_volume("old_project_data").verdict,
        Verdict::NeedsDecision
    );
    let anon = report.top_volumes.iter().find(|v| v.anonymous).unwrap();
    assert_eq!(anon.verdict, Verdict::Remove);

    let in_use = report
        .top_build_cache
        .iter()
        .find(|c| c.in_use == Some(true))
        .unwrap();
    assert_eq!(in_use.verdict, Verdict::KeepActive);
    // Unused + Shared => NEEDS-DECISION (prune frees nothing while the
    // referencing images exist); unused + unshared => REMOVE.
    let shared = report
        .top_build_cache
        .iter()
        .find(|c| c.in_use == Some(false) && c.shared == Some(true))
        .unwrap();
    assert_eq!(shared.verdict, Verdict::NeedsDecision);
    assert!(shared.reason.contains("shared"));
    let unshared = report
        .top_build_cache
        .iter()
        .find(|c| c.in_use == Some(false) && c.shared == Some(false))
        .unwrap();
    assert_eq!(unshared.verdict, Verdict::Remove);
}

#[test]
fn top_n_truncates_and_sorts_by_size() {
    let report = report_from_json(VERSION, DF, 1).unwrap();
    assert_eq!(report.top_images.len(), 1);
    assert_eq!(report.top_volumes.len(), 1);
    // Largest volume is the 5 GB named one.
    assert_eq!(report.top_volumes[0].name, "old_project_data");
    // Totals still cover everything, not just the top item.
    assert_eq!(report.volumes.total, 3);
}

#[test]
fn report_serializes_for_json_and_gui() {
    let report = report_from_json(VERSION, DF, 20).unwrap();
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["images"]["reclaimable_bytes"], 1_400_000_000u64);
    assert_eq!(json["top_volumes"][0]["verdict"], "NEEDS-DECISION");
    assert!(json["caveats"].as_array().is_some_and(|c| !c.is_empty()));
}

#[test]
fn unknown_usage_is_needs_decision_not_remove() {
    // Containers: -1 / missing UsageData = Docker didn't say = unsafe.
    let df = r#"{"LayersSize": 10,
      "Images": [{"Id": "sha256:x", "RepoTags": ["<none>:<none>"],
                  "Created": 1, "Size": 10, "SharedSize": 0, "Containers": -1}],
      "Volumes": [{"Name": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                   "Driver": "local", "Mountpoint": "/x",
                   "Labels": {"com.docker.volume.anonymous": ""}}]}"#;
    let report = report_from_json(VERSION, df, 20).unwrap();
    assert_eq!(report.top_images[0].verdict, Verdict::NeedsDecision);
    assert_eq!(report.top_images[0].containers, None);
    assert_eq!(report.top_volumes[0].verdict, Verdict::NeedsDecision);
    assert_eq!(report.top_volumes[0].ref_count, None);
    assert!(report.top_volumes[0].anonymous);
    assert_eq!(report.top_volumes[0].size_bytes, None);
    assert_eq!(report.images.reclaimable_bytes, 0);
    assert_eq!(report.volumes.reclaimable_bytes, 0);
}

#[test]
fn endpoint_resolution() {
    assert_eq!(
        DockerEndpoint::from_docker_host(Some("unix:///run/user/1000/docker.sock")).unwrap(),
        DockerEndpoint::Unix("/run/user/1000/docker.sock".into())
    );
    assert_eq!(
        DockerEndpoint::from_docker_host(Some("npipe:////./pipe/docker_engine")).unwrap(),
        DockerEndpoint::NamedPipe("//./pipe/docker_engine".into())
    );
    assert_eq!(
        DockerEndpoint::from_docker_host(Some("tcp://192.168.1.10:2375")).unwrap(),
        DockerEndpoint::Tcp("192.168.1.10:2375".into())
    );
    assert!(matches!(
        DockerEndpoint::from_docker_host(Some("ssh://user@host")),
        Err(DockerError::UnsupportedEndpoint(_))
    ));
    assert!(matches!(
        DockerEndpoint::from_docker_host(Some("https://host:2376")),
        Err(DockerError::UnsupportedEndpoint(_))
    ));
    // Empty / unset = platform default.
    assert_eq!(
        DockerEndpoint::from_docker_host(Some("  ")).unwrap(),
        DockerEndpoint::platform_default()
    );
    assert_eq!(
        DockerEndpoint::from_docker_host(None).unwrap(),
        DockerEndpoint::platform_default()
    );
}

#[cfg(unix)]
#[test]
fn unreachable_daemon_is_a_clear_error_not_a_panic() {
    let endpoint = DockerEndpoint::Unix("/tmp/tidyard-no-such-docker.sock".into());
    let err = docker_report_at(&endpoint, 5).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("Docker not reachable"), "{text}");
    assert!(text.contains("/tmp/tidyard-no-such-docker.sock"), "{text}");
}

/// End-to-end: serve the fixtures from a mock daemon on a unix socket.
/// `/version` uses Content-Length framing, `/system/df` chunked — both
/// shapes the real API/proxies produce. Also asserts we only ever GET.
#[cfg(unix)]
#[test]
fn mock_daemon_over_unix_socket() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("docker.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            requests.push(request.clone());
            if request.starts_with("GET /version ") {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    VERSION.len(),
                    VERSION
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else if request.starts_with("GET /system/df ") {
                // Two chunks + terminator.
                let (a, b) = DF.split_at(DF.len() / 2);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                    a.len(),
                    a,
                    b.len(),
                    b
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else {
                panic!("unexpected request: {request}");
            }
        }
        requests
    });

    let endpoint = DockerEndpoint::Unix(sock.to_string_lossy().into_owned());
    let report = docker_report_at(&endpoint, 20).expect("mock daemon report");
    assert_eq!(report.images.total, 3);
    assert_eq!(report.daemon.version.as_deref(), Some("27.3.1"));
    assert!(report.endpoint.starts_with("unix://"));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests.iter().all(|r| r.starts_with("GET ")),
        "read-only: only GET requests may be sent: {requests:?}"
    );
}

#[test]
fn anonymous_volume_needs_label_and_lowercase_hex() {
    // H1: shape alone is not proof. Hand-named lowercase hex,
    // uppercase hex with the label, and a compose-labelled volume
    // are all Check-first; only label + lowercase 64-hex is Safe.
    let lower = "a".repeat(64);
    let upper = "A".repeat(64);
    let labelled = "b".repeat(64);
    let df = serde_json::json!({
        "LayersSize": 0,
        "Volumes": [
            {"Name": lower, "Driver": "local", "Mountpoint": "/v/a",
             "Labels": {}, "UsageData": {"Size": 10, "RefCount": 0}},
            {"Name": upper, "Driver": "local", "Mountpoint": "/v/b",
             "Labels": {"com.docker.volume.anonymous": ""},
             "UsageData": {"Size": 10, "RefCount": 0}},
            {"Name": "myapp_pgdata", "Driver": "local", "Mountpoint": "/v/c",
             "Labels": {"com.docker.compose.project": "myapp",
                        "com.docker.compose.volume": "pgdata"},
             "UsageData": {"Size": 10, "RefCount": 0}},
            {"Name": labelled, "Driver": "local", "Mountpoint": "/v/d",
             "Labels": {"com.docker.volume.anonymous": ""},
             "UsageData": {"Size": 10, "RefCount": 0}},
        ],
    })
    .to_string();
    let report = report_from_json(VERSION, &df, 20).unwrap();
    let by_name = |name: &str| report.top_volumes.iter().find(|v| v.name == name).unwrap();
    assert_eq!(by_name(&lower).verdict, Verdict::NeedsDecision);
    assert!(!by_name(&lower).anonymous && !by_name(&lower).anonymous_label);
    assert!(by_name(&lower).reason.contains("pre-23"));
    assert_eq!(by_name(&upper).verdict, Verdict::NeedsDecision);
    assert!(!by_name(&upper).anonymous && by_name(&upper).anonymous_label);
    assert_eq!(by_name("myapp_pgdata").verdict, Verdict::NeedsDecision);
    assert_eq!(by_name(&labelled).verdict, Verdict::Remove);
    assert!(by_name(&labelled).anonymous);
    // Only the proven-anonymous volume counts as reclaimable.
    assert_eq!(report.volumes.reclaimable_bytes, 10);
}

#[test]
fn digest_referenced_image_is_not_dangling() {
    // M1: no tag but a RepoDigests reference = named by content.
    let df = serde_json::json!({
        "LayersSize": 100,
        "Images": [
            {"Id": "sha256:aaaa", "RepoTags": ["<none>:<none>"],
             "RepoDigests": ["myapp@sha256:bbbb"], "Created": 1,
             "Size": 100, "SharedSize": 0, "Containers": 0},
            {"Id": "sha256:cccc", "RepoTags": ["<none>:<none>"],
             "RepoDigests": ["<none>@<none>"], "Created": 1,
             "Size": 100, "SharedSize": 0, "Containers": 0},
        ],
    })
    .to_string();
    let report = report_from_json(VERSION, &df, 20).unwrap();
    let digest_only = report
        .top_images
        .iter()
        .find(|i| i.id == "sha256:aaaa")
        .unwrap();
    assert!(!digest_only.dangling);
    assert_eq!(digest_only.verdict, Verdict::NeedsDecision);
    assert_eq!(digest_only.display_label(), "myapp@sha256:bbbb");
    let truly_dangling = report
        .top_images
        .iter()
        .find(|i| i.id == "sha256:cccc")
        .unwrap();
    assert!(truly_dangling.dangling);
    assert_eq!(truly_dangling.verdict, Verdict::Remove);
    assert!(truly_dangling.repo_digests.is_empty());
}

#[test]
fn missing_safety_fields_are_unknown_check_first() {
    // M4: absent Containers / RefCount / InUse / Shared must not
    // default to the safe value.
    let df = serde_json::json!({
        "LayersSize": 100,
        "Images": [{"Id": "sha256:aaaa", "RepoTags": ["<none>:<none>"],
                    "Created": 1, "Size": 100, "SharedSize": 0}],
        "Volumes": [{"Name": "c".repeat(64), "Driver": "local",
                     "Mountpoint": "/v/x",
                     "Labels": {"com.docker.volume.anonymous": ""},
                     "UsageData": {"Size": 10}}],
        "BuildCache": [
            {"ID": "cache-no-inuse", "Type": "regular", "Description": "x",
             "Shared": false, "Size": 10, "UsageCount": 1},
            {"ID": "cache-no-shared", "Type": "regular", "Description": "x",
             "InUse": false, "Size": 10, "UsageCount": 1},
            {"ID": "cache-known", "Type": "regular", "Description": "x",
             "InUse": false, "Shared": false, "Size": 10, "UsageCount": 1},
        ],
    })
    .to_string();
    let report = report_from_json(VERSION, &df, 20).unwrap();
    assert_eq!(report.top_images[0].containers, None);
    assert_eq!(report.top_images[0].verdict, Verdict::NeedsDecision);
    assert_eq!(report.top_volumes[0].ref_count, None);
    assert_eq!(report.top_volumes[0].verdict, Verdict::NeedsDecision);
    let by_id = |id: &str| report.top_build_cache.iter().find(|c| c.id == id).unwrap();
    assert_eq!(by_id("cache-no-inuse").in_use, None);
    assert_eq!(by_id("cache-no-inuse").verdict, Verdict::NeedsDecision);
    assert_eq!(by_id("cache-no-shared").shared, None);
    assert_eq!(by_id("cache-no-shared").verdict, Verdict::NeedsDecision);
    assert_eq!(by_id("cache-known").verdict, Verdict::Remove);
    assert_eq!(report.build_cache.reclaimable_bytes, 10);
    assert_eq!(report.images.reclaimable_bytes, 0);
    assert_eq!(report.volumes.reclaimable_bytes, 0);
}
