//! Phase 4 acceptance: real temp repos + a local bare `origin`.
//! Approved Safe worktrees are removed via `git worktree remove`
//! (never --force) with the branch kept; every weakened proof
//! (dirty / unpushed / unmerged / ignored-of-value / locked /
//! main / bare / detached / process) refuses and leaves the copy
//! untouched, including races injected at the last moment.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tidyard_core::{
    preview_worktree_clean, preview_worktree_clean_with_options, Category, Config, Executor,
    ExecutorOptions, HistoryStore, PlanAction, ProcessSnapshot, Verdict, WorktreeApproval,
};

fn git(dir: &Path, args: &[&str]) -> String {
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
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn commit_file(dir: &Path, name: &str, content: &str, message: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-m", message]);
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    main: PathBuf,
    origin: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let origin = root.join("origin.git");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);

    let main = root.join("repo");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-b", "main"]);
    commit_file(
        &main,
        ".gitignore",
        ".env\nnode_modules/\ntarget/\ndist/\nlocal-data/\n*.pem\n",
        "gitignore",
    );
    commit_file(&main, "src.txt", "base\n", "base");
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);
    Fixture {
        _tmp: tmp,
        root,
        main,
        origin,
    }
}

/// Linked worktree on a new branch with one commit.
fn feature_worktree(fx: &Fixture, branch: &str) -> PathBuf {
    let wt = fx.root.join(format!("wt-{branch}"));
    git(
        &fx.main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", branch],
    );
    commit_file(&wt, &format!("{branch}.txt"), "work\n", "work");
    wt
}

/// Push branch, merge into main, push main: merged+pushed+clean.
fn merge_and_push(fx: &Fixture, wt: &Path, branch: &str) {
    git(wt, &["push", "-u", "origin", branch]);
    git(
        &fx.main,
        &["merge", "--no-ff", "-m", &format!("merge {branch}"), branch],
    );
    git(&fx.main, &["push", "origin", "main"]);
}

fn safe_worktree(fx: &Fixture, branch: &str) -> PathBuf {
    let wt = feature_worktree(fx, branch);
    fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    fs::write(wt.join("node_modules/pkg/index.js"), vec![b'x'; 4000]).unwrap();
    merge_and_push(fx, &wt, branch);
    wt
}

fn action_for(path: &Path) -> PlanAction {
    PlanAction {
        order: 1,
        item_id: format!("worktree:{}", path.display()),
        category: Category::Worktree,
        category_label: Category::Worktree.label().to_string(),
        path_or_ref: path.display().to_string(),
        project: None,
        agent: None,
        verdict: Verdict::Remove,
        reasons: vec!["proven".into()],
        est_bytes: 1234,
        est_is_estimate: true,
        action_kind: "git_worktree_remove".into(),
        command: "git worktree remove".into(),
    }
}

fn config() -> Config {
    Config::default()
}

fn options(config: &Config) -> ExecutorOptions {
    ExecutorOptions::from_config(config)
        .with_process_snapshot(Ok(ProcessSnapshot::complete(Vec::new())))
}

fn open_executor(fx: &Fixture, config: &Config) -> Executor {
    open_executor_with(fx, config, options(config))
}

fn open_executor_with(fx: &Fixture, config: &Config, options: ExecutorOptions) -> Executor {
    let store = HistoryStore::open(&fx.root.join("data/history.db")).unwrap();
    Executor::open(fx.root.join("data/quarantine"), store, config, options).unwrap()
}

fn approve(action: &PlanAction) -> WorktreeApproval {
    WorktreeApproval::approve_worktree_removal([action.item_id.clone()])
}

