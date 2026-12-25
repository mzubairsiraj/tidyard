//! Spike 3 integration tests: real temp repos + a local bare `origin`.
//! Test setup mutates its own throwaway repos freely; the code under test
//! (`worktrees_report`) is read-only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tidyard_core::{worktrees_report, Verdict, WorktreeInfo, WorktreesReport};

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
}

/// Bare origin + main repo with a base commit (incl. .gitignore for .env
/// and node_modules/), pushed, origin HEAD set.
fn fixture_with_origin() -> Fixture {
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
        ".env\nnode_modules/\ntarget/\n",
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
    }
}

/// Add a linked worktree on a new branch with one commit.
/// Returns the worktree path.
fn feature_worktree(fx: &Fixture, branch: &str) -> PathBuf {
    let wt = fx.root.join(format!("wt-{branch}"));
    git(
        &fx.main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", branch],
    );
    commit_file(
        &wt,
        &format!("{branch}.txt"),
        "work\n",
        &format!("{branch} work"),
    );
    wt
}

/// Push the feature branch, merge it into main, push main.
/// After this the worktree is merged + pushed + clean.
fn merge_and_push(fx: &Fixture, wt: &Path, branch: &str) {
    git(wt, &["push", "-u", "origin", branch]);
    git(
        &fx.main,
        &["merge", "--no-ff", "-m", &format!("merge {branch}"), branch],
    );
    git(&fx.main, &["push", "origin", "main"]);
}

fn find<'a>(report: &'a WorktreesReport, path: &Path) -> &'a WorktreeInfo {
    report
        .worktrees
        .iter()
        .find(|w| w.path == path)
        .unwrap_or_else(|| panic!("worktree {} not in report", path.display()))
}

#[test]
fn merged_clean_pushed_is_remove_main_never_is() {
    let fx = fixture_with_origin();
    let wt = feature_worktree(&fx, "feature");
    // Some regenerable bulk so size/categories are exercised.
    fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    fs::write(wt.join("node_modules/pkg/index.js"), vec![b'x'; 5000]).unwrap();
    merge_and_push(&fx, &wt, "feature");

    let report = worktrees_report(&fx.main).unwrap();
    assert_eq!(report.default_branch.as_deref(), Some("main"));
    assert_eq!(report.default_branch_source, "origin HEAD");
    assert_eq!(report.remotes, vec!["origin".to_string()]);

    let feature = find(&report, &wt);
    assert_eq!(
        feature.verdict,
        Verdict::Remove,
        "reasons: {:?}",
        feature.reasons
    );
    assert_eq!(feature.merged_into_default, Some(true));
    assert_eq!(feature.unpushed_commits, Some(0));
    assert!(feature.dirty.as_ref().unwrap().is_clean());
    let ignored = feature.ignored.as_ref().unwrap();
    assert_eq!(ignored.other_count, 0);
    assert!(ignored
        .build_dirs
        .iter()
        .any(|d| d.contains("node_modules")));
    let size = feature.size.as_ref().unwrap();
    assert!(size.allocated_bytes > 0);
    assert!(size
        .categories
        .iter()
        .any(|c| c.label == "node_modules" && c.apparent_bytes >= 5000));
    assert_eq!(report.totals.remove_count, 1);
    assert_eq!(report.totals.remove_bytes, size.allocated_bytes);

    // (e) main worktree: merged+pushed+clean, still never REMOVE.
    let main = find(&report, &fx.main);
    assert!(main.is_main);
    assert_eq!(main.verdict, Verdict::KeepActive);

    // JSON shape.
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["totals"]["remove_count"], 1);
    assert_eq!(json["worktrees"][1]["verdict"], "REMOVE");
}

#[test]
fn dirty_worktree_is_keep_active() {
    let fx = fixture_with_origin();
    let wt = feature_worktree(&fx, "feature");
    merge_and_push(&fx, &wt, "feature");
    // Now dirty it: unstaged modification + untracked file.
    fs::write(wt.join("src.txt"), "changed\n").unwrap();
    fs::write(wt.join("scratch.txt"), "untracked\n").unwrap();

    let report = worktrees_report(&wt).unwrap(); // path inside the worktree works
    let feature = find(&report, &wt);
    assert_eq!(
        feature.verdict,
        Verdict::KeepActive,
        "reasons: {:?}",
        feature.reasons
    );
    let dirty = feature.dirty.as_ref().unwrap();
    assert_eq!(dirty.unstaged, 1);
    assert_eq!(dirty.untracked, 1);
    assert_eq!(report.totals.remove_count, 0);
}

