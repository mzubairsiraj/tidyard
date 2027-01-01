//! Phase 3 acceptance: Docker reclaim against a stateful mock
//! daemon over TCP. Asserts exact mutating requests, named-volume
//! refusal (zero requests), re-proof races, shared-cache exclusion,
//! consent, kill switch, error handling and audit. No real Docker
//! daemon is required (or touched).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use tidyard_core::{
    preview_docker_clean, Category, Config, DockerApproval, DockerEndpoint, Executor,
    ExecutorOptions, HistoryStore, PlanAction, Verdict,
};

const IMG: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const CONTAINER: &str = "2222222222222222222222222222222222222222222222222222222222222222";
type RequestHook = Arc<dyn Fn(&str) + Send + Sync>;

const ANON_VOL: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

// ------------------------------------------------------------ mock daemon

#[derive(Default)]
struct MockState {
    /// `/system/df` bodies served in order; the last one repeats.
    dfs: VecDeque<String>,
    /// Exact `"METHOD path"` -> (status, body) for mutating calls.
    routes: HashMap<String, (u16, String)>,
    requests: Vec<String>,
    /// Side effect run when a request key arrives (e.g. replace
    /// the store lock mid-batch).
    on_request: Option<RequestHook>,
}

struct MockDaemon {
    endpoint: DockerEndpoint,
    state: Arc<Mutex<MockState>>,
}

impl MockDaemon {
    fn start(dfs: Vec<String>, routes: HashMap<String, (u16, String)>) -> MockDaemon {
        Self::start_limited(dfs, routes, usize::MAX)
    }

    fn start_with_hook(
        dfs: Vec<String>,
        routes: HashMap<String, (u16, String)>,
        on_request: RequestHook,
    ) -> MockDaemon {
        let daemon = Self::start_limited(dfs, routes, usize::MAX);
        daemon.state.lock().unwrap().on_request = Some(on_request);
        daemon
    }