fn branch_sha(fx: &Fixture, branch: &str) -> String {
    git(
        &fx.main,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
    .trim()
    .to_string()
}

#[test]
fn merged_pushed_clean_removed_branch_kept_audit_written() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let sha_before = branch_sha(&fx, "feature");
    let action = action_for(&wt);
    let cfg = config();

    // Preview: would-remove, nothing touched, consent wording.
    let preview =
        preview_worktree_clean_with_options(std::slice::from_ref(&action), &options(&cfg));
    assert!(preview.dry_run);
    assert_eq!(preview.totals.would_remove, 1, "{preview:?}");
    let outcome = &preview.outcomes[0];
    assert_eq!(outcome.branch.as_deref(), Some("feature"));
    assert!(outcome.plain_reason.contains("branch 'feature' stays"));
    assert!(outcome.plain_reason.contains("deleted for good"));
    assert!(outcome
        .regenerable_ignored_dirs
        .iter()
        .any(|d| d.contains("node_modules")));
    // Recent activity is a warning, not a blocker (D7 default off).
    assert!(
        outcome.warnings.iter().any(|w| w.contains("changed")),
        "warnings: {:?}",
        outcome.warnings
    );
    assert!(preview.notes.iter().any(|n| n.contains("no undo")));
    assert!(wt.exists());

    // Execute with the distinct approval.
    let mut executor = open_executor(&fx, &cfg);
    let report = executor.execute_worktrees(&[action], Some(&approve(&action_for(&wt))));
    assert_eq!(report.totals.removed, 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(outcome.status, "removed");
    assert_eq!(outcome.branch_kept, Some(true));
    assert_eq!(outcome.fresh_verdict, Some(Verdict::Remove));
    assert!(outcome
        .command
        .as_deref()
        .unwrap()
        .contains("worktree remove"));
    assert!(!outcome.command.as_deref().unwrap().contains("--force"));
    assert!(!wt.exists(), "copy directory gone");
    let list = git(&fx.main, &["worktree", "list", "--porcelain"]);
    assert!(!list.contains(&wt.display().to_string()), "{list}");
    assert_eq!(
        branch_sha(&fx, "feature"),
        sha_before,
        "branch kept at same sha"
    );
    assert!(fx.main.join("src.txt").exists());

    // Audit: intent row before removal (M3) + outcome row,
    // estimate labelled, branch/head recorded.
    let rows = executor.list_audit(10).unwrap();
    let wt_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.action == "worktree-clean")
        .collect();
    assert_eq!(wt_rows.len(), 2, "intent + outcome: {wt_rows:?}");
    assert!(
        wt_rows
            .iter()
            .any(|r| r.result.as_deref() == Some("intent")),
        "intent row written before removal"
    );
    let row = wt_rows
        .iter()
        .find(|r| r.result.as_deref() == Some("ok"))
        .expect("outcome audit row");
    assert_eq!(row.bytes_freed, None);
    let detail: serde_json::Value =
        serde_json::from_str(row.detail_json.as_deref().unwrap()).unwrap();
    assert_eq!(detail["status"], "removed");
    assert_eq!(detail["branch"], "feature");
    assert_eq!(detail["branch_kept"], true);
    assert_eq!(detail["est_is_estimate"], true);
}

#[test]
fn dry_run_and_unapproved_remove_nothing() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt);
    let cfg = config();
    let mut executor = open_executor(&fx, &cfg);

    // None approval = dry-run through the executor (audited dry-run).
    let report = executor.execute_worktrees(std::slice::from_ref(&action), None);
    assert!(report.dry_run);
    assert_eq!(report.totals.would_remove, 1);
    assert!(wt.exists());

    // Approval for a different id: not-approved.
    let other = WorktreeApproval::approve_worktree_removal(["worktree:/elsewhere".to_string()]);
    let report = executor.execute_worktrees(&[action], Some(&other));
    assert_eq!(report.totals.not_approved, 1, "{report:?}");
    assert!(wt.exists());
    assert_eq!(branch_sha(&fx, "feature").len(), 40);
}

#[test]
fn dirty_unpushed_unmerged_refused() {
    // Dirty (unstaged + untracked).
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    fs::write(wt.join("src.txt"), "changed\n").unwrap();
    fs::write(wt.join("scratch.txt"), "untracked\n").unwrap();
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(report.outcomes[0].plain_reason.contains("unsaved changes"));
    assert!(wt.exists());

    // Unpushed + unmerged.
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());

    // Pushed but unmerged (open PR?).
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    git(&wt, &["push", "-u", "origin", "feature"]);
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(report.outcomes[0].plain_reason.contains("not merged"));
    assert!(wt.exists());

    // Merged locally but unpushed.
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    git(&fx.main, &["merge", "--no-ff", "-m", "merge", "feature"]);
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());
}

