//! `tidyard doctor` (Phase 5): read-only environment diagnostics.
//!
//! Checks git, Docker reachability, config validity, history data-dir
//! writability and configured roots. The only write is a probe file in
//! Tidyard's own data dir, removed immediately. Docker being down is a
//! warning (Tidyard works without it); invalid config, unwritable data
//! dir or missing git are failures.

use crate::config::{home_dir, load_config};
use crate::docker::docker_report;
use crate::history::data_dir;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
    /// True when no check failed (warnings allowed).
    pub healthy: bool,
}

fn check(name: &str, status: CheckStatus, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_string(),
        status,
        detail: detail.into(),
    }
}

pub fn doctor(config_file: Option<&Path>) -> DoctorReport {
    let mut checks = Vec::new();

    // git present + version (worktree classification shells out to it).
    match std::process::Command::new("git").arg("--version").output() {
        Ok(out) if out.status.success() => checks.push(check(
            "git",
            CheckStatus::Ok,
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )),
        Ok(out) => checks.push(check(
            "git",
            CheckStatus::Fail,
            format!("git --version exited {}", out.status),
        )),
        Err(e) => checks.push(check(
            "git",
            CheckStatus::Fail,
            format!("git not found on PATH ({e}); worktree checks need it"),
        )),
    }

    // Home directory.
    match home_dir() {
        Some(home) => checks.push(check("home", CheckStatus::Ok, home.display().to_string())),
        None => checks.push(check(
            "home",
            CheckStatus::Fail,
            "HOME/USERPROFILE unset; discovery cannot run",
        )),
    }

    // Config: loadable + roots exist.
    let mut roots: Vec<PathBuf> = Vec::new();
    match load_config(config_file) {
        Ok((config, path)) => {
            let exists = path.exists();
            checks.push(check(
                "config",
                CheckStatus::Ok,
                format!(
                    "{} ({})",
                    path.display(),
                    if exists {
                        "present, valid"
                    } else {
                        "absent, defaults in use"
                    }
                ),
            ));
            roots = config.roots;
        }
        Err(e) => checks.push(check("config", CheckStatus::Fail, e.to_string())),
    }
    if roots.is_empty() {
        checks.push(check(
            "roots",
            CheckStatus::Warn,
            "no roots configured; discovery covers known locations only",
        ));
    } else {
        let missing: Vec<String> = roots
            .iter()
            .filter(|r| !r.is_dir())
            .map(|r| r.display().to_string())
            .collect();
        if missing.is_empty() {
            checks.push(check(
                "roots",
                CheckStatus::Ok,
                format!("{} configured root(s), all exist", roots.len()),
            ));
        } else {
            checks.push(check(
                "roots",
                CheckStatus::Warn,
                format!("missing/not a directory: {}", missing.join(", ")),
            ));
        }
    }

    // History data dir writable (probe file in Tidyard's own dir).
    match data_dir() {
        Ok(dir) => {
            let probe = dir.join(".doctor-probe");
            let result = std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(&probe, b"tidyard doctor"))
                .and_then(|_| std::fs::remove_file(&probe));
            match result {
                Ok(()) => checks.push(check(
                    "history data dir",
                    CheckStatus::Ok,
                    format!("{} (writable)", dir.display()),
                )),
                Err(e) => checks.push(check(
                    "history data dir",
                    CheckStatus::Fail,
                    format!("{} not writable: {e}", dir.display()),
                )),
            }
        }
        Err(e) => checks.push(check("history data dir", CheckStatus::Fail, e.to_string())),
    }

    // Docker reachable (warning only — everything else works without it).
    match docker_report(1) {
        Ok(report) => checks.push(check(
            "docker",
            CheckStatus::Ok,
            format!(
                "{} daemon {} (API {})",
                report.endpoint,
                report.daemon.version.as_deref().unwrap_or("?"),
                report.daemon.api_version.as_deref().unwrap_or("?")
            ),
        )),
        Err(e) => checks.push(check(
            "docker",
            CheckStatus::Warn,
            format!("not reachable ({e}); Docker accounting skipped"),
        )),
    }

    let healthy = checks.iter().all(|c| c.status != CheckStatus::Fail);
    DoctorReport { checks, healthy }
}