    /// Serve at most `limit` requests, then drop the listener so
    /// later connects are refused (daemon died mid-batch).
    fn start_limited(
        dfs: Vec<String>,
        routes: HashMap<String, (u16, String)>,
        limit: usize,
    ) -> MockDaemon {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(MockState {
            dfs: dfs.into(),
            routes,
            requests: Vec::new(),
            on_request: None,
        }));
        let server_state = Arc::clone(&state);
        std::thread::spawn(move || {
            let mut served = 0usize;
            while served < limit {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                served += 1;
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
                // "METHOD path HTTP/1.1" -> "METHOD path"
                let key = line
                    .rsplit_once(' ')
                    .map(|(head, _)| head.to_string())
                    .unwrap_or(line);
                let (status, body) = {
                    let mut state = server_state.lock().unwrap();
                    state.requests.push(key.clone());
                    if let Some(hook) = &state.on_request {
                        hook(&key);
                    }
                    if key == "GET /system/df" {
                        let body = if state.dfs.len() > 1 {
                            state.dfs.pop_front().unwrap()
                        } else {
                            state.dfs.front().cloned().unwrap_or_else(|| "{}".into())
                        };
                        (200, body)
                    } else if let Some(route) = state.routes.get(&key) {
                        route.clone()
                    } else {
                        (500, format!(r#"{{"message":"unexpected request {key}"}}"#))
                    }
                };
                let reason = match status {
                    200 => "OK",
                    204 => "No Content",
                    404 => "Not Found",
                    409 => "Conflict",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
            // Listener drops here: later connects are refused.
        });
        MockDaemon {
            endpoint: DockerEndpoint::Tcp(addr.to_string()),
            state,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }

    fn mutating(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter(|r| !r.starts_with("GET "))
            .collect()
    }
}

// ---------------------------------------------------------------- fixtures

/// One `/system/df` body. Defaults: dangling image (0 containers),
/// exited container, anonymous volume (ref 0), two dangling cache
/// records, one Shared cache record, one tagged image, one named
/// volume — the last three must never be touched.
#[derive(Clone)]
struct Df {
    image_tags: Vec<String>,
    image_digests: Vec<String>,
    image_containers: i64,
    container_state: String,
    volume_refs: i64,
    volume_labels: serde_json::Value,
    cache_type: String,
    cache: Vec<(String, Option<bool>, Option<bool>, u64)>, // id, in_use, shared, size
    include_image: bool,
    include_container: bool,
    include_volume: bool,
}

impl Default for Df {
    fn default() -> Self {
        Df {
            image_tags: vec!["<none>:<none>".into()],
            image_digests: vec!["<none>@<none>".into()],
            image_containers: 0,
            container_state: "exited".into(),
            volume_refs: 0,
            volume_labels: serde_json::json!({"com.docker.volume.anonymous": ""}),
            cache_type: "regular".into(),
            cache: vec![
                ("cache-a".into(), Some(false), Some(false), 300),
                ("cache-b".into(), Some(false), Some(false), 200),
                ("cache-shared".into(), Some(false), Some(true), 9_999),
            ],
            include_image: true,
            include_container: true,
            include_volume: true,
        }
    }
}

impl Df {
    fn json(&self) -> String {
        let mut images = vec![serde_json::json!({
            "Id": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "RepoTags": ["postgres:16"], "Created": 1, "Size": 700, "SharedSize": 0,
            "Containers": 0,
        })];
        if self.include_image {
            images.push(serde_json::json!({
                "Id": IMG, "RepoTags": self.image_tags,
                "RepoDigests": self.image_digests, "Created": 1,
                "Size": 1000, "SharedSize": 400, "Containers": self.image_containers,
            }));
        }
        let containers = if self.include_container {
            vec![serde_json::json!({
                "Id": CONTAINER, "Names": ["/old-job"], "Image": "myapp:latest",
                "Created": 1, "State": self.container_state, "Status": "Exited",
                "SizeRw": 500, "SizeRootFs": 1500,
            })]
        } else {
            Vec::new()
        };
        let mut volumes = vec![serde_json::json!({
            "Name": "old_project_data", "Driver": "local",
            "Mountpoint": "/var/lib/docker/volumes/old_project_data/_data",
            "UsageData": {"Size": 5000, "RefCount": 0},
        })];
        if self.include_volume {
            volumes.push(serde_json::json!({
                "Name": ANON_VOL, "Driver": "local",
                "Labels": self.volume_labels,
                "Mountpoint": "/var/lib/docker/volumes/anon/_data",
                "UsageData": {"Size": 250, "RefCount": self.volume_refs},
            }));
        }
        let cache: Vec<_> = self
            .cache
            .iter()
            .map(|(id, in_use, shared, size)| {
                let mut record = serde_json::json!({
                    "ID": id, "Type": self.cache_type,
                    "Description": "mount / from exec",
                    "Size": size,
                    "CreatedAt": "2024-11-11T10:00:00Z",
                    "LastUsedAt": "2024-11-21T10:00:00Z", "UsageCount": 1,
                });
                if let Some(in_use) = in_use {
                    record["InUse"] = serde_json::json!(in_use);
                }
                if let Some(shared) = shared {
                    record["Shared"] = serde_json::json!(shared);
                }
                record
            })
            .collect();
        serde_json::json!({
            "LayersSize": 4200, "Images": images, "Containers": containers,
            "Volumes": volumes, "BuildCache": cache,
        })
        .to_string()
    }
}

fn action(category: Category, item_id: &str, path_or_ref: &str, est: u64) -> PlanAction {
    PlanAction {
        order: 1,
        item_id: item_id.to_string(),
        category,
        category_label: category.label().to_string(),
        path_or_ref: path_or_ref.to_string(),
        project: None,
        agent: None,
        verdict: Verdict::Remove,
        reasons: vec!["proven".into()],
        est_bytes: est,
        est_is_estimate: true,
        action_kind: "docker_api".into(),
        command: "display only".into(),
    }
}

fn cache_action(id: &str, est: u64) -> PlanAction {
    action(
        Category::DockerBuildCache,
        &format!("docker:build-cache:{id}"),
        &format!("docker:build-cache:{id}"),
        est,
    )
}
fn image_action() -> PlanAction {
    action(
        Category::DockerImage,
        &format!("docker:image:{IMG}"),
        "docker:image:<dangling>",
        600,
    )
}
fn container_action() -> PlanAction {
    action(
        Category::DockerContainer,
        &format!("docker:container:{CONTAINER}"),
        "docker:container:old-job",
        500,
    )
}
fn volume_action(name: &str) -> PlanAction {
    action(
        Category::DockerVolume,
        &format!("docker:volume:{name}"),
        &format!("docker:volume:{name}"),
        250,
    )
}

fn prune_route(id: &str) -> String {
    format!("POST /build/prune?filters=%7B%22id%22%3A%5B%22{id}%22%5D%7D")
}

fn happy_routes() -> HashMap<String, (u16, String)> {
    HashMap::from([
        (
            prune_route("cache-a"),
            (
                200,
                r#"{"CachesDeleted":["cache-a"],"SpaceReclaimed":10000}"#.to_string(),
            ),
        ),
        (
            prune_route("cache-b"),
            (
                200,
                r#"{"CachesDeleted":["cache-b"],"SpaceReclaimed":2345}"#.to_string(),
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
    ])
}

struct Harness {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    executor: Executor,
}

fn harness(config: &Config) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
    let root = dir.path().join("quarantine");
    let executor = Executor::open(
        root.clone(),
        store,
        config,
        ExecutorOptions::from_config(config),
    )
    .unwrap();
    Harness {
        _dir: dir,
        root,
        executor,
    }
}

fn approve(actions: &[PlanAction]) -> DockerApproval {
    DockerApproval::approve_irreversible(actions.iter().map(|a| a.item_id.clone()))
}

fn statuses(report: &tidyard_core::DockerCleanReport) -> Vec<&str> {
    report.outcomes.iter().map(|o| o.status.as_str()).collect()
}

// ------------------------------------------------------------------- tests

#[test]
fn happy_path_exact_requests_measured_bytes_and_audit() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![
        cache_action("cache-a", 300),
        cache_action("cache-b", 200),
        image_action(),
        container_action(),
        volume_action(ANON_VOL),
    ];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);

    assert_eq!(statuses(&report), vec!["deleted"; 5], "{report:?}");
    assert!(report.irreversible && !report.dry_run);
    // Exact request sequence: fresh df before the cache group
    // (one id-filtered prune per approved record) and immediately
    // before each single mutating call.
    assert_eq!(
        daemon.requests(),
        vec![
            "GET /system/df",
            &prune_route("cache-a"),
            &prune_route("cache-b"),
            "GET /system/df",
            &format!("DELETE /images/{IMG}?noprune=1"),
            "GET /system/df",
            &format!("DELETE /containers/{CONTAINER}"),
            "GET /system/df",
            &format!("DELETE /volumes/{ANON_VOL}"),
        ]
    );
    for request in daemon.mutating() {
        assert!(!request.contains("force"), "no force ever: {request}");
        assert!(!request.contains("v="), "no volumes flag: {request}");
        assert!(!request.contains("all"), "no prune-all: {request}");
        assert!(
            !request.contains("old_project_data"),
            "named volume untouched: {request}"
        );
        assert!(
            !request.contains("cache-shared"),
            "shared cache untouched: {request}"
        );
    }
    // Display labels a person can recognise, not bare hashes.
    assert_eq!(
        report.outcomes[3].display_label,
        "old-job (myapp:latest, exited)"
    );
    assert!(report.outcomes[2]
        .display_label
        .starts_with("unnamed image sha256:"));
    assert!(report.outcomes[4]
        .display_label
        .starts_with("unnamed saved data "));
    assert!(report.outcomes[0]
        .display_label
        .contains("mount / from exec"));
    // Measured vs estimate kept separate; measured is the sum of
    // the per-record prune calls, on the total/group row only.
    assert_eq!(report.totals.measured_space_reclaimed_bytes, Some(12_345));
    assert_eq!(report.totals.est_bytes, 300 + 200 + 600 + 500 + 250);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("vhdx") || n.contains("disk file")),
        "vhdx caveat present: {:?}",
        report.notes
    );

    // Audit: preflight + one row per outcome + prune group row with
    // the measured bytes; per-item rows carry no freed-bytes claim.
    let audit = h.executor.list_audit(50).unwrap();
    let docker_rows: Vec<_> = audit
        .iter()
        .filter(|r| r.action == "docker-clean")
        .collect();
    assert_eq!(docker_rows.len(), 6, "{docker_rows:?}");
    let group = docker_rows
        .iter()
        .find(|r| r.target == "docker:build-cache:prune")
        .expect("prune group audit row");
    assert_eq!(group.bytes_freed, Some(12_345));
    let group_detail: serde_json::Value =
        serde_json::from_str(group.detail_json.as_deref().unwrap()).unwrap();
    assert_eq!(group_detail["measured_space_reclaimed_bytes"], 12_345);
    assert_eq!(
        group_detail["extra_deleted_ids"].as_array().unwrap().len(),
        0
    );
    assert_eq!(group_detail["requests"].as_array().unwrap().len(), 2);
    for row in docker_rows
        .iter()
        .filter(|r| r.target != "docker:build-cache:prune")
    {
        assert_eq!(
            row.bytes_freed, None,
            "estimates are not freed bytes: {row:?}"
        );
        assert_eq!(row.result.as_deref(), Some("ok"));
        let detail: serde_json::Value =
            serde_json::from_str(row.detail_json.as_deref().unwrap()).unwrap();
        assert_eq!(detail["irreversible"], true);
        assert_eq!(detail["est_is_estimate"], true);
        assert!(detail["request"].as_str().is_some());
        assert!(detail["display_label"]
            .as_str()
            .is_some_and(|l| !l.is_empty()));
        assert!(
            detail.get("measured_space_reclaimed_bytes").is_none(),
            "measured bytes only on the group row: {detail}"
        );
    }
}

#[test]
fn named_volume_is_refused_before_any_daemon_contact() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    // Hand-built action claiming REMOVE + full irreversible approval:
    // still refused, by shape, with zero requests.
    let actions = vec![volume_action("old_project_data")];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["excluded"]);
    assert!(report.outcomes[0].plain_reason.contains("never deleted"));
    assert!(
        daemon.requests().is_empty(),
        "named volume must not even reach the daemon: {:?}",
        daemon.requests()
    );
    let audit = h.executor.list_audit(10).unwrap();
    assert!(audit
        .iter()
        .any(|r| r.action == "docker-clean" && r.result.as_deref() == Some("refused")));
}