#[test]
fn ignored_env_and_other_ignored_excluded_absolute() {
    for setup in ["env", "pem", "local-data"] {
        let fx = fixture();
        let wt = safe_worktree(&fx, "feature");
        match setup {
            "env" => fs::write(wt.join(".env"), "SECRET=x\n").unwrap(),
            "pem" => fs::write(wt.join("key.pem"), "key\n").unwrap(),
            _ => {
                fs::create_dir_all(wt.join("local-data")).unwrap();
                fs::write(wt.join("local-data/db.sqlite"), "data").unwrap();
            }
        }
        let action = action_for(&wt);
        let mut executor = open_executor(&fx, &config());
        let report =
            executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
        assert_eq!(report.outcomes[0].status, "excluded", "{setup}: {report:?}");
        assert!(
            report.outcomes[0].plain_reason.contains("exist only here"),
            "{setup}: {}",
            report.outcomes[0].plain_reason
        );
        assert!(wt.exists(), "{setup}: copy untouched");
    }
}

#[test]
fn locked_main_bare_detached_prunable_refused() {
    // Locked.
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    git(&fx.main, &["worktree", "lock", wt.to_str().unwrap()]);
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(report.outcomes[0].plain_reason.contains("locked"));
    assert!(wt.exists());
    git(&fx.main, &["worktree", "unlock", wt.to_str().unwrap()]);

    // Main worktree, hand-built REMOVE action: excluded.
    let action = action_for(&fx.main);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "excluded", "{report:?}");
    assert!(report.outcomes[0]
        .plain_reason
        .contains("main project copy"));
    assert!(fx.main.exists());

    // Bare origin: excluded.
    let action = action_for(&fx.origin);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "excluded", "{report:?}");
    assert!(fx.origin.exists());

    // Detached at main (merged+pushed+clean, but no branch to keep).
    let fx = fixture();
    let wt = fx.root.join("wt-detached");
    git(
        &fx.main,
        &["worktree", "add", "--detach", wt.to_str().unwrap(), "main"],
    );
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "excluded", "{report:?}");
    assert!(wt.exists());

    // Prunable: directory deleted behind git's back; never pruned.
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    fs::remove_dir_all(&wt).unwrap();
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    let list = git(&fx.main, &["worktree", "list", "--porcelain"]);
    assert!(
        list.contains(&wt.display().to_string()),
        "stale entry left for a human, not pruned: {list}"
    );
}

#[test]
fn process_inside_and_unknown_process_skip() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt);
    let cfg = config();

    // Process cwd inside.
    let opts = ExecutorOptions::from_config(&cfg)
        .with_process_snapshot(Ok(ProcessSnapshot::complete(vec![(4242, wt.clone())])));
    let mut executor = open_executor_with(&fx, &cfg, opts);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert_eq!(report.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));
    assert!(wt.exists());
    drop(executor);

    // Unknown snapshot (Windows shape).
    let opts = ExecutorOptions::from_config(&cfg)
        .with_process_snapshot(Err("process check unavailable".to_string()));
    let mut executor = open_executor_with(&fx, &cfg, opts);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert_eq!(
        report.outcomes[0].fresh_verdict,
        Some(Verdict::NeedsDecision)
    );
    assert!(wt.exists());
    drop(executor);

    // Partial snapshot.
    let opts = ExecutorOptions::from_config(&cfg)
        .with_process_snapshot(Ok(ProcessSnapshot::partial(Vec::new(), 3)));
    let mut executor = open_executor_with(&fx, &cfg, opts);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());
}

fn race_dirty(path: &Path) {
    fs::write(path.join("race.txt"), "agent was here\n").unwrap();
}

fn race_env(path: &Path) {
    fs::write(path.join(".env"), "SECRET=late\n").unwrap();
}

#[test]
fn race_dirty_or_env_before_remove_caught_by_final_reproof() {
    for (hook, want_status) in [
        (race_dirty as fn(&Path), "skipped"),
        (race_env as fn(&Path), "excluded"),
    ] {
        let fx = fixture();
        let wt = safe_worktree(&fx, "feature");
        let action = action_for(&wt);
        let cfg = config();
        let opts = options(&cfg).with_pre_worktree_remove_hook(hook);
        let mut executor = open_executor_with(&fx, &cfg, opts);
        let report =
            executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
        assert_eq!(report.outcomes[0].status, want_status, "{report:?}");
        assert_eq!(report.totals.removed, 0);
        assert!(wt.exists(), "copy intact after race");
    }

    // Dirty between preview and execute (no seam needed).
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt);
    let cfg = config();
    let preview =
        preview_worktree_clean_with_options(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.totals.would_remove, 1);
    fs::write(wt.join("scratch.txt"), "late\n").unwrap();
    let mut executor = open_executor(&fx, &cfg);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());
}

