//! Phase 2 acceptance: fixture yard → plan → dry-run (nothing moved)
//! → approved execute quarantines only Safe items, with re-proof
//! catching changes between scan and clean. Unix-only fixtures
//! (touch backdating, real process cwd, git worktrees), like the
//! Phase 3 plan tests.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tidyard_core::config::OsKind;
use tidyard_core::{
    build_plan, discover, preview_clean_with_options, BatchApproval, Category, Config,
    DiscoveryOptions, Executor, ExecutorOptions, HistoryStore, HookPoint, PlanAction,
    ProcessSnapshot, RestoreOptions, Verdict,
};

fn preview_clean(actions: &[PlanAction], options: &ExecutorOptions) -> tidyard_core::CleanReport {
    preview_clean_with_options(actions, options, None)
}

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn backdate(path: &Path, days_ago: i64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let epoch = now - days_ago * 86_400;
    let out = Command::new("touch")
        .args(["-d", &format!("@{epoch}")])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "touch {path:?}");
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Tidyard Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Fixture home (mirrors the plan fixture, plus a pnpm store):
///   projects/old/node_modules, target (90d)  -> Safe
///   projects/active (git main) node_modules  -> In use — keep
///   .cache/uv, .cache/act (90d)             -> Safe
///   .claude (90d)                           -> Check first, never offered
///   .pnpm-store (90d)                       -> planned Safe, executor-excluded (D6)
///   .npm (fresh)                            -> recent cache, keep
fn fixture_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 10_000);
    write(&h.join("projects/old/target/debug/app"), 8_000);
    write(&h.join("projects/old/src/main.rs"), 100);

    let active = h.join("projects/active");
    write(&active.join("src/main.rs"), 100);
    write(&active.join("node_modules/dep/index.js"), 6_000);
    git(&active, &["init", "-b", "main"]);
    git(&active, &["add", "src/main.rs"]);
    git(&active, &["commit", "-m", "init"]);

    write(&h.join(".cache/uv/pkg.whl"), 4_000);
    write(&h.join(".cache/act/image.tar"), 7_000);
    write(&h.join(".claude/projects/session.jsonl"), 2_000);
    write(&h.join(".pnpm-store/v3/files/blob"), 9_000);
    write(&h.join(".npm/_cacache/blob"), 1_000);

    for rel in [
        "projects/old/node_modules",
        "projects/old/target",
        ".cache/uv",
        ".cache/act",
        ".claude",
        ".pnpm-store",
    ] {
        backdate(&h.join(rel), 90);
    }
    home
}

fn config(home: &Path) -> Config {
    Config {
        roots: vec![home.join("projects")],
        ..Default::default()
    }
}

fn options(config: &Config) -> ExecutorOptions {
    // Deterministic complete process snapshot; the real-process
    // test overrides with no seam.
    ExecutorOptions::from_config(config)
        .with_process_snapshot(Ok(ProcessSnapshot::complete(Vec::new())))
}

fn plan_actions(home: &Path, config: &Config) -> Vec<PlanAction> {
    let report = discover(&DiscoveryOptions {
        home: home.to_path_buf(),
        os: OsKind::Linux,
        config: config.clone(),
        include_docker: false,
        docker_top_n: 20,
        process_snapshot: Some(Ok(tidyard_core::ProcessSnapshot::complete(Vec::new()))),
    });
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    build_plan(&report.items, now)
        .actions
        .into_iter()
        .filter(|a| a.action_kind == "quarantine_move")
        .collect()
}

fn open_executor(home: &Path, config: &Config) -> Executor {
    let store = HistoryStore::open(&home.join("data/history.db")).unwrap();
    Executor::open(home.join("data/quarantine"), store, config, options(config)).unwrap()
}

fn action_for(path: &Path, category: Category) -> PlanAction {
    PlanAction {
        order: 1,
        item_id: format!("fs:{}", path.display()),
        category,
        category_label: category.label().to_string(),
        path_or_ref: path.display().to_string(),
        project: None,
        agent: None,
        verdict: Verdict::Remove,
        reasons: vec!["proven".into()],
        est_bytes: 0,
        est_is_estimate: true,
        action_kind: "quarantine_move".into(),
        command: "tidyard quarantine move".into(),
    }
}

#[test]
fn fixture_yard_dry_run_then_execute_only_safe() {
    let home = fixture_home();
    let h = home.path();
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);
    // 4 Safe + pnpm store (planned, but D6-excluded by the executor).
    assert_eq!(actions.len(), 5, "actions: {actions:?}");
    assert!(actions.iter().all(|a| !a.path_or_ref.contains(".claude")));
    assert!(actions.iter().all(|a| !a.path_or_ref.contains("active")));

    // Dry-run preview: deletes/moves nothing, creates no store.
    let preview = preview_clean(&actions, &options(&cfg));
    assert!(preview.dry_run);
    assert_eq!(preview.totals.would_quarantine, 4, "{preview:?}");
    assert_eq!(
        preview.totals.excluded, 1,
        "pnpm store excluded: {preview:?}"
    );
    assert_eq!(preview.totals.freed_now_bytes, 0);
    assert!(preview.totals.apparent_bytes > 0);
    assert!(preview.totals.allocated_bytes > 0);
    assert_eq!(
        preview.totals.reclaimable_est_bytes,
        preview.totals.allocated_bytes
    );
    assert!(!h.join("data").exists(), "dry-run must create no store");
    for rel in [
        "projects/old/node_modules/dep/index.js",
        ".cache/uv/pkg.whl",
        ".pnpm-store/v3/files/blob",
    ] {
        assert!(h.join(rel).exists(), "{rel} must survive dry-run");
    }

    // No approval token through an open executor: still dry-run only.
    let mut executor = open_executor(h, &cfg);
    let dry = executor.execute(&actions, None);
    assert!(dry.dry_run);
    assert_eq!(dry.totals.quarantined, 0);
    assert!(h.join("projects/old/node_modules").exists());

    // Approved batch: only Safe items quarantined.
    let approval = BatchApproval::approve_batch(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    assert!(!report.dry_run);
    assert_eq!(report.totals.quarantined, 4, "{report:?}");
    assert_eq!(report.totals.excluded, 1);
    assert_eq!(report.totals.freed_now_bytes, 0);
    for rel in [
        "projects/old/node_modules",
        "projects/old/target",
        ".cache/uv",
        ".cache/act",
    ] {
        assert!(!h.join(rel).exists(), "{rel} should be quarantined");
    }
    for rel in [
        "projects/active/node_modules/dep/index.js",
        ".claude/projects/session.jsonl",
        ".pnpm-store/v3/files/blob",
        ".npm/_cacache/blob",
        "projects/old/src/main.rs",
    ] {
        assert!(h.join(rel).exists(), "{rel} must be untouched");
    }

    // Quarantine list + restore round-trip.
    let listed = executor.list_quarantine().unwrap();
    assert_eq!(listed.items.len(), 4, "problems: {:?}", listed.problems);
    let node_modules = report
        .outcomes
        .iter()
        .find(|o| o.path.contains("old/node_modules"))
        .unwrap();
    let uid = node_modules.uid.clone().expect("uid recorded");
    assert!(node_modules.expires_at_unix.unwrap() > 0);
    let restored = executor.restore(&uid, RestoreOptions::default()).unwrap();
    assert_eq!(
        fs::read(restored.restored_to.join("dep/index.js"))
            .unwrap()
            .len(),
        10_000
    );

    // Audit: dry-run rows, quarantine rows with evidence, exclusion row.
    let audit = executor.list_audit(100).unwrap();
    let count = |action: &str, result: &str| {
        audit
            .iter()
            .filter(|r| r.action == action && r.result.as_deref() == Some(result))
            .count()
    };
    assert_eq!(count("clean", "dry-run"), 4, "audit: {audit:?}");
    assert_eq!(count("quarantine", "ok"), 4);
    assert!(count("clean", "skipped") >= 1, "pnpm exclusion audited");
    assert!(audit.iter().any(|r| {
        r.action == "quarantine"
            && r.detail_json
                .as_deref()
                .map(|d| d.contains("evidence_snapshot") && d.contains("fresh_verdict"))
                .unwrap_or(false)
    }));
}