#[test]
fn mixed_batch_never_deletes_named_volume_but_continues() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![volume_action("myapp_pgdata"), container_action()];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["excluded", "deleted"]);
    assert!(
        daemon
            .mutating()
            .iter()
            .all(|r| !r.starts_with("DELETE /volumes/")),
        "no volume DELETE at all: {:?}",
        daemon.requests()
    );
}

#[test]
fn consent_required_and_subset_approval() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![image_action(), container_action()];
    let config = Config::default();

    // No approval through the executor: dry-run, GETs only.
    let mut h = harness(&config);
    let report = h.executor.execute_docker(&actions, None, &daemon.endpoint);
    assert!(report.dry_run);
    assert_eq!(statuses(&report), vec!["would-delete", "would-delete"]);
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());

    // Standalone preview: same, and no store/audit involved.
    let report = preview_docker_clean(&actions, &config, &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["would-delete", "would-delete"]);
    assert!(daemon.mutating().is_empty());

    // Subset approval: the rest is not-approved and untouched.
    let approval = DockerApproval::approve_irreversible([actions[0].item_id.clone()]);
    let report = h
        .executor
        .execute_docker(&actions, Some(&approval), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted", "not-approved"]);
    assert_eq!(
        daemon.mutating(),
        vec![format!("DELETE /images/{IMG}?noprune=1")]
    );
}