#[test]
fn kill_switch_refuses_and_audits() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt);
    let cfg = Config {
        reclaim_enabled: false,
        ..Config::default()
    };
    let preview =
        preview_worktree_clean_with_options(std::slice::from_ref(&action), &options(&cfg));
    assert_eq!(preview.outcomes[0].status, "skipped");
    assert!(preview.outcomes[0]
        .reasons
        .iter()
        .any(|r| r.contains("kill switch")));

    let mut executor = open_executor(&fx, &cfg);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());
    let rows = executor.list_audit(10).unwrap();
    assert!(rows.iter().any(|r| r.action == "worktree-clean"));
}

#[test]
fn partial_batch_and_duplicates_and_wrong_kinds() {
    let fx = fixture();
    let safe = safe_worktree(&fx, "feature");
    let dirty = feature_worktree(&fx, "other");
    fs::write(dirty.join("scratch.txt"), "wip\n").unwrap();
    let safe_action = action_for(&safe);
    let dirty_action = action_for(&dirty);
    let mut fs_action = action_for(&safe.join("node_modules"));
    fs_action.item_id = format!("fs:{}", safe.join("node_modules").display());
    fs_action.category = Category::NodeModules;
    fs_action.action_kind = "quarantine_move".into();
    let mut check_first = action_for(&dirty);
    check_first.verdict = Verdict::NeedsDecision;
    check_first.item_id = "worktree:/check-first".into();
    check_first.path_or_ref = "/check-first".into();

    let actions = vec![
        safe_action.clone(),
        safe_action.clone(), // duplicate
        dirty_action.clone(),
        fs_action,
        check_first,
    ];
    let approval =
        WorktreeApproval::approve_worktree_removal(actions.iter().map(|a| a.item_id.clone()));
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(&actions, Some(&approval));
    assert_eq!(report.totals.removed, 1, "{report:?}");
    assert_eq!(report.totals.skipped, 2, "{report:?}"); // duplicate + dirty
    assert_eq!(report.totals.excluded, 2, "{report:?}"); // fs kind + check-first
    assert!(!safe.exists());
    assert!(dirty.exists());
    // Audit completeness: one outcome row per outcome, plus the
    // intent row for the one removal (M3).
    let rows = executor.list_audit(20).unwrap();
    let wt_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.action == "worktree-clean")
        .collect();
    assert_eq!(wt_rows.len(), actions.len() + 1);
    assert_eq!(
        wt_rows
            .iter()
            .filter(|r| r.result.as_deref() == Some("intent"))
            .count(),
        1
    );
}

#[test]
fn submodule_and_subdir_and_store_overlap_refused() {
    // .gitmodules committed on the branch, merged+pushed.
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    commit_file(&wt, ".gitmodules", "[submodule \"x\"]\n", "submodule");
    merge_and_push(&fx, &wt, "feature");
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(report.outcomes[0].plain_reason.contains("submodules"));
    assert!(wt.exists());
    drop(executor);

    // Action naming a subdirectory of a Safe copy: identity mismatch.
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt.join("node_modules"));
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "excluded", "{report:?}");
    assert!(wt.exists());
    drop(executor);

    // Quarantine store inside the candidate: excluded.
    let cfg = config();
    let store = HistoryStore::open(&fx.root.join("data2/history.db")).unwrap();
    let mut executor =
        Executor::open(wt.join(".tidyard-store"), store, &cfg, options(&cfg)).unwrap();
    let action = action_for(&wt);
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "excluded", "{report:?}");
    assert!(wt.exists());
}

#[test]
fn assume_unchanged_hidden_modification_refused() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    git(&wt, &["update-index", "--assume-unchanged", "src.txt"]);
    fs::write(wt.join("src.txt"), "secret local change\n").unwrap();
    // Status looks clean — that is exactly the trap.
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(wt.exists());
    assert_eq!(
        fs::read_to_string(wt.join("src.txt")).unwrap(),
        "secret local change\n"
    );
}