#[test]
fn approval_subset_and_covered_duplicates() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for proj in ["a", "b"] {
        write(
            &h.join(format!("projects/{proj}/node_modules/dep/index.js")),
            2_000,
        );
        backdate(&h.join(format!("projects/{proj}/node_modules")), 90);
    }
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);
    assert_eq!(actions.len(), 2);
    let mut executor = open_executor(h, &cfg);

    // Approve only the first; add a duplicate of it (covered).
    let mut batch = actions.clone();
    batch.push(actions[0].clone());
    let approval = BatchApproval::approve_batch(vec![actions[0].item_id.clone()]);
    let report = executor.execute(&batch, Some(&approval));
    assert_eq!(report.totals.quarantined, 1, "{report:?}");
    assert_eq!(
        report
            .outcomes
            .iter()
            .filter(|o| o.status == "covered")
            .count(),
        1
    );
    assert_eq!(
        report
            .outcomes
            .iter()
            .filter(|o| o.status == "not-approved")
            .count(),
        1
    );
    let remaining = if actions[0].path_or_ref.contains("/a/") {
        "projects/b/node_modules"
    } else {
        "projects/a/node_modules"
    };
    assert!(h.join(remaining).exists());
}

#[test]
fn reproof_catches_recent_and_env_and_vanished() {
    let home = fixture_home();
    let h = home.path();
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);

    // Turned recent between scan and clean: writing into the item
    // root updates its mtime (the age signal).
    write(&h.join("projects/old/node_modules/new-file.js"), 10);
    // .env appears inside another Safe item.
    write(&h.join(".cache/uv/.env"), 10);
    // A third item vanishes entirely (partial failure; batch continues).
    fs::remove_dir_all(h.join(".cache/act")).unwrap();

    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_batch(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    let outcome = |needle: &str| {
        report
            .outcomes
            .iter()
            .find(|o| o.path.contains(needle))
            .unwrap_or_else(|| panic!("no outcome for {needle}: {report:?}"))
    };
    assert_eq!(outcome("old/node_modules").status, "skipped");
    assert!(outcome("old/node_modules")
        .plain_reason
        .contains("recently"));
    assert_eq!(outcome(".cache/uv").status, "excluded");
    assert!(outcome(".cache/uv").plain_reason.contains("passwords"));
    assert_eq!(outcome(".cache/act").status, "skipped");
    // The untouched Safe item still cleaned; skipped items intact.
    assert_eq!(outcome("old/target").status, "quarantined");
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert!(h.join(".cache/uv/pkg.whl").exists());
}

#[test]
fn reproof_catches_process_inside_item() {
    let home = fixture_home();
    let h = home.path();
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);

    // A real process starts with cwd inside a Safe item after the scan.
    let mut child = Command::new("sleep")
        .arg("30")
        .current_dir(h.join("projects/old/node_modules"))
        .spawn()
        .unwrap();
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        ExecutorOptions::from_config(&cfg), // real process snapshot
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    let _ = child.kill();
    let _ = child.wait();

    let outcome = report
        .outcomes
        .iter()
        .find(|o| o.path.contains("old/node_modules"))
        .unwrap();
    assert_eq!(outcome.status, "skipped", "{outcome:?}");
    assert!(outcome.plain_reason.contains("app is using"));
    assert!(h.join("projects/old/node_modules").exists());
}

#[test]
fn reproof_catches_owner_turned_dirty_or_ignored_env() {
    // Real git fixture: merged + pushed linked worktree (owner REMOVE),
    // so its node_modules re-proves Safe; then the owner turns dirty,
    // then gains an ignored .env — both must skip.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let origin = root.join("origin.git");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    let main = root.join("repo");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-b", "main"]);
    write(&main.join(".gitignore"), 0);
    fs::write(main.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    fs::write(main.join("src.txt"), "base\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-m", "base"]);
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);

    let wt = root.join("wt-feature");
    git(
        &main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", "feature"],
    );
    fs::write(wt.join("feature.txt"), "work\n").unwrap();
    git(&wt, &["add", "feature.txt"]);
    git(&wt, &["commit", "-m", "feature"]);
    git(&wt, &["push", "-u", "origin", "feature"]);
    git(&main, &["merge", "--no-ff", "-m", "merge", "feature"]);
    git(&main, &["push", "origin", "main"]);
    write(&wt.join("node_modules/dep/index.js"), 3_000);

    let cfg = Config::default();
    let action = action_for(&wt.join("node_modules"), Category::NodeModules);
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(
        preview.totals.would_quarantine, 1,
        "owner REMOVE should re-prove Safe: {preview:?}"
    );

    // Owner turns dirty between scan and clean.
    fs::write(wt.join("src.txt"), "changed\n").unwrap();
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert_eq!(preview.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));

    // Clean again, but an ignored .env appears in the worktree.
    git(&wt, &["checkout", "--", "src.txt"]);
    fs::write(wt.join(".env"), "SECRET=redacted\n").unwrap();
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    assert!(wt.join("node_modules").exists());
}