#[test]
fn reproof_races_skip_in_use_tagged_running_referenced() {
    let df = Df {
        image_containers: 2,
        container_state: "running".into(),
        volume_refs: 1,
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![image_action(), container_action(), volume_action(ANON_VOL)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "skipped", "skipped"]);
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());
    assert!(report.outcomes[0].plain_reason.contains("using this image"));
    assert!(report.outcomes[1].plain_reason.contains("running"));
    assert!(report.outcomes[2]
        .plain_reason
        .contains("using this saved data"));

    // Became tagged since the scan: skipped, never deleted.
    let df = Df {
        image_tags: vec!["myapp:latest".into()],
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![image_action()];
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped"]);
    assert!(daemon.mutating().is_empty());

    // Unknown container usage (-1): unknown = unsafe.
    let df = Df {
        image_containers: -1,
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped"]);
    assert!(daemon.mutating().is_empty());
}

#[test]
fn cache_shared_excluded_and_group_scope_rules() {
    // Shared record present + approved dangling records: prune runs
    // (no `all`), shared stays. An approved record that is Shared
    // at re-proof is skipped individually.
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![
        cache_action("cache-a", 300),
        cache_action("cache-b", 200),
        cache_action("cache-shared", 9_999),
    ];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted", "deleted", "skipped"]);
    assert!(report.outcomes[2].plain_reason.contains("shared"));
    assert_eq!(
        daemon.mutating(),
        vec![prune_route("cache-a"), prune_route("cache-b")]
    );

    // Unapproved dangling record exists (cache-b): the id filter
    // scopes the prune to the one approved record, so it deletes
    // exactly that and never touches the unapproved record.
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![cache_action("cache-a", 300)]; // cache-b unapproved
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted"]);
    assert_eq!(daemon.mutating(), vec![prune_route("cache-a")]);

    // Record became in-use: skipped; the still-dangling approved
    // record is pruned.
    let df = Df {
        cache: vec![
            ("cache-a".into(), Some(true), Some(false), 300),
            ("cache-b".into(), Some(false), Some(false), 200),
        ],
        ..Df::default()
    };
    let mut routes = happy_routes();
    routes.insert(
        prune_route("cache-b"),
        (
            200,
            r#"{"CachesDeleted":["cache-b"],"SpaceReclaimed":200}"#.into(),
        ),
    );
    let daemon = MockDaemon::start(vec![df.json()], routes);
    let actions = vec![cache_action("cache-a", 300), cache_action("cache-b", 200)];
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "deleted"]);
    assert_eq!(report.totals.measured_space_reclaimed_bytes, Some(200));
}