#[test]
fn sensitive_or_nested_repo_inside_regenerable_excluded() {
    // H1: per-file ignored classification — a regenerable
    // ancestor must not launder .env / id_rsa / a nested repo.
    for setup in [
        "env-in-node-modules",
        "id-rsa-in-node-modules",
        "nested-in-dist",
    ] {
        let fx = fixture();
        let wt = safe_worktree(&fx, "feature");
        match setup {
            "env-in-node-modules" => fs::write(wt.join("node_modules/.env"), "SECRET=x\n").unwrap(),
            "id-rsa-in-node-modules" => fs::write(wt.join("node_modules/id_rsa"), "key\n").unwrap(),
            _ => {
                fs::create_dir_all(wt.join("dist/app")).unwrap();
                fs::write(wt.join("dist/app/index.js"), "x").unwrap();
                let nested = wt.join("dist/nested");
                fs::create_dir_all(&nested).unwrap();
                git(&nested, &["init", "-b", "main"]);
                fs::write(nested.join("only-here.txt"), "precious\n").unwrap();
            }
        }
        let action = action_for(&wt);
        let mut executor = open_executor(&fx, &config());
        let report =
            executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
        assert_eq!(report.outcomes[0].status, "excluded", "{setup}: {report:?}");
        assert_eq!(report.totals.removed, 0, "{setup}");
        assert!(wt.exists(), "{setup}: copy untouched");
        if setup == "nested-in-dist" {
            assert_eq!(
                fs::read_to_string(wt.join("dist/nested/only-here.txt")).unwrap(),
                "precious\n"
            );
        }
    }
}

#[test]
fn filter_driver_and_gpg_programs_never_executed() {
    // H2: a configured clean-filter driver refuses the status
    // read (never runs); log.showSignature config cannot make
    // Tidyard run a gpg program either.
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    commit_file(&wt, ".gitattributes", "*.txt filter=evil\n", "attrs");
    merge_and_push(&fx, &wt, "feature");

    let filter_marker = fx.root.join("filter-ran");
    let gpg_marker = fx.root.join("gpg-ran");
    let gpg_script = fx.root.join("fake-gpg.sh");
    fs::write(
        &gpg_script,
        format!("#!/bin/sh\ntouch {}\n", gpg_marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gpg_script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let config_path = fx.main.join(".git/config");
    let mut config_text = fs::read_to_string(&config_path).unwrap();
    config_text.push_str(&format!(
        "[filter \"evil\"]\n\tclean = touch {}; cat\n\
         [gpg]\n\tprogram = {}\n\
         [log]\n\tshowSignature = true\n",
        filter_marker.display(),
        gpg_script.display()
    ));
    fs::write(&config_path, config_text).unwrap();

    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(
        report.outcomes[0].plain_reason.contains("extra programs"),
        "{}",
        report.outcomes[0].plain_reason
    );
    assert!(wt.exists(), "copy untouched");
    assert!(!filter_marker.exists(), "filter driver must not run");
    assert!(!gpg_marker.exists(), "gpg program must not run");
}

#[test]
fn allowlisted_git_lfs_filter_does_not_block() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let config_path = fx.main.join(".git/config");
    let mut config_text = fs::read_to_string(&config_path).unwrap();
    config_text.push_str(
        "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\
         \tsmudge = git-lfs smudge -- %f\n\
         \tprocess = git-lfs filter-process\n\trequired = true\n",
    );
    fs::write(&config_path, config_text).unwrap();
    let action = action_for(&wt);
    let preview =
        preview_worktree_clean_with_options(std::slice::from_ref(&action), &options(&config()));
    assert_eq!(preview.totals.would_remove, 1, "{preview:?}");
    assert!(wt.exists());
}

#[test]
fn gitlink_submodule_without_gitmodules_skipped() {
    // L1: mode-160000 index entry, no .gitmodules anywhere.
    let fx = fixture();
    let wt = feature_worktree(&fx, "feature");
    let sha = git(&wt, &["rev-parse", "HEAD"]).trim().to_string();
    git(
        &wt,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{sha},sub"),
        ],
    );
    git(&wt, &["commit", "-m", "gitlink"]);
    merge_and_push(&fx, &wt, "feature");
    assert!(!wt.join(".gitmodules").exists());
    let action = action_for(&wt);
    let mut executor = open_executor(&fx, &config());
    let report = executor.execute_worktrees(std::slice::from_ref(&action), Some(&approve(&action)));
    assert_eq!(report.outcomes[0].status, "skipped", "{report:?}");
    assert!(report.outcomes[0].plain_reason.contains("submodules"));
    assert!(wt.exists());
}