#[test]
fn agent_history_and_pnpm_never_offered_even_hand_approved() {
    let home = fixture_home();
    let h = home.path();
    let cfg = Config {
        allow_check_first_quarantine: true, // D5 on must not matter for D6
        ..config(h)
    };
    let actions = vec![
        action_for(&h.join(".claude"), Category::AgentState),
        action_for(&h.join(".pnpm-store"), Category::PackageCache),
        // Agent history disguised under a regenerable category/path.
        action_for(&h.join(".claude/projects"), Category::BuildOutput),
    ];
    let preview = preview_clean(&actions, &options(&cfg));
    assert!(
        preview.outcomes.iter().all(|o| o.status == "excluded"),
        "{preview:?}"
    );
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_individually(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    assert_eq!(report.totals.quarantined, 0);
    assert_eq!(report.totals.excluded, 3);
    assert!(h.join(".claude/projects/session.jsonl").exists());
    assert!(h.join(".pnpm-store/v3/files/blob").exists());
}

#[test]
fn d5_check_first_only_individually_with_flag_and_sole_blocker() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    write(&h.join("projects/recent/node_modules/dep/index.js"), 2_000);
    // recent: no backdate
    let cfg = config(h);
    let actions = vec![
        action_for(&h.join("projects/old/node_modules"), Category::NodeModules),
        action_for(
            &h.join("projects/recent/node_modules"),
            Category::NodeModules,
        ),
    ];
    let unknown_process = |allow: bool| {
        let cfg = Config {
            allow_check_first_quarantine: allow,
            ..cfg.clone()
        };
        ExecutorOptions::from_config(&cfg)
            .with_process_snapshot(Err("process check unavailable (simulated Windows)".into()))
    };

    // Flag OFF (default): Check-first never cleaned.
    let preview = preview_clean(&actions, &unknown_process(false));
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );

    // Flag ON + batch approval: still never (CLI --yes shape).
    let cfg_d5 = Config {
        allow_check_first_quarantine: true,
        ..cfg.clone()
    };
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg_d5,
        unknown_process(true),
    )
    .unwrap();
    let batch = BatchApproval::approve_batch(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&batch));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(h.join("projects/old/node_modules").exists());

    // Flag ON + individual approval: old item (sole blocker = unknown
    // process) quarantines; recent item still skips.
    let individual = BatchApproval::approve_individually(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&individual));
    assert_eq!(report.totals.quarantined, 1, "{report:?}");
    assert!(!h.join("projects/old/node_modules").exists());
    assert!(h.join("projects/recent/node_modules").exists());
    let recent = &report.outcomes[1];
    assert_eq!(recent.status, "skipped");
}

#[test]
fn kill_switch_refuses_execute_restore_purge_but_list_works() {
    let home = fixture_home();
    let h = home.path();
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);

    // Clean one item with reclaim enabled, then reopen disabled.
    let mut executor = open_executor(h, &cfg);
    let uv = actions
        .iter()
        .find(|a| a.path_or_ref.contains(".cache/uv"))
        .unwrap()
        .clone();
    let one = vec![uv.clone()];
    let approval = BatchApproval::approve_batch(vec![uv.item_id.clone()]);
    let report = executor.execute(&one, Some(&approval));
    assert_eq!(report.totals.quarantined, 1);
    let uid = report.outcomes[0].uid.clone().unwrap();
    drop(executor);

    let disabled = Config {
        reclaim_enabled: false,
        ..cfg.clone()
    };
    let mut executor = open_executor(h, &disabled);
    // List still works.
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 1);
    // Execute refused + audited, nothing moved.
    let rest: Vec<_> = actions
        .iter()
        .filter(|a| !a.path_or_ref.contains(".cache/uv"))
        .cloned()
        .collect();
    let approval =
        BatchApproval::approve_batch(rest.iter().map(|a| a.item_id.clone()).collect::<Vec<_>>());
    let report = executor.execute(&rest, Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(report
        .outcomes
        .iter()
        .filter(|o| o.status == "skipped")
        .all(|o| o.plain_reason.contains("turned off")));
    // Restore + purge-expired refused by the engine kill switch.
    assert!(executor.restore(&uid, RestoreOptions::default()).is_err());
    assert!(executor.purge_expired().is_err());
    let audit = executor.list_audit(100).unwrap();
    assert!(audit
        .iter()
        .any(|r| r.action == "clean" && r.result.as_deref() == Some("skipped")));
}