#[test]
fn errors_409_404_500_and_already_gone() {
    let mut routes = happy_routes();
    routes.insert(
        format!("DELETE /images/{IMG}?noprune=1"),
        (
            409,
            r#"{"message":"image is being used by running container"}"#.into(),
        ),
    );
    routes.insert(
        format!("DELETE /containers/{CONTAINER}"),
        (404, r#"{"message":"No such container"}"#.into()),
    );
    routes.insert(
        format!("DELETE /volumes/{ANON_VOL}"),
        (500, r#"{"message":"driver failed"}"#.into()),
    );
    let daemon = MockDaemon::start(vec![Df::default().json()], routes);
    let actions = vec![image_action(), container_action(), volume_action(ANON_VOL)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    // Partial failure: each outcome reported, batch continued.
    assert_eq!(statuses(&report), vec!["skipped", "already-gone", "failed"]);
    assert_eq!(report.totals.failed, 1);

    // Absent at re-proof: already-gone without any DELETE.
    let df = Df {
        include_image: false,
        include_container: false,
        include_volume: false,
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(
        statuses(&report),
        vec!["already-gone", "already-gone", "already-gone"]
    );
    assert!(daemon.mutating().is_empty());
}

#[test]
fn malformed_prune_response_is_failed_not_claimed() {
    let mut routes = happy_routes();
    routes.insert(prune_route("cache-a"), (200, "not json".into()));
    routes.insert(prune_route("cache-b"), (200, "not json".into()));
    let daemon = MockDaemon::start(vec![Df::default().json()], routes);
    let actions = vec![cache_action("cache-a", 300), cache_action("cache-b", 200)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["failed", "failed"]);
    assert_eq!(report.totals.measured_space_reclaimed_bytes, None);
    assert!(report.outcomes[0]
        .warnings
        .iter()
        .any(|w| w.contains("may have been deleted")));
}

#[test]
fn daemon_unreachable_and_dying_mid_batch() {
    // Unreachable from the start: everything skipped plainly.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let endpoint = DockerEndpoint::Tcp(addr.to_string());
    let actions = vec![image_action(), container_action()];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "skipped"]);
    assert!(report.notes.iter().any(|n| n.contains("unreachable")));

    // Daemon dies after the first delete (df + DELETE = 2 requests):
    // completed action stands, the rest skip.
    let daemon = MockDaemon::start_limited(vec![Df::default().json()], happy_routes(), 2);
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted", "skipped"]);
    assert!(report.outcomes[1].plain_reason.contains("not reachable"));
}

#[test]
fn kill_switch_refuses_with_audit_and_no_requests() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let config = Config {
        reclaim_enabled: false,
        ..Config::default()
    };
    let actions = vec![image_action(), cache_action("cache-a", 300)];
    let mut h = harness(&config);
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "skipped"]);
    assert!(report.outcomes[0].plain_reason.contains("kill switch"));
    assert!(daemon.requests().is_empty(), "{:?}", daemon.requests());
    let audit = h.executor.list_audit(10).unwrap();
    assert_eq!(
        audit.iter().filter(|r| r.action == "docker-clean").count(),
        2,
        "kill-switch refusals are audit-logged"
    );

    // Preview under the kill switch reports would-skip.
    let report = preview_docker_clean(&actions, &config, &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "skipped"]);
    assert!(daemon.requests().is_empty());
}

