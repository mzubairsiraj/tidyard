//! CLI acceptance (v0.2 Phase 4, consent tightened Phase 5
//! review): `tidyard clean --worktrees` dry-run removes nothing
//! and creates no store, `--yes --irreversible` removes only Safe
//! extra copies (branch kept), `--yes` alone is refused (the copy
//! has no undo), consent wording is in help and output,
//! `--docker --worktrees` / non-Safe `--only` are refused, kill
//! switch refuses. Fixture home with real git repos only.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn commit_file(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-m", name]);
}

struct Fixture {
    home: tempfile::TempDir,
    projects: PathBuf,
    main: PathBuf,
    wt: PathBuf,
    config: PathBuf,
}

/// home/projects/{origin.git, repo (main), wt-feature (Safe)}.
fn fixture() -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let projects = h.join("projects");
    let origin = projects.join("origin.git");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    let main = projects.join("repo");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-b", "main"]);
    commit_file(&main, ".gitignore", ".env\nnode_modules/\n");
    commit_file(&main, "src.txt", "base\n");
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);

    let wt = projects.join("wt-feature");
    git(
        &main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", "feature"],
    );
    commit_file(&wt, "feature.txt", "work\n");
    fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    fs::write(wt.join("node_modules/pkg/index.js"), vec![b'x'; 4000]).unwrap();
    git(&wt, &["push", "-u", "origin", "feature"]);
    git(
        &main,
        &["merge", "--no-ff", "-m", "merge feature", "feature"],
    );
    git(&main, &["push", "origin", "main"]);

    let config = h.join("config.toml");
    fs::write(&config, "min_age_days = 30\n").unwrap();
    Fixture {
        home,
        projects,
        main,
        wt,
        config,
    }
}

fn run(fx: &Fixture, args: &[&str]) -> Output {
    run_env(fx, args, &[])
}

fn run_env(fx: &Fixture, args: &[&str], env: &[(&str, &str)]) -> Output {
    let h = fx.home.path();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tidyard"));
    cmd.args(args)
        .env("HOME", h)
        // Debug-build test seam: pin a complete process snapshot.
        .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
        .env("TIDYARD_DATA_DIR", h.join("data"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("TIDYARD_NO_CLEAN")
        .env_remove("TIDYARD_QUARANTINE_DIR")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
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

#[test]
fn worktrees_dry_run_then_yes_branch_kept() {
    let fx = fixture();
    let projects = fx.projects.to_str().unwrap();
    let config = fx.config.to_str().unwrap();
    let sha_before = git(&fx.main, &["rev-parse", "refs/heads/feature"]);

    // Help carries the consent wording.
    let out = run(&fx, &["clean", "--help"]);
    let text = stdout(&out);
    assert!(text.contains("--worktrees"), "{text}");
    assert!(text.contains("branch stays"), "{text}");
    assert!(text.contains("deleted for good"), "{text}");
    assert!(text.contains("never removed"), "{text}");

    // --yes alone is refused: the copy has no undo, so the
    // separate --irreversible confirm is required.
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--yes",
            "--config",
            config,
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--irreversible"), "{}", stderr(&out));
    assert!(fx.wt.exists());

    // --irreversible alone still dry-runs.
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--irreversible",
            "--config",
            config,
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("DRY RUN"), "{}", stdout(&out));
    assert!(fx.wt.exists());

    // --docker --worktrees never mix.
    let out = run(
        &fx,
        &["clean", "--docker", "--worktrees", "--config", config],
    );
    assert!(!out.status.success());
    assert!(fx.wt.exists());

    // --only naming the main copy refuses before anything runs.
    let main_id = format!("worktree:{}", fx.main.display());
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--only",
            &main_id,
            "--yes",
            "--config",
            config,
        ],
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(fx.wt.exists());

    // Dry-run (default): plain report, removes nothing, no store.
    let out = run(&fx, &["clean", projects, "--worktrees", "--config", config]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("DRY RUN, nothing was removed"), "{text}");
    assert!(text.contains("Safe to remove"), "{text}");
    assert!(text.contains("branch 'feature' stays"), "{text}");
    assert!(text.contains("deleted for good"), "{text}");
    assert!(text.contains("no undo"), "{text}");
    assert!(fx.wt.exists());
    assert!(
        !fx.home.path().join("data").exists(),
        "dry-run creates no store"
    );

    // Dry-run JSON shape.
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--config",
            config,
            "--json",
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(value["worktree_clean"]["dry_run"], true);
    assert_eq!(value["worktree_clean"]["totals"]["would_remove"], 1);
    assert_eq!(value["previewed_item_ids"].as_array().unwrap().len(), 1);
    assert!(fx.wt.exists());
    assert!(!fx.home.path().join("data").exists());

    // --yes --irreversible: Safe copy removed, branch kept,
    // main untouched.
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--yes",
            "--irreversible",
            "--config",
            config,
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Removed 1 extra project copy"), "{text}");
    assert!(text.contains("branches stay"), "{text}");
    assert!(!fx.wt.exists(), "copy removed");
    assert!(fx.main.join("src.txt").exists());
    assert_eq!(
        git(&fx.main, &["rev-parse", "refs/heads/feature"]),
        sha_before,
        "branch kept at same sha"
    );
    let list = git(&fx.main, &["worktree", "list", "--porcelain"]);
    assert!(!list.contains(&fx.wt.display().to_string()), "{list}");
}

#[test]
fn worktrees_dirty_copy_not_offered_and_kill_switch_refuses() {
    let fx = fixture();
    let projects = fx.projects.to_str().unwrap();
    let config = fx.config.to_str().unwrap();

    // Kill switch: --yes --irreversible refuses, copy intact.
    let out = run_env(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--yes",
            "--irreversible",
            "--config",
            config,
        ],
        &[("TIDYARD_NO_CLEAN", "1")],
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("kill switch"), "{}", stdout(&out));
    assert!(fx.wt.exists());

    // Dirty the copy: no longer Safe, dry-run offers nothing.
    fs::write(fx.wt.join("scratch.txt"), "wip\n").unwrap();
    let out = run(&fx, &["clean", projects, "--worktrees", "--config", config]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("No extra project copy is proven Safe"),
        "{text}"
    );
    assert!(fx.wt.exists());

    // .env in the copy: also never offered.
    fs::remove_file(fx.wt.join("scratch.txt")).unwrap();
    fs::write(fx.wt.join(".env"), "SECRET=x\n").unwrap();
    let out = run(
        &fx,
        &[
            "clean",
            projects,
            "--worktrees",
            "--yes",
            "--irreversible",
            "--config",
            config,
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("Removed 0"), "{}", stdout(&out));
    assert!(fx.wt.exists());
    assert!(fx.wt.join(".env").exists());
}