#[test]
fn store_lock_contention_and_stale_detection() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let cfg = Config::default();
    let root = h.join("data/quarantine");
    let lock_path = root.join(".tidyard-lock");

    // Held OS lock: second executor refused plainly.
    let first = open_executor(h, &cfg);
    assert!(lock_path.exists());
    let lock_record = fs::read_to_string(&lock_path).unwrap();
    let host = lock_record
        .lines()
        .find_map(|l| l.strip_prefix("host="))
        .expect("lock record names the host")
        .to_string();
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let second = Executor::open(root.clone(), store, &cfg, options(&cfg));
    let err = second.err().expect("second open must be refused");
    assert!(err.to_string().contains("already using"), "{err}");
    drop(first);
    // Clean drop truncates the record and releases the OS lock;
    // the file itself stays (unlinking would break flock identity).
    assert_eq!(fs::read_to_string(&lock_path).unwrap(), "");
    let again = open_executor(h, &cfg);
    assert!(again.broke_stale_lock().is_none());
    drop(again);

    // Stale record (dead pid, same host): recovered, reported,
    // audit-logged.
    let mut child = Command::new("true").spawn().unwrap();
    let dead_pid = child.id();
    child.wait().unwrap();
    fs::write(
        &lock_path,
        format!("pid={dead_pid}\ntoken=old\nstarted_at_unix=1\nhost={host}\n"),
    )
    .unwrap();
    let executor = open_executor(h, &cfg);
    assert!(executor.broke_stale_lock().is_some());
    let audit = executor.list_audit(10).unwrap();
    assert!(audit.iter().any(|r| r.action == "store-lock"));
    // The lock file must not appear as a store problem.
    assert!(executor.list_quarantine().unwrap().problems.is_empty());
    drop(executor);

    // Foreign-host record: pid is never trusted locally; the OS
    // lock is the authority and the record is recovered.
    fs::write(
        &lock_path,
        format!(
            "pid={}\ntoken=foreign\nstarted_at_unix=1\nhost=some-other-host\n",
            std::process::id()
        ),
    )
    .unwrap();
    let executor = open_executor(h, &cfg);
    assert!(
        executor
            .broke_stale_lock()
            .map(|r| r.contains("some-other-host"))
            .unwrap_or(false),
        "{:?}",
        executor.broke_stale_lock()
    );
    drop(executor);

    // Live-pid record on this host with no OS lock held (crashed
    // holder + pid reuse, or an older Tidyard): never taken over
    // silently, however old it claims to be.
    fs::write(
        &lock_path,
        format!(
            "pid={}\ntoken=live\nstarted_at_unix=1\nhost={host}\n",
            std::process::id()
        ),
    )
    .unwrap();
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let err = Executor::open(root.clone(), store, &cfg, options(&cfg))
        .err()
        .expect("live-pid record must be refused");
    assert!(err.to_string().contains("still running"), "{err}");
    fs::remove_file(&lock_path).unwrap();

    // Fresh corrupt record: refusal. Old corrupt record: recovered.
    fs::write(&lock_path, "garbage").unwrap();
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    assert!(Executor::open(root.clone(), store, &cfg, options(&cfg)).is_err());
    backdate(&lock_path, 1); // a day old > 3600s stale threshold
    let executor = open_executor(h, &cfg);
    assert!(executor.broke_stale_lock().is_some());
}

// ---------------------------------------------------- review adversarial

#[test]
fn canonical_alias_cannot_disguise_excluded_or_steal_identity() {
    // P1-1: a symlinked ancestor must not disguise agent history
    // or the pnpm store as a build dir, and an alias id must not
    // move the canonical target.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join(".claude/projects/node_modules/dep/index.js"), 2_000);
    write(&h.join(".pnpm-store/pkg/node_modules/dep/index.js"), 2_000);
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    for rel in [
        ".claude/projects/node_modules",
        ".pnpm-store/pkg/node_modules",
        "projects/old/node_modules",
    ] {
        backdate(&h.join(rel), 90);
    }
    std::os::unix::fs::symlink(h.join(".claude/projects"), h.join("alias-claude")).unwrap();
    std::os::unix::fs::symlink(h.join(".pnpm-store/pkg"), h.join("alias-pnpm")).unwrap();
    std::os::unix::fs::symlink(h.join("projects/old"), h.join("alias-old")).unwrap();

    let cfg = config(h);
    let disguised = vec![
        action_for(&h.join("alias-claude/node_modules"), Category::NodeModules),
        action_for(&h.join("alias-pnpm/node_modules"), Category::NodeModules),
    ];
    let preview = preview_clean(&disguised, &options(&cfg));
    assert!(
        preview.outcomes.iter().all(|o| o.status == "excluded"),
        "canonical D6 must exclude disguised items: {preview:?}"
    );

    // Alias id for a Safe canonical target: rejected on identity,
    // and it must not cover the canonical action in dedup.
    let alias = action_for(&h.join("alias-old/node_modules"), Category::NodeModules);
    let canonical = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let preview = preview_clean(&[alias.clone(), canonical.clone()], &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert!(
        preview.outcomes[0].reasons.join(" ").contains("canonical"),
        "{preview:?}"
    );
    assert_eq!(
        preview.outcomes[1].status, "would-quarantine",
        "{preview:?}"
    );
    assert_eq!(preview.totals.would_quarantine, 1);

    // Canonical duplicate dedup (P3): same canonical action twice
    // is covered once, never double-counted.
    let preview = preview_clean(&[canonical.clone(), canonical], &options(&cfg));
    assert_eq!(preview.totals.would_quarantine, 1, "{preview:?}");
    assert_eq!(
        preview
            .outcomes
            .iter()
            .filter(|o| o.status == "covered")
            .count(),
        1
    );
    assert!(h.join("projects/old/node_modules").exists());
}

#[test]
fn nested_excluded_dirs_and_expanded_secrets_are_excluded() {
    // P1-4: nested .git/agent-state/pnpm-store and the expanded
    // secret-name list inside an otherwise Safe item exclude it.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let cases: &[(&str, &str)] = &[
        ("a/node_modules", "pkg/.git/config"),
        ("b/node_modules", ".claude/session.jsonl"),
        ("c/target", "sub/pnpm/store/blob"),
        ("d/node_modules", "id_ecdsa"),
        ("e/node_modules", "vault.kdbx"),
        ("f/node_modules", "prod.env"),
        ("g/node_modules", ".ssh/config"),
        ("h/node_modules", "terraform.tfstate"),
        ("i/node_modules", "server.ppk"),
        ("j/node_modules", ".aws/credentials"),
    ];
    let mut actions = Vec::new();
    for (item, inside) in cases {
        write(&h.join(item).join("dep/index.js"), 1_000);
        write(&h.join(item).join(inside), 10);
        backdate(&h.join(item), 90);
        let category = if item.ends_with("target") {
            Category::RustTarget
        } else {
            Category::NodeModules
        };
        actions.push(action_for(&h.join(item), category));
    }
    let cfg = Config {
        allow_check_first_quarantine: true,
        ..config(h)
    };
    let preview = preview_clean(&actions, &options(&cfg));
    assert!(
        preview.outcomes.iter().all(|o| o.status == "excluded"),
        "{preview:?}"
    );
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_individually(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    for (item, _) in cases {
        assert!(h.join(item).exists(), "{item} must be untouched");
    }
}

fn hook_add_env(src: &Path) {
    let _ = fs::write(src.join(".env"), "SECRET=redacted\n");
}

#[test]
fn pre_move_reproof_catches_env_added_after_reproof() {
    // P1-3 same-volume: .env appears between re-proof and rename.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg).with_pre_move_hook(hook_add_env),
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert_eq!(report.outcomes[0].status, "skipped");
    assert!(
        report.outcomes[0]
            .reasons
            .join(" ")
            .contains("pre-move re-proof"),
        "{report:?}"
    );
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 0);
}