#[test]
fn identity_refusals_never_reach_daemon() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let mut check_first = image_action();
    check_first.verdict = Verdict::NeedsDecision;
    let mut fs_action = image_action();
    fs_action.action_kind = "quarantine_move".into();
    let malformed = action(
        Category::DockerImage,
        "docker:image:../../etc",
        "docker:image:<dangling>",
        1,
    );
    let mismatch = action(
        Category::DockerContainer,
        &format!("docker:image:sha256:{}", "b".repeat(64)),
        "docker:image:<dangling>",
        1,
    );
    let actions = vec![check_first, fs_action, malformed, mismatch];
    // Distinct item ids so dedup does not mask the refusals.
    let mut actions = actions;
    actions[1].item_id = format!("docker:image:sha256:{}", "a".repeat(64));
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["excluded"; 4], "{report:?}");
    assert!(daemon.requests().is_empty(), "{:?}", daemon.requests());
}

#[test]
fn duplicate_actions_are_covered_not_double_deleted() {
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![container_action(), container_action()];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted", "skipped"]);
    assert_eq!(
        daemon.mutating(),
        vec![format!("DELETE /containers/{CONTAINER}")]
    );
    assert_eq!(report.totals.est_bytes, 500, "no double count");
}

#[test]
fn unlabelled_hex_volume_is_skipped_and_uppercase_excluded() {
    // H1: lowercase hex without Docker's anonymous label (hand-
    // named or pre-23) reaches re-proof but is never deleted.
    let df = Df {
        volume_labels: serde_json::json!({}),
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![volume_action(ANON_VOL)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped"]);
    assert!(report.outcomes[0].plain_reason.contains("does not mark"));
    assert!(daemon.mutating().is_empty(), "{:?}", daemon.requests());

    // Compose-labelled hex name: also not anonymous proof.
    let df = Df {
        volume_labels: serde_json::json!({"com.docker.compose.project": "myapp"}),
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped"]);
    assert!(daemon.mutating().is_empty());

    // Uppercase hex: excluded by shape before any daemon contact.
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![volume_action(&"A".repeat(64))];
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["excluded"]);
    assert!(daemon.requests().is_empty(), "{:?}", daemon.requests());
}

#[test]
fn digest_referenced_image_is_skipped_at_reproof() {
    // M1: untagged but RepoDigests-referenced is not dangling.
    let df = Df {
        image_digests: vec!["myapp@sha256:bbbb".into()],
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![image_action()];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped"]);
    assert!(report.outcomes[0].plain_reason.contains("digest"));
    assert_eq!(report.outcomes[0].display_label, "myapp@sha256:bbbb");
    assert!(daemon.mutating().is_empty());
}

#[test]
fn unknown_cache_safety_fields_skip() {
    // M4: missing InUse/Shared is unknown, never Safe.
    let df = Df {
        cache: vec![
            ("cache-a".into(), None, Some(false), 300),
            ("cache-b".into(), Some(false), None, 200),
        ],
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![cache_action("cache-a", 300), cache_action("cache-b", 200)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["skipped", "skipped"]);
    assert!(report.outcomes[0].plain_reason.contains("did not say"));
    assert!(daemon.mutating().is_empty());
}

#[test]
fn prune_extras_are_noted_by_id() {
    // M2 honesty: if the daemon deletes outside the id scope, the
    // extra is named in the report/audit, not silently absorbed.
    let mut routes = happy_routes();
    routes.insert(
        prune_route("cache-a"),
        (
            200,
            r#"{"CachesDeleted":["cache-a","cache-extra"],"SpaceReclaimed":999}"#.into(),
        ),
    );
    let daemon = MockDaemon::start(vec![Df::default().json()], routes);
    let actions = vec![cache_action("cache-a", 300)];
    let mut h = harness(&Config::default());
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted"]);
    assert!(
        report.notes.iter().any(|n| n.contains("cache-extra")),
        "extra noted by id: {:?}",
        report.notes
    );
    let audit = h.executor.list_audit(10).unwrap();
    let group = audit
        .iter()
        .find(|r| r.target == "docker:build-cache:prune")
        .unwrap();
    let detail: serde_json::Value =
        serde_json::from_str(group.detail_json.as_deref().unwrap()).unwrap();
    assert_eq!(detail["extra_deleted_ids"][0], "cache-extra");
}

#[test]
fn cache_mount_plain_clause_in_preview() {
    let df = Df {
        cache_type: "exec.cachemount".into(),
        cache: vec![("cache-a".into(), Some(false), Some(false), 300)],
        ..Df::default()
    };
    let daemon = MockDaemon::start(vec![df.json()], happy_routes());
    let actions = vec![cache_action("cache-a", 300)];
    let report = preview_docker_clean(&actions, &Config::default(), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["would-delete"]);
    assert!(
        report.outcomes[0]
            .plain_reason
            .contains("saved build cache folder"),
        "{}",
        report.outcomes[0].plain_reason
    );
    assert!(daemon.mutating().is_empty());
}

#[test]
fn lock_replacement_mid_batch_stops_next_action() {
    // Lock is revalidated per Docker action: replacing the lock
    // record during the first delete stops the second action.
    let mut h = harness(&Config::default());
    let lock_path = h.root.join(".tidyard-lock");
    let hook = Arc::new(move |key: &str| {
        if key.starts_with("DELETE /containers/") {
            std::fs::write(&lock_path, "pid=1\ntoken=someone-else\n").unwrap();
        }
    });
    let daemon = MockDaemon::start_with_hook(vec![Df::default().json()], happy_routes(), hook);
    let actions = vec![container_action(), image_action()];
    let report = h
        .executor
        .execute_docker(&actions, Some(&approve(&actions)), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["deleted", "skipped"], "{report:?}");
    assert!(report.outcomes[1].plain_reason.contains("safety lock"));
    assert_eq!(
        daemon.mutating(),
        vec![format!("DELETE /containers/{CONTAINER}")]
    );
}

#[test]
fn aborted_batch_is_audit_logged() {
    // Lock already replaced before the batch: abort, no daemon
    // contact, and the aborted outcomes land in the audit log.
    let mut h = harness(&Config::default());
    std::fs::write(h.root.join(".tidyard-lock"), "pid=1\ntoken=someone-else\n").unwrap();
    let daemon = MockDaemon::start(vec![Df::default().json()], happy_routes());
    let actions = vec![image_action(), container_action()];
    let approval = DockerApproval::approve_irreversible([actions[0].item_id.clone()]);
    let report = h
        .executor
        .execute_docker(&actions, Some(&approval), &daemon.endpoint);
    assert_eq!(statuses(&report), vec!["failed", "not-approved"]);
    assert!(report.batch_id.is_some());
    assert!(daemon.requests().is_empty(), "{:?}", daemon.requests());
    let audit = h.executor.list_audit(10).unwrap();
    let docker_rows: Vec<_> = audit
        .iter()
        .filter(|r| r.action == "docker-clean")
        .collect();
    assert_eq!(docker_rows.len(), 2, "{docker_rows:?}");
    assert!(docker_rows
        .iter()
        .any(|r| r.result.as_deref() == Some("failed")));
    let detail: serde_json::Value =
        serde_json::from_str(docker_rows[0].detail_json.as_deref().unwrap()).unwrap();
    assert!(detail["display_label"].as_str().is_some());
    assert!(detail["endpoint"].as_str().is_some());
}