#[test]
fn preview_store_overlap_through_symlinked_ancestor() {
    // M1: would-be store root under a symlinked ancestor of the
    // candidate, not yet existing — preview must still exclude.
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let link = fx.root.join("wt-link");
    std::os::unix::fs::symlink(&wt, &link).unwrap();
    let cfg = Config {
        quarantine_dir: Some(link.join("missing-store")),
        ..Config::default()
    };
    let action = action_for(&wt);
    let preview = preview_worktree_clean(std::slice::from_ref(&action), &cfg);
    assert_eq!(preview.outcomes[0].status, "excluded", "{preview:?}");
    assert!(wt.exists());
    assert!(
        !wt.join("missing-store").exists(),
        "preview creates nothing"
    );
}

#[test]
fn d7_recent_activity_and_lock_probe_skip_worktree_removal() {
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let action = action_for(&wt);
    // Files in the copy are fresh (just committed). D7 off
    // (default): warning only, would-remove (existing test
    // covers execute). D7 on: Check first, skipped.
    let cfg_on = Config {
        recent_activity_blocks_remove: true,
        ..config()
    };
    let preview = preview_worktree_clean_with_options(
        std::slice::from_ref(&action),
        &options(&cfg_on).with_agent_home(fx.root.clone()),
    );
    assert_eq!(preview.totals.would_remove, 0, "{preview:?}");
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
    assert!(wt.exists());

    // Lock-probe positive skips regardless of D7.
    fn locked(root: &Path) -> Option<PathBuf> {
        Some(root.join("src.txt"))
    }
    let cfg = config();
    let preview = preview_worktree_clean_with_options(
        std::slice::from_ref(&action),
        &options(&cfg)
            .with_agent_home(fx.root.clone())
            .with_lock_probe(locked),
    );
    assert_eq!(preview.totals.would_remove, 0, "{preview:?}");
    assert_eq!(preview.outcomes[0].fresh_verdict, Some(Verdict::KeepActive));
    assert!(
        preview.outcomes[0]
            .plain_reason
            .contains("An app is using a file in this copy right now"),
        "{}",
        preview.outcomes[0].plain_reason
    );
    assert!(wt.exists());
}

#[test]
fn m1_agent_state_toggle_governs_worktree_session_reproof() {
    // Backdate the copy so only the matched session is
    // recent; D7 on + agent_state on skips, agent_state off
    // does not look at the session folder at all.
    let fx = fixture();
    let wt = safe_worktree(&fx, "feature");
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 90 * 86_400;
    let out = Command::new("find")
        .arg(&wt)
        .args(["-exec", "touch", "-d", &format!("@{epoch}"), "{}", "+"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let encoded: String = wt
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let session = fx
        .root
        .join(".claude/projects")
        .join(&encoded)
        .join("s.jsonl");
    fs::create_dir_all(session.parent().unwrap()).unwrap();
    fs::write(&session, b"x").unwrap();
    let action = action_for(&wt);
    let mut cfg = Config {
        recent_activity_blocks_remove: true,
        ..config()
    };
    let preview = preview_worktree_clean_with_options(
        std::slice::from_ref(&action),
        &options(&cfg).with_agent_home(fx.root.clone()),
    );
    assert_eq!(preview.totals.would_remove, 0, "{preview:?}");
    cfg.categories.agent_state = false;
    let preview = preview_worktree_clean_with_options(
        std::slice::from_ref(&action),
        &options(&cfg).with_agent_home(fx.root.clone()),
    );
    assert_eq!(
        preview.totals.would_remove, 1,
        "agent_state off must not look at sessions: {preview:?}"
    );
    assert!(wt.exists(), "preview removes nothing");
}