fn hook_swap_dir(src: &Path) {
    let aside = src.with_file_name("node_modules-aside");
    if aside.exists() {
        return;
    }
    fs::rename(src, &aside).unwrap();
    write(&src.join("dep/index.js"), 500);
    backdate(src, 90);
}

#[test]
fn pre_move_reproof_catches_directory_swap_identity() {
    // P1-3: the directory is replaced (new inode) between
    // re-proof and rename; the replacement must not be moved.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg).with_pre_move_hook(hook_swap_dir),
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(
        report.outcomes[0].reasons.join(" ").contains("identity"),
        "{report:?}"
    );
    // Both the replacement and the original (aside) survive.
    assert_eq!(
        fs::read(h.join("projects/old/node_modules/dep/index.js"))
            .unwrap()
            .len(),
        500
    );
    assert_eq!(
        fs::read(h.join("projects/old/node_modules-aside/dep/index.js"))
            .unwrap()
            .len(),
        2_000
    );
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 0);
}

static CROSS_HOOK_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn hook_add_env_on_second_call(src: &Path) {
    let n = CROSS_HOOK_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if n == 1 {
        // Second callback invocation = immediately before the
        // cross-volume source deletion.
        let _ = fs::write(src.join(".env"), "SECRET=redacted\n");
    }
}

#[test]
fn pre_move_cross_volume_recheck_blocks_source_deletion() {
    // P1-3 cross-volume: sensitive content appearing during the
    // copy stops the source deletion; source stays intact and the
    // copy is rolled back (nothing quarantined).
    CROSS_HOOK_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg)
            .with_force_cross_volume(true)
            .with_pre_move_hook(hook_add_env_on_second_call),
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(
        CROSS_HOOK_CALLS.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "callback must run before copy and before source deletion"
    );
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 0);
}

#[test]
fn main_worktree_owner_rule_clean_dirty_ignored_recent() {
    // P2-8 decided rule: main-worktree build dirs are eligible
    // when the owner is clean with no ignored files of value and
    // age/process pass; dirty or ignored owner blocks.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let repo = h.join("repo");
    write(&repo.join("src.txt"), 10);
    fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    write(&repo.join("node_modules/dep/index.js"), 2_000);
    backdate(&repo.join("node_modules"), 90);

    let cfg = Config::default();
    let action = action_for(&repo.join("node_modules"), Category::NodeModules);
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(
        preview.totals.would_quarantine, 1,
        "clean main owner + old + no process = Safe: {preview:?}"
    );

    // Dirty owner blocks.
    fs::write(repo.join("src.txt"), "changed\n").unwrap();
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert_eq!(preview.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));
    git(&repo, &["checkout", "--", "src.txt"]);

    // Ignored sensitive file blocks.
    fs::write(repo.join(".env"), "SECRET=redacted\n").unwrap();
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    fs::remove_file(repo.join(".env")).unwrap();

    // Recent build dir blocks (age proof required for main owner).
    write(&repo.join("node_modules/new.js"), 10);
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped", "{preview:?}");
    assert_eq!(preview.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));

    // Old again: executes, worktree itself untouched.
    backdate(&repo.join("node_modules"), 90);
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 1, "{report:?}");
    assert!(repo.join("src.txt").exists());
    assert!(repo.join(".git").exists());
}

#[test]
fn partial_process_snapshot_downgrades_to_check_first() {
    // P2-5: partial snapshot can prove failure, never a pass.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let partial = ExecutorOptions::from_config(&cfg)
        .with_process_snapshot(Ok(ProcessSnapshot::partial(Vec::new(), 2)));
    let preview = preview_clean(std::slice::from_ref(&action), &partial);
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    assert!(
        preview.outcomes[0]
            .evidence
            .iter()
            .any(|e| e.name == "process" && e.detail.contains("partial")),
        "{preview:?}"
    );
    let preview = preview_clean(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.totals.would_quarantine, 1, "{preview:?}");
}

#[test]
fn scope_roots_exclude_known_locations_outside_roots() {
    // P2-7 at the executor layer: approved but out-of-scope is
    // labelled excluded and never moved.
    let home = fixture_home();
    let h = home.path();
    let cfg = config(h);
    let actions = plan_actions(h, &cfg);
    let roots = vec![h.join("projects")];
    let preview = preview_clean_with_options(&actions, &options(&cfg), Some(&roots));
    let uv = preview
        .outcomes
        .iter()
        .find(|o| o.path.contains(".cache/uv"))
        .unwrap();
    assert_eq!(uv.status, "excluded", "{preview:?}");
    assert!(uv.plain_reason.contains("Outside the folders"));
    assert_eq!(preview.totals.would_quarantine, 2, "{preview:?}");

    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_batch(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute_scoped(&actions, Some(&approval), Some(&roots));
    assert_eq!(report.totals.quarantined, 2, "{report:?}");
    assert!(
        h.join(".cache/uv/pkg.whl").exists(),
        "out of scope untouched"
    );
    assert!(!h.join("projects/old/node_modules").exists());
}

#[test]
fn audit_preflight_aborts_batch_and_restore() {
    // P2-9: unwritable audit log aborts before any mutation.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let mut executor = open_executor(h, &cfg);
    let db = h.join("data/history.db");
    let out = Command::new("sqlite3")
        .arg(&db)
        .arg("DROP TABLE audit;")
        .output()
        .unwrap();
    assert!(out.status.success(), "sqlite3 drop audit");
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert_eq!(report.totals.failed, 1, "{report:?}");
    assert!(report.notes.join(" ").contains("audit"), "{report:?}");
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    drop(executor);

    // Restore/purge-expired also refuse without an audit trail.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    let uid = report.outcomes[0].uid.clone().unwrap();
    let out = Command::new("sqlite3")
        .arg(h.join("data/history.db"))
        .arg("DROP TABLE audit;")
        .output()
        .unwrap();
    assert!(out.status.success());
    let err = executor
        .restore(&uid, RestoreOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains("audit"), "{err}");
    assert!(executor.purge_expired().is_err());
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 1);
}