#[test]
fn unpushed_unmerged_is_keep_pushed_unmerged_needs_decision() {
    let fx = fixture_with_origin();
    let wt = feature_worktree(&fx, "feature");
    // Not pushed, not merged.
    let report = worktrees_report(&fx.main).unwrap();
    let feature = find(&report, &wt);
    assert_eq!(
        feature.verdict,
        Verdict::KeepActive,
        "reasons: {:?}",
        feature.reasons
    );
    assert_eq!(feature.merged_into_default, Some(false));
    assert_eq!(feature.unpushed_commits, Some(1));

    // Push it, still unmerged -> human decides (open PR?).
    git(&wt, &["push", "-u", "origin", "feature"]);
    let report = worktrees_report(&fx.main).unwrap();
    let feature = find(&report, &wt);
    assert_eq!(
        feature.verdict,
        Verdict::NeedsDecision,
        "reasons: {:?}",
        feature.reasons
    );
    assert_eq!(feature.unpushed_commits, Some(0));
    assert_eq!(feature.ahead_of_upstream, Some(0));
}

#[test]
fn ignored_env_blocks_remove_with_sensitive_flag() {
    let fx = fixture_with_origin();
    let wt = feature_worktree(&fx, "feature");
    merge_and_push(&fx, &wt, "feature");
    fs::write(wt.join(".env"), "SECRET=not-read-by-tidyard\n").unwrap();
    fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    fs::write(wt.join("node_modules/pkg/index.js"), "x").unwrap();

    let report = worktrees_report(&fx.main).unwrap();
    let feature = find(&report, &wt);
    assert_eq!(
        feature.verdict,
        Verdict::NeedsDecision,
        "reasons: {:?}",
        feature.reasons
    );
    let ignored = feature.ignored.as_ref().unwrap();
    assert_eq!(ignored.sensitive_files, vec![".env".to_string()]);
    assert_eq!(ignored.other_count, 1);
    assert!(ignored
        .build_dirs
        .iter()
        .any(|d| d.contains("node_modules")));
    assert!(feature.reasons.iter().any(|r| r.contains("sensitive")));
}

#[test]
fn detached_head_unique_commit_is_keep_active() {
    let fx = fixture_with_origin();
    let wt = fx.root.join("wt-detached");
    git(
        &fx.main,
        &["worktree", "add", "--detach", wt.to_str().unwrap(), "main"],
    );
    commit_file(&wt, "detached.txt", "unique\n", "detached work");

    let report = worktrees_report(&fx.main).unwrap();
    let detached = find(&report, &wt);
    assert!(detached.detached);
    assert_eq!(detached.branch, None);
    assert_eq!(
        detached.verdict,
        Verdict::KeepActive,
        "reasons: {:?}",
        detached.reasons
    );
    assert!(detached.reasons.iter().any(|r| r.contains("orphan")));
}

#[test]
fn no_remote_merged_clean_still_needs_decision() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("repo");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-b", "main"]);
    commit_file(&main, "src.txt", "base\n", "base");
    let wt = tmp.path().join("wt-feature");
    git(
        &main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", "feature"],
    );
    commit_file(&wt, "feature.txt", "work\n", "feature work");
    git(
        &main,
        &["merge", "--no-ff", "-m", "merge feature", "feature"],
    );

    let report = worktrees_report(&main).unwrap();
    assert!(report.remotes.is_empty());
    assert_eq!(report.default_branch.as_deref(), Some("main"));
    let feature = find(&report, &wt);
    assert_eq!(feature.merged_into_default, Some(true));
    assert_eq!(feature.unpushed_commits, None);
    assert_eq!(
        feature.verdict,
        Verdict::NeedsDecision,
        "reasons: {:?}",
        feature.reasons
    );
}

#[test]
fn stash_count_is_repo_wide() {
    let fx = fixture_with_origin();
    fs::write(fx.main.join("src.txt"), "wip\n").unwrap();
    git(&fx.main, &["stash", "push", "-m", "wip"]);
    let report = worktrees_report(&fx.main).unwrap();
    assert_eq!(report.stash_count, Some(1));
}

#[test]
fn not_a_repo_is_a_clear_error() {
    let tmp = tempfile::tempdir().unwrap();
    let err = worktrees_report(tmp.path()).unwrap_err();
    assert!(
        err.to_string().contains("not a git repository"),
        "got: {err}"
    );
}