#[test]
fn lock_token_replacement_aborts_execution() {
    // P1-2 token revalidation: lock record replaced behind our
    // back => batch aborts, nothing moves, list refuses.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let mut executor = open_executor(h, &cfg);
    let lock_path = h.join("data/quarantine/.tidyard-lock");
    fs::write(
        &lock_path,
        "pid=1\ntoken=someone-else\nstarted_at_unix=1\nhost=x\n",
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert_eq!(report.totals.failed, 1, "{report:?}");
    assert!(h.join("projects/old/node_modules").exists());
    assert!(executor.list_quarantine().is_err());
    drop(executor);
    // Drop must not truncate the replacement holder's record.
    assert!(fs::read_to_string(&lock_path)
        .unwrap()
        .contains("someone-else"));
}

#[test]
fn executor_options_are_bound_to_config() {
    // P2-6: options built from a permissive config cannot widen
    // the config the executor was opened with.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/recent/node_modules/dep/index.js"), 2_000);
    // recent: no backdate
    let permissive = Config {
        min_age_days: 0,
        allow_check_first_quarantine: true,
        ..config(h)
    };
    let strict = Config {
        min_age_days: 30,
        allow_check_first_quarantine: false,
        ..config(h)
    };
    let action = action_for(
        &h.join("projects/recent/node_modules"),
        Category::NodeModules,
    );
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &strict,
        ExecutorOptions::from_config(&permissive)
            .with_process_snapshot(Ok(ProcessSnapshot::complete(Vec::new()))),
    )
    .unwrap();
    assert_eq!(executor.options().min_age_days(), 30);
    assert!(!executor.options().allow_check_first_quarantine());
    let approval = BatchApproval::approve_individually(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(h.join("projects/recent/node_modules").exists());
}

#[test]
fn d5_age_is_not_masked_by_remove_owner() {
    // P3: a REMOVE owner bypasses age in the classifier, but D5's
    // sole-blocker rule must still require the age proof — a
    // recent build dir + unknown process check is two blockers.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let origin = root.join("origin.git");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    let main = root.join("repo");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-b", "main"]);
    fs::write(main.join(".gitignore"), "node_modules/\n").unwrap();
    fs::write(main.join("src.txt"), "base\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-m", "base"]);
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);
    let wt = root.join("wt-feature");
    git(
        &main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", "feature"],
    );
    fs::write(wt.join("feature.txt"), "work\n").unwrap();
    git(&wt, &["add", "feature.txt"]);
    git(&wt, &["commit", "-m", "feature"]);
    git(&wt, &["push", "-u", "origin", "feature"]);
    git(&main, &["merge", "--no-ff", "-m", "merge", "feature"]);
    git(&main, &["push", "origin", "main"]);
    // Recent build dir in a REMOVE owner.
    write(&wt.join("node_modules/dep/index.js"), 2_000);

    let cfg = Config {
        allow_check_first_quarantine: true,
        ..Config::default()
    };
    let action = action_for(&wt.join("node_modules"), Category::NodeModules);
    let unknown = ExecutorOptions::from_config(&cfg)
        .with_process_snapshot(Err("process check unavailable (simulated)".into()));
    let store = HistoryStore::open(&root.join("data/history.db")).unwrap();
    let mut executor = Executor::open(root.join("data/quarantine"), store, &cfg, unknown).unwrap();
    let approval = BatchApproval::approve_individually(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(
        report.totals.quarantined, 0,
        "recent + unknown process must not D5-clean: {report:?}"
    );
    assert!(wt.join("node_modules").exists());

    // Old enough: sole blocker is the unknown process check.
    backdate(&wt.join("node_modules"), 90);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 1, "{report:?}");
    assert!(!wt.join("node_modules").exists());
}

// ---------------------------------------------------------- round 2

#[test]
fn copilot_and_sensitive_ancestors_never_offered() {
    // Round 2 M1: .github-copilot / github.copilot-chat agent
    // state and .ssh/.gnupg/.aws/.kube ancestors are excluded
    // even when the item wears a regenerable shape and is
    // individually approved; nested Copilot dirs exclude too.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let items = [
        ".github-copilot/node_modules",
        ".config/Code/User/globalStorage/github.copilot-chat/node_modules",
        ".ssh/node_modules",
        ".gnupg/node_modules",
        ".aws/node_modules",
        ".kube/node_modules",
        "a/node_modules",
        "b/node_modules",
    ];
    for item in items {
        write(&h.join(item).join("dep/index.js"), 1_000);
        backdate(&h.join(item), 90);
    }
    write(&h.join("a/node_modules/.github-copilot/session.jsonl"), 10);
    write(
        &h.join("b/node_modules/github.copilot-chat/session.jsonl"),
        10,
    );
    let actions: Vec<PlanAction> = items
        .iter()
        .map(|item| action_for(&h.join(item), Category::NodeModules))
        .collect();
    let cfg = Config {
        allow_check_first_quarantine: true,
        ..config(h)
    };
    let preview = preview_clean(&actions, &options(&cfg));
    assert!(
        preview.outcomes.iter().all(|o| o.status == "excluded"),
        "{preview:?}"
    );
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_individually(
        actions
            .iter()
            .map(|a| a.item_id.clone())
            .collect::<Vec<_>>(),
    );
    let report = executor.execute(&actions, Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    for item in items {
        assert!(h.join(item).exists(), "{item} must be untouched");
    }
}

#[test]
fn empty_fs_item_id_is_rejected() {
    // Round 2 small: the id "fs:" (the old verbatim empty
    // fallback) must not identity-match any path.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let mut action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    action.item_id = "fs:".to_string();
    let mut executor = open_executor(h, &cfg);
    let approval = BatchApproval::approve_batch(vec!["fs:".to_string()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert_eq!(report.outcomes[0].status, "skipped");
    assert!(h.join("projects/old/node_modules").exists());
}

fn replace_lock_file(lock_path: &Path) {
    let orig = lock_path.with_file_name(".tidyard-lock.orig");
    if orig.exists() {
        return;
    }
    fs::rename(lock_path, &orig).unwrap();
    fs::write(
        lock_path,
        "pid=1\ntoken=someone-else\nstarted_at_unix=1\nhost=x\n",
    )
    .unwrap();
}

fn restore_lock_file(lock_path: &Path) {
    let orig = lock_path.with_file_name(".tidyard-lock.orig");
    fs::remove_file(lock_path).unwrap();
    fs::rename(&orig, lock_path).unwrap();
}

fn hook_replace_lock_pre_move(src: &Path) {
    // src = <home>/projects/old/node_modules
    let home = src.ancestors().nth(3).unwrap();
    replace_lock_file(&home.join("data/quarantine/.tidyard-lock"));
}

fn hook_replace_lock_engine(point: HookPoint, src: &Path, _dst: &Path) {
    // src = <root>/<batch>/<uid>/payload for restore/purge.
    if matches!(
        point,
        HookPoint::BeforeRename | HookPoint::BeforePurgeDelete
    ) {
        let root = src.ancestors().nth(3).unwrap();
        replace_lock_file(&root.join(".tidyard-lock"));
    }
}

#[test]
fn pre_move_lock_replacement_blocks_move() {
    // Round 2 M2: lock replaced during inventory/hashing (after
    // the batch/item entry checks) must stop the rename via the
    // pre-move callback's lock revalidation.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let cfg = config(h);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg).with_pre_move_hook(hook_replace_lock_pre_move),
    )
    .unwrap();
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(
        report.outcomes[0]
            .reasons
            .join(" ")
            .to_ascii_lowercase()
            .contains("lock"),
        "{report:?}"
    );
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    restore_lock_file(&h.join("data/quarantine/.tidyard-lock"));
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 0);
}

fn quarantine_one(h: &Path, cfg: &Config) -> String {
    write(&h.join("projects/old/node_modules/dep/index.js"), 2_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    let action = action_for(&h.join("projects/old/node_modules"), Category::NodeModules);
    let mut executor = open_executor(h, cfg);
    let approval = BatchApproval::approve_batch(vec![action.item_id.clone()]);
    let report = executor.execute(std::slice::from_ref(&action), Some(&approval));
    assert_eq!(report.totals.quarantined, 1, "{report:?}");
    report.outcomes[0].uid.clone().unwrap()
}

#[test]
fn restore_lock_replacement_at_move_time_blocks() {
    // Round 2 M2: lock replaced after restore entry validation,
    // immediately before the rename — the engine mutation guard
    // must refuse, payload stays quarantined and active.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let cfg = config(h);
    let uid = quarantine_one(h, &cfg);
    assert!(!h.join("projects/old/node_modules").exists());

    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg).with_engine_hook(hook_replace_lock_engine),
    )
    .unwrap();
    let err = executor
        .restore(&uid, RestoreOptions::default())
        .unwrap_err();
    assert!(
        err.to_string().to_ascii_lowercase().contains("lock"),
        "{err}"
    );
    assert!(
        !h.join("projects/old/node_modules").exists(),
        "restore must not have moved anything"
    );
    // Put the real lock file back: item is still listed active
    // and a fresh restore succeeds.
    restore_lock_file(&h.join("data/quarantine/.tidyard-lock"));
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 1);
    drop(executor);
    let mut executor = open_executor(h, &cfg);
    executor.restore(&uid, RestoreOptions::default()).unwrap();
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
}

#[test]
fn purge_lock_replacement_before_delete_blocks() {
    // Round 2 M2: lock replaced immediately before the permanent
    // purge deletion must stop it; payload stays intact/active.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let cfg = config(h);
    let _uid = quarantine_one(h, &cfg);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg)
            .with_now_unix(now + 30 * 86_400)
            .with_engine_hook(hook_replace_lock_engine),
    )
    .unwrap();
    let outcome = executor.purge_expired().unwrap();
    assert_eq!(outcome.purged.len(), 0, "{outcome:?}");
    assert_eq!(outcome.failures.len(), 1, "{outcome:?}");
    assert!(
        outcome.failures[0]
            .reason
            .to_ascii_lowercase()
            .contains("lock"),
        "{outcome:?}"
    );
    restore_lock_file(&h.join("data/quarantine/.tidyard-lock"));
    assert_eq!(executor.list_quarantine().unwrap().items.len(), 1);
    drop(executor);
    // With the real lock back (and no adversarial hook), the
    // same purge now succeeds.
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        options(&cfg).with_now_unix(now + 30 * 86_400),
    )
    .unwrap();
    let outcome = executor.purge_expired().unwrap();
    assert_eq!(outcome.purged.len(), 1, "{outcome:?}");
}

// ------------------------------------------------------- Phase 7 / D7

fn encode_project(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Old build dir (dir + file backdated 90d) in a fixture home.
fn d7_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let nm = home.path().join("projects/old/node_modules");
    write(&nm.join("dep/index.js"), 5_000);
    backdate(&nm.join("dep/index.js"), 90);
    backdate(&nm.join("dep"), 90);
    backdate(&nm, 90);
    (home, nm)
}

#[test]
fn d7_executor_reproof_recent_file_and_session_skip_only_when_on() {
    let (home, nm) = d7_fixture();
    let h = home.path();
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    let cfg_on = Config {
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let opts_on = options(&cfg_on).with_agent_home(h.to_path_buf());
    // Quiet at plan time: would quarantine even with D7 on.
    let preview = preview_clean(std::slice::from_ref(&action), &opts_on);
    assert_eq!(preview.totals.would_quarantine, 1, "{preview:?}");

    // A file inside changes after the scan: re-proof skips it
    // as Check first with D7 on, cleans it (preview) with D7 off.
    write(&nm.join("dep/index.js"), 6_000);
    backdate(&nm, 90); // dir mtime stays old; newest file is fresh
    let preview = preview_clean(std::slice::from_ref(&action), &opts_on);
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(preview.outcomes[0].status, "skipped");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    assert!(
        preview.outcomes[0].plain_reason.contains("Check first"),
        "{}",
        preview.outcomes[0].plain_reason
    );
    let cfg_off = config(h);
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg_off).with_agent_home(h.to_path_buf()),
    );
    assert_eq!(
        preview.totals.would_quarantine, 1,
        "D7 off = evidence only: {preview:?}"
    );

    // File quiet again, but a matched Claude session appears:
    // same D7 behaviour via the session signal.
    backdate(&nm.join("dep/index.js"), 90);
    let project = h.join("projects/old").canonicalize().unwrap();
    write(
        &h.join(".claude/projects")
            .join(encode_project(&project))
            .join("session.jsonl"),
        100,
    );
    let preview = preview_clean(std::slice::from_ref(&action), &opts_on);
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert!(
        preview.outcomes[0]
            .plain_reason
            .contains("Claude was active in this project"),
        "{}",
        preview.outcomes[0].plain_reason
    );
    assert!(nm.exists(), "nothing moved in preview");
}

#[test]
fn d7_not_bypassed_by_d5_individual_approval() {
    let (home, nm) = d7_fixture();
    let h = home.path();
    write(&nm.join("dep/index.js"), 6_000); // recent file
    backdate(&nm, 90);
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    // D5 on + D7 on + unknown process (Windows shape) +
    // individually approved: D7 still blocks, because D5's
    // sole-blocker hypothetical runs through the D7 classifier.
    let cfg = Config {
        allow_check_first_quarantine: true,
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg,
        ExecutorOptions::from_config(&cfg)
            .with_process_snapshot(Err("windows unknown".into()))
            .with_agent_home(h.to_path_buf()),
    )
    .unwrap();
    let approval = BatchApproval::approve_individually([action.item_id.clone()]);
    let report = executor.execute(&[action], Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(nm.exists());
}

#[test]
fn lock_probe_positive_skips_at_reproof() {
    let (home, nm) = d7_fixture();
    let h = home.path();
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    let cfg = config(h);
    fn locked(root: &Path) -> Option<std::path::PathBuf> {
        Some(root.join("dep/index.js"))
    }
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg)
            .with_agent_home(h.to_path_buf())
            .with_lock_probe(locked),
    );
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(preview.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));
    assert!(
        preview.outcomes[0]
            .plain_reason
            .contains("An app is using a file in here right now"),
        "{}",
        preview.outcomes[0].plain_reason
    );
    assert!(preview.outcomes[0]
        .evidence
        .iter()
        .any(|e| e.name == "file-lock" && e.status == "fail"));
}

#[test]
fn h1_owner_recent_file_blocks_reproof_and_d5_cannot_bypass_d7() {
    // Clean main worktree, old node_modules, but a committed
    // source file outside the item changed just now (content
    // unchanged, so git stays clean): owner activity must
    // reach re-proof through OwnerWorktreeState (H1).
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let proj = h.join("projects/proj");
    write(&proj.join("src/main.rs"), 100);
    write(&proj.join(".gitignore"), 13);
    fs::write(proj.join(".gitignore"), "node_modules/\n").unwrap();
    write(&proj.join("node_modules/dep/index.js"), 5_000);
    git(&proj, &["init", "-b", "main"]);
    git(&proj, &["add", "src/main.rs", ".gitignore"]);
    git(&proj, &["commit", "-m", "init"]);
    // Backdate everything (incl. .git) 90d, then touch only
    // the source file fresh with identical content.
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 90 * 86_400;
    let out = Command::new("find")
        .arg(&proj)
        .args(["-exec", "touch", "-d", &format!("@{epoch}"), "{}", "+"])
        .output()
        .unwrap();
    assert!(out.status.success(), "find/touch backdate");
    let src = fs::read(proj.join("src/main.rs")).unwrap();
    fs::write(proj.join("src/main.rs"), src).unwrap();
    backdate(&proj.join("node_modules"), 90);

    let nm = proj.join("node_modules");
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    // D7 on: owner-recent downgrades at re-proof.
    let cfg_on = Config {
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg_on).with_agent_home(h.to_path_buf()),
    );
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(
        preview.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    assert!(
        preview.outcomes[0].plain_reason.contains("Check first"),
        "{}",
        preview.outcomes[0].plain_reason
    );
    // D7 off: evidence only, would quarantine.
    let cfg_off = config(h);
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg_off).with_agent_home(h.to_path_buf()),
    );
    assert_eq!(preview.totals.would_quarantine, 1, "{preview:?}");
    // D5 + D7 + unknown process + individually approved:
    // owner activity still blocks (regression).
    let cfg_d5_d7 = Config {
        allow_check_first_quarantine: true,
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let store = HistoryStore::open(&h.join("data/history.db")).unwrap();
    let mut executor = Executor::open(
        h.join("data/quarantine"),
        store,
        &cfg_d5_d7,
        ExecutorOptions::from_config(&cfg_d5_d7)
            .with_process_snapshot(Err("windows unknown".into()))
            .with_agent_home(h.to_path_buf()),
    )
    .unwrap();
    let approval = BatchApproval::approve_individually([action.item_id.clone()]);
    let report = executor.execute(&[action], Some(&approval));
    assert_eq!(report.totals.quarantined, 0, "{report:?}");
    assert!(nm.exists());
}

#[test]
fn m1_agent_state_toggle_governs_executor_session_reproof() {
    // Fresh matched Claude session + D7 on blocks only while
    // agent_state is enabled; off = session folders untouched.
    let (home, nm) = d7_fixture();
    let h = home.path();
    let project = h.join("projects/old").canonicalize().unwrap();
    write(
        &h.join(".claude/projects")
            .join(encode_project(&project))
            .join("session.jsonl"),
        100,
    );
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    let mut cfg = Config {
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg).with_agent_home(h.to_path_buf()),
    );
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    cfg.categories.agent_state = false;
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg).with_agent_home(h.to_path_buf()),
    );
    assert_eq!(
        preview.totals.would_quarantine, 1,
        "agent_state off must not look at sessions: {preview:?}"
    );
}

#[test]
fn m4_lock_probe_not_run_for_ineligible_item() {
    // Recent item under D7 skips before eligibility, so the
    // probe must never be invoked for it.
    let (home, nm) = d7_fixture();
    let h = home.path();
    write(&nm.join("dep/index.js"), 6_000); // recent
    backdate(&nm, 90);
    let action = action_for(&nm.canonicalize().unwrap(), Category::NodeModules);
    fn panicking_probe(_root: &Path) -> Option<std::path::PathBuf> {
        panic!("probe ran for an ineligible item (M4)");
    }
    let cfg = Config {
        recent_activity_blocks_remove: true,
        ..config(h)
    };
    let preview = preview_clean(
        std::slice::from_ref(&action),
        &options(&cfg)
            .with_agent_home(h.to_path_buf())
            .with_lock_probe(panicking_probe),
    );
    assert_eq!(preview.totals.would_quarantine, 0, "{preview:?}");
    assert_eq!(preview.outcomes[0].status, "skipped");
}
