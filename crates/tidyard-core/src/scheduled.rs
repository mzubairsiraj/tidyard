//! Budgets, scheduled checks, low-disk alerts, auto-clean policy
//! and OS scheduler registration (v0.2 Phase 6, decision D3).
//!
//! Design: `docs/v0.2/phase-6-design.md`. Everything decidable is
//! pure data here — budget evaluation over injected disk space,
//! notification wording, scheduler install/uninstall *plans*
//! (commands + file contents per OS) — and every OS command runs
//! through an injected [`CommandRunner`], so tests exercise every
//! OS's registration from any host without touching the real
//! scheduler. The CLI orchestrates scan/plan/history/executor;
//! policy selection (what auto-clean may even consider) lives in
//! `executor::auto_clean_candidate`, next to the D5/D6 rules.

use crate::config::{parse_time_of_day, parse_weekday, Config, OsKind, ScheduleCadence};
use crate::executor::auto_clean_candidate;
use crate::humanize;
use crate::plan::PlanAction;
use serde::Serialize;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------- disk space

/// Free/total bytes for the filesystem containing a path.
#[derive(Debug, Clone, Serialize)]
pub struct DiskSpaceInfo {
    pub path: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Available to this user (respects quotas/reserves). The
    /// low-disk floor judges this, not physical free.
    pub available_bytes: u64,
}

/// Measure the volume holding `path`. `None` = unknown (never
/// guessed; unknown free space does not alert).
pub fn disk_space(path: &Path) -> Option<DiskSpaceInfo> {
    disk_space_impl(path)
}

#[cfg(unix)]
fn disk_space_impl(path: &Path) -> Option<DiskSpaceInfo> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes into the provided struct; c_path is a
    // valid NUL-terminated string for the duration of the call.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block = stat.f_frsize as u64;
    Some(DiskSpaceInfo {
        path: path.display().to_string(),
        total_bytes: (stat.f_blocks as u64).saturating_mul(block),
        free_bytes: (stat.f_bfree as u64).saturating_mul(block),
        available_bytes: (stat.f_bavail as u64).saturating_mul(block),
    })
}

#[cfg(windows)]
fn disk_space_impl(path: &Path) -> Option<DiskSpaceInfo> {
    let (total, free, available) = crate::winapi::disk_space(path)?;
    Some(DiskSpaceInfo {
        path: path.display().to_string(),
        total_bytes: total,
        free_bytes: free,
        available_bytes: available,
    })
}

#[cfg(not(any(unix, windows)))]
fn disk_space_impl(_path: &Path) -> Option<DiskSpaceInfo> {
    None
}

// ---------------------------------------------------------------- budgets

/// One budget evaluation: reclaimable threshold + free-space floor.
#[derive(Debug, Clone, Serialize)]
pub struct BudgetEvaluation {
    /// Plan reclaimable estimate judged against the threshold.
    pub reclaimable_bytes: u64,
    /// Configured reclaimable threshold; `None` = that leg is off.
    pub reclaimable_threshold_bytes: Option<u64>,
    pub over_reclaimable_threshold: bool,
    pub disk: Option<DiskSpaceInfo>,
    /// True when free space could not be measured (no low-disk
    /// alert is claimed then).
    pub disk_unknown: bool,
    pub free_space_floor_bytes: u64,
    pub free_space_floor_percent: u32,
    pub below_free_space_floor_bytes: bool,
    pub below_free_space_floor_percent: bool,
    pub low_disk: bool,
    /// Alert = over the reclaimable threshold OR low disk.
    pub alert: bool,
    /// Plain-language reasons, one per tripped leg.
    pub reasons: Vec<String>,
}

/// Judge budgets. Boundaries are strict: exactly at the threshold
/// or floor is not an alert (matches the existing `over_budget`
/// rule); one byte/percent-step past it is.
pub fn evaluate_budgets(
    config: &Config,
    reclaimable_bytes: u64,
    disk: Option<DiskSpaceInfo>,
) -> BudgetEvaluation {
    let over = crate::history::over_budget(reclaimable_bytes, config.reclaimable_budget_bytes);
    let mut reasons = Vec::new();
    if over {
        reasons.push(format!(
            "Tidyard found {} that could be cleaned, over your {} limit.",
            humanize(reclaimable_bytes),
            humanize(config.reclaimable_budget_bytes.unwrap_or(0))
        ));
    }
    let (below_bytes, below_percent) = match &disk {
        Some(disk) => {
            let below_bytes = config.free_space_floor_bytes > 0
                && disk.available_bytes < config.free_space_floor_bytes;
            let below_percent = config.free_space_floor_percent > 0
                && disk.total_bytes > 0
                && (disk.available_bytes as u128) * 100
                    < (disk.total_bytes as u128) * (config.free_space_floor_percent as u128);
            (below_bytes, below_percent)
        }
        None => (false, false),
    };
    if let Some(disk) = &disk {
        if below_bytes {
            reasons.push(format!(
                "Only {} is free on {}, below your {} free-space floor.",
                humanize(disk.available_bytes),
                disk.path,
                humanize(config.free_space_floor_bytes)
            ));
        }
        if below_percent {
            let percent = if disk.total_bytes > 0 {
                (disk.available_bytes as u128 * 100 / disk.total_bytes as u128) as u64
            } else {
                0
            };
            reasons.push(format!(
                "Only {} ({}%) is free on {}, below your {}% free-space floor.",
                humanize(disk.available_bytes),
                percent,
                disk.path,
                config.free_space_floor_percent
            ));
        }
    }
    let low_disk = below_bytes || below_percent;
    BudgetEvaluation {
        reclaimable_bytes,
        reclaimable_threshold_bytes: config.reclaimable_budget_bytes,
        over_reclaimable_threshold: over,
        disk_unknown: disk.is_none(),
        disk,
        free_space_floor_bytes: config.free_space_floor_bytes,
        free_space_floor_percent: config.free_space_floor_percent,
        below_free_space_floor_bytes: below_bytes,
        below_free_space_floor_percent: below_percent,
        low_disk,
        alert: over || low_disk,
        reasons,
    }
}

// ------------------------------------------------------------ auto-clean

/// D3 policy decision for one check run.
#[derive(Debug, Clone, Serialize)]
pub struct AutoCleanDecision {
    pub run: bool,
    pub plain_reason: String,
}

/// Auto-clean runs only when ALL hold: this is a scheduled check,
/// the user explicitly opted in (`auto_clean_enabled`, default
/// off), and the kill switch allows reclaim. Anything else is a
/// plain no, and the check moves nothing new into quarantine
/// (expiry housekeeping is separate — see M1 disclosure).
pub fn decide_auto_clean(config: &Config, scheduled: bool) -> AutoCleanDecision {
    if !scheduled {
        return AutoCleanDecision {
            run: false,
            plain_reason: "Manual checks never clean anything. Automatic cleaning only \
                           happens on a scheduled check, and only if you turned it on."
                .to_string(),
        };
    }
    if !config.auto_clean_enabled {
        return AutoCleanDecision {
            run: false,
            plain_reason: "Automatic cleaning is off, so this scheduled check moved \
                           nothing new to Cleaned items. Expiry housekeeping is \
                           separate: cleaned items whose put-back window already \
                           ended are deleted for good (unless cleaning is turned \
                           off), and Tidyard notifies you when that happens."
                .to_string(),
        };
    }
    if !config.reclaim_allowed() {
        return AutoCleanDecision {
            run: false,
            plain_reason: "Automatic cleaning is on, but cleaning is turned off \
                           (kill switch), so nothing was cleaned and expired \
                           cleaned items were not deleted for good."
                .to_string(),
        };
    }
    AutoCleanDecision {
        run: true,
        plain_reason: "Automatic cleaning is on: only Safe-to-clean files are moved \
                       to Cleaned items, where they can be put back. Docker things, \
                       extra project copies and Check-first items are never included."
            .to_string(),
    }
}

/// The plan actions auto-clean may consider (see
/// `executor::auto_clean_candidate` for the rule). Execution still
/// re-proves each one; this filter is the policy fence.
pub fn auto_clean_candidates(actions: &[PlanAction]) -> Vec<PlanAction> {
    actions
        .iter()
        .filter(|action| auto_clean_candidate(action))
        .cloned()
        .collect()
}

/// What one auto-clean run did (for report, audit and notification).
#[derive(Debug, Clone, Default, Serialize)]
pub struct AutoCleanSummary {
    pub ran: bool,
    /// Approved candidates actually submitted to the executor in
    /// this run (0 when auto-clean did not run). Quarantined +
    /// skipped + failed accounts for exactly these.
    pub considered: u64,
    pub quarantined: u64,
    pub skipped: u64,
    pub failed: u64,
    /// Allocated bytes moved to quarantine. Frees 0 bytes now;
    /// space returns at expiry/delete-now.
    pub allocated_bytes: u64,
    pub retention_days: u64,
}

// ----------------------------------------------------------- notification

/// A plain notification. Its only call to action is review:
/// `cleans_from_notification` is always false by construction.
#[derive(Debug, Clone, Serialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub action_label: String,
    pub opens_review: bool,
    pub cleans_from_notification: bool,
}

/// Build the notification for a check, or `None` when nothing
/// warrants one. Warrants: a budget/low-disk alert, an auto-clean
/// run (D3: "a notification after every run"), expired cleaned
/// items deleted for good, or a purge/auto-clean problem the user
/// must not miss (`problems` are plain-language lines). A purge
/// with no alert still notifies — permanent deletion is never
/// silent, even when automatic cleaning is off.
pub fn build_notification(
    evaluation: &BudgetEvaluation,
    safe_filesystem_bytes: u64,
    safe_filesystem_count: u64,
    auto_clean: Option<&AutoCleanSummary>,
    expired_purged: Option<(u64, u64)>,
    problems: &[String],
) -> Option<Notification> {
    let auto_ran = auto_clean.map(|summary| summary.ran).unwrap_or(false);
    let purged_any = expired_purged.map(|(count, _)| count > 0).unwrap_or(false);
    let auto_failed = auto_clean
        .map(|summary| summary.failed > 0)
        .unwrap_or(false);
    if !evaluation.alert && !auto_ran && !purged_any && problems.is_empty() && !auto_failed {
        return None;
    }
    let title = if evaluation.low_disk {
        "Your disk is almost full"
    } else if !problems.is_empty() || auto_failed {
        "Tidyard scheduled check needs attention"
    } else if auto_ran {
        "Tidyard cleaned some safe leftovers"
    } else if purged_any && !evaluation.alert {
        "Tidyard deleted expired cleaned items"
    } else {
        "Tidyard found space that can be cleaned"
    }
    .to_string();

    let mut parts: Vec<String> = Vec::new();
    if evaluation.low_disk {
        if let Some(disk) = &evaluation.disk {
            parts.push(format!("Only {} is free.", humanize(disk.available_bytes)));
        }
    }
    if let Some(summary) = auto_clean.filter(|summary| summary.ran) {
        if summary.quarantined > 0 {
            parts.push(format!(
                "Tidyard moved {} safe thing(s) ({}) to Cleaned items. You can put \
                 them back for {} days. Space is freed for good after that, or when \
                 you delete them for good.",
                summary.quarantined,
                humanize(summary.allocated_bytes),
                summary.retention_days
            ));
        } else {
            parts.push(
                "Tidyard checked for safe leftovers to clean automatically and \
                 found nothing it could prove safe, so nothing was cleaned."
                    .to_string(),
            );
        }
        if summary.skipped > 0 {
            parts.push(format!(
                "{} thing(s) were skipped because Tidyard could not prove they \
                 were still safe.",
                summary.skipped
            ));
        }
        if summary.failed > 0 {
            parts.push(format!(
                "{} thing(s) could not be cleaned automatically. Open Tidyard \
                 to see what happened; nothing was forced.",
                summary.failed
            ));
        }
    } else if evaluation.alert && safe_filesystem_bytes > 0 {
        parts.push(format!(
            "Tidyard found {} in {} thing(s) that can be safely cleaned.",
            humanize(safe_filesystem_bytes),
            safe_filesystem_count
        ));
    } else if evaluation.alert && evaluation.reclaimable_bytes > 0 {
        parts.push(format!(
            "Tidyard found {} that might be cleaned — some of it needs you to \
             check first.",
            humanize(evaluation.reclaimable_bytes)
        ));
    }
    if let Some((count, allocated)) = expired_purged.filter(|(count, _)| *count > 0) {
        parts.push(format!(
            "{} expired cleaned item(s) whose put-back window had ended were \
             deleted for good ({}). They cannot be put back.",
            count,
            humanize(allocated)
        ));
    }
    for problem in problems {
        parts.push(problem.clone());
    }
    parts.push(if auto_ran || purged_any || !problems.is_empty() {
        "Open Tidyard to review Cleaned items. Nothing else is cleaned from this \
         notification."
            .to_string()
    } else {
        "Open Tidyard to review what can be cleaned. Nothing is cleaned from this \
         notification."
            .to_string()
    });

    Some(Notification {
        title,
        body: parts.join(" "),
        action_label: "Open Tidyard to review".to_string(),
        opens_review: true,
        cleans_from_notification: false,
    })
}

/// What happened when delivery was attempted (or suppressed).
#[derive(Debug, Clone, Serialize)]
pub struct NotifyOutcome {
    pub delivered: bool,
    /// `desktop (<program>)` | `log` | `suppressed` | `none`.
    pub method: String,
    pub detail: Option<String>,
}

/// Notification delivery abstraction: OS desktop command where
/// available, plain log fallback otherwise.
pub trait Notifier {
    fn notify(&self, notification: &Notification) -> NotifyOutcome;
}

/// Append-only plain log notifier (headless fallback).
pub struct LogNotifier {
    pub path: PathBuf,
    pub now_unix: Option<i64>,
}

impl LogNotifier {
    pub fn new(path: PathBuf) -> LogNotifier {
        LogNotifier {
            path,
            now_unix: None,
        }
    }
}

impl Notifier for LogNotifier {
    fn notify(&self, notification: &Notification) -> NotifyOutcome {
        use std::io::Write;
        let now = self.now_unix.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });
        let write = (|| -> std::io::Result<()> {
            if let Some(parent) = self.path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            writeln!(
                file,
                "[{now}] {} — {}",
                notification.title, notification.body
            )
        })();
        match write {
            Ok(()) => NotifyOutcome {
                delivered: true,
                method: "log".to_string(),
                detail: Some(format!(
                    "written to the notification log at {}",
                    self.path.display()
                )),
            },
            Err(e) => NotifyOutcome {
                delivered: false,
                method: "log".to_string(),
                detail: Some(format!(
                    "could not write the notification log at {}: {e}",
                    self.path.display()
                )),
            },
        }
    }
}

/// Desktop notifier via the OS command, with log fallback.
pub struct OsNotifier {
    pub os: OsKind,
    pub runner: Box<dyn CommandRunner>,
    pub fallback_log: Option<PathBuf>,
}

impl Notifier for OsNotifier {
    fn notify(&self, notification: &Notification) -> NotifyOutcome {
        let (program, args) = notification_command(self.os, notification);
        match self.runner.run(&program, &args, None) {
            Ok(output) if output.success => NotifyOutcome {
                delivered: true,
                method: format!("desktop ({program})"),
                detail: None,
            },
            Ok(output) => {
                let why = format!(
                    "{program} exited {}: {}",
                    output
                        .code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".into()),
                    output.stderr.trim()
                );
                self.fallback(notification, why)
            }
            Err(e) => self.fallback(notification, e),
        }
    }
}

impl OsNotifier {
    fn fallback(&self, notification: &Notification, why: String) -> NotifyOutcome {
        match &self.fallback_log {
            Some(path) => {
                let mut outcome = LogNotifier::new(path.clone()).notify(notification);
                outcome.detail = Some(match outcome.detail {
                    Some(detail) => format!("desktop notification unavailable ({why}); {detail}"),
                    None => format!("desktop notification unavailable ({why})"),
                });
                outcome
            }
            None => NotifyOutcome {
                delivered: false,
                method: "none".to_string(),
                detail: Some(format!("desktop notification unavailable ({why})")),
            },
        }
    }
}

fn escape_double_quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Absolute path to a Windows system program under System32, so a
/// planted `schtasks.exe`/`powershell.exe` earlier on PATH (or in
/// the working directory) is never what Tidyard runs (L2). The
/// system root comes from `SystemRoot`/`WINDIR` when it looks like
/// a plain absolute Windows path, else the conventional default.
pub fn windows_system_program(name: &str) -> String {
    let root = std::env::var("SystemRoot")
        .ok()
        .or_else(|| std::env::var("WINDIR").ok())
        .filter(|root| valid_windows_root(root))
        .unwrap_or_else(|| "C:\\Windows".to_string());
    windows_system_program_in(&root, name)
}

fn valid_windows_root(root: &str) -> bool {
    let bytes = root.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
        && !root.chars().any(|c| c.is_control() || c == '"')
}

fn windows_system_program_in(root: &str, name: &str) -> String {
    format!("{}\\System32\\{name}", root.trim_end_matches(['\\', '/']))
}

/// The OS desktop-notification command for a notification, as pure
/// data. Windows/macOS forms are constructed and unit-tested;
/// runtime behaviour is unverified until OS validation (design §3).
pub fn notification_command(os: OsKind, notification: &Notification) -> (String, Vec<String>) {
    match os {
        OsKind::Linux => (
            "notify-send".to_string(),
            vec![
                "--app-name=Tidyard".to_string(),
                notification.title.clone(),
                notification.body.clone(),
            ],
        ),
        OsKind::MacOs => (
            "osascript".to_string(),
            vec![
                "-e".to_string(),
                format!(
                    "display notification \"{}\" with title \"{}\"",
                    escape_double_quoted(&notification.body),
                    escape_double_quoted(&notification.title)
                ),
            ],
        ),
        OsKind::Windows => {
            // Balloon tip via WinForms; the process must stay alive
            // while the tip shows. Single-quoted PowerShell strings
            // escape by doubling the quote.
            let title = notification.title.replace('\'', "''");
            let body = notification.body.replace('\'', "''");
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $n = New-Object System.Windows.Forms.NotifyIcon; \
                 $n.Icon = [System.Drawing.SystemIcons]::Information; \
                 $n.Visible = $true; \
                 $n.ShowBalloonTip(10000, '{title}', '{body}', \
                 [System.Windows.Forms.ToolTipIcon]::Info); \
                 Start-Sleep -Seconds 11; $n.Dispose()"
            );
            (
                windows_system_program("powershell.exe"),
                vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-WindowStyle".to_string(),
                    "Hidden".to_string(),
                    "-Command".to_string(),
                    script,
                ],
            )
        }
    }
}

// ---------------------------------------------------------- command runner

/// Captured result of one OS command.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs OS commands (scheduler registration, notifications).
/// Injected so tests record instead of executing.
pub trait CommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&str>,
    ) -> Result<CommandOutput, String>;
}

/// The real runner: `std::process::Command`, no shell anywhere,
/// with a hard timeout so a hung scheduler/notification command
/// can never hang a scheduled check forever (L2). The default
/// (30s) comfortably covers the Windows balloon tip's 11s sleep.
pub struct RealCommandRunner {
    pub timeout: std::time::Duration,
}

impl Default for RealCommandRunner {
    fn default() -> RealCommandRunner {
        RealCommandRunner {
            timeout: std::time::Duration::from_secs(30),
        }
    }
}

impl RealCommandRunner {
    pub fn with_timeout(timeout: std::time::Duration) -> RealCommandRunner {
        RealCommandRunner { timeout }
    }
}

impl CommandRunner for RealCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&str>,
    ) -> Result<CommandOutput, String> {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let mut command = Command::new(program);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Own process group, so a timeout can stop the whole
            // tree (a grandchild holding the pipes would otherwise
            // keep the reader threads — and the check — waiting).
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("could not run {program}: {e}"))?;
        // Drain pipes on threads: a child filling a pipe buffer
        // while we only poll try_wait would deadlock.
        let mut stdout_pipe = child.stdout.take();
        let stdout_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let mut stderr_pipe = child.stderr.take();
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        if let Some(input) = stdin {
            if let Some(mut pipe) = child.stdin.take() {
                let input = input.to_string();
                std::thread::spawn(move || {
                    let _ = pipe.write_all(input.as_bytes());
                });
            }
        }
        let deadline = std::time::Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        #[cfg(unix)]
                        {
                            // SAFETY: kill(2) on our own child's
                            // process group; failure is ignored.
                            unsafe {
                                libc::kill(-(child.id() as i32), libc::SIGKILL);
                            }
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_thread.join();
                        let _ = stderr_thread.join();
                        return Err(format!(
                            "{program} did not finish within {:?} and was stopped",
                            self.timeout
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(format!("could not wait for {program}: {e}")),
            }
        };
        let stdout = stdout_thread.join().unwrap_or_default();
        let stderr = stderr_thread.join().unwrap_or_default();
        Ok(CommandOutput {
            success: status.success(),
            code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

// ----------------------------------------------------- scheduler register

/// Windows Task Scheduler task name.
pub const WINDOWS_TASK_NAME: &str = "Tidyard Scheduled Check";
/// launchd label / plist basename stem.
pub const LAUNCHD_LABEL: &str = "tidyard.scheduled-check";
/// systemd user unit basename stem.
pub const SYSTEMD_UNIT: &str = "tidyard-check";
/// Marker lines fencing Tidyard's block in the user's crontab.
pub const CRON_BEGIN: &str = "# BEGIN tidyard scheduled check (managed by `tidyard schedule`)";
pub const CRON_END: &str = "# END tidyard scheduled check";

/// Which OS scheduler a registration targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleBackend {
    WindowsTaskScheduler,
    MacOsLaunchd,
    LinuxSystemd,
    LinuxCron,
}

impl ScheduleBackend {
    pub fn label(self) -> &'static str {
        match self {
            ScheduleBackend::WindowsTaskScheduler => "Windows Task Scheduler",
            ScheduleBackend::MacOsLaunchd => "macOS launchd",
            ScheduleBackend::LinuxSystemd => "systemd user timer",
            ScheduleBackend::LinuxCron => "cron",
        }
    }
    /// Default backend for an OS; Linux prefers systemd, cron is
    /// the explicit fallback (`--backend cron`).
    pub fn for_os(os: OsKind) -> ScheduleBackend {
        match os {
            OsKind::Windows => ScheduleBackend::WindowsTaskScheduler,
            OsKind::MacOs => ScheduleBackend::MacOsLaunchd,
            OsKind::Linux => ScheduleBackend::LinuxSystemd,
        }
    }
}

/// A path that will be embedded in a scheduler registration
/// (systemd unit, crontab line, launchd plist, schtasks `/TR`)
/// must be absolute, valid UTF-8, and free of control characters
/// (H1): a newline in a path would otherwise inject extra unit /
/// crontab / plist lines — a second command — into a file the OS
/// runs unattended. Refused, never escaped-and-hoped.
fn validate_schedule_path(label: &str, path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "the {label} path must be absolute, got {}",
            path.display()
        ));
    }
    let Some(text) = path.to_str() else {
        return Err(format!(
            "the {label} path is not valid UTF-8 and cannot be registered safely: {}",
            path.display()
        ));
    };
    if let Some(control) = text.chars().find(|c| c.is_control()) {
        return Err(format!(
            "the {label} path contains a control character ({control:?}) and \
             cannot be registered safely: {text:?}. Move Tidyard (or the \
             config file) to a folder without control characters in its \
             name and try again."
        ));
    }
    Ok(())
}

/// What to register: run `<exe> check --scheduled [--config <path>]`
/// on a cadence. Paths are absolute so the scheduled process does
/// not depend on the installer's working directory or environment.
#[derive(Debug, Clone)]
pub struct ScheduleSpec {
    pub exe: PathBuf,
    pub config_path: Option<PathBuf>,
    pub cadence: ScheduleCadence,
    /// 0 = Monday .. 6 = Sunday (weekly cadence only).
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
}

impl ScheduleSpec {
    pub fn new(
        exe: PathBuf,
        config_path: Option<PathBuf>,
        cadence: ScheduleCadence,
        weekday: u8,
        hour: u8,
        minute: u8,
    ) -> Result<ScheduleSpec, String> {
        validate_schedule_path("tidyard program", &exe)?;
        if let Some(path) = &config_path {
            validate_schedule_path("config", path)?;
        }
        if weekday > 6 || hour > 23 || minute > 59 {
            return Err("weekday/time out of range".to_string());
        }
        Ok(ScheduleSpec {
            exe,
            config_path,
            cadence,
            weekday,
            hour,
            minute,
        })
    }

    /// Spec from config cadence fields (validated by config parse).
    pub fn from_config(
        config: &Config,
        exe: PathBuf,
        config_path: Option<PathBuf>,
    ) -> Result<ScheduleSpec, String> {
        let weekday = parse_weekday(&config.scheduled_check_weekday)
            .ok_or_else(|| format!("bad weekday {:?}", config.scheduled_check_weekday))?;
        let (hour, minute) = parse_time_of_day(&config.scheduled_check_time)
            .ok_or_else(|| format!("bad time {:?}", config.scheduled_check_time))?;
        ScheduleSpec::new(
            exe,
            config_path,
            config.scheduled_check_cadence,
            weekday,
            hour,
            minute,
        )
    }

    /// Backend-specific path rules that cannot be escaped safely
    /// (H1). Windows Task Scheduler's `/TR` value is one quoted
    /// string with no reliable way to embed a double quote, so a
    /// quote in the exe/config path is refused outright instead of
    /// risking a different command being registered. A trailing
    /// backslash would escape the closing quote the same way.
    pub fn validate_for_backend(&self, backend: ScheduleBackend) -> Result<(), String> {
        if backend == ScheduleBackend::WindowsTaskScheduler {
            for (label, path) in [
                ("tidyard program", Some(&self.exe)),
                ("config", self.config_path.as_ref()),
            ] {
                if let Some(path) = path {
                    let text = path.to_string_lossy();
                    if text.contains('"') {
                        return Err(format!(
                            "the {label} path contains a double-quote character, \
                             which Windows Task Scheduler cannot register safely: \
                             {text:?}. Move Tidyard (or the config file) to a \
                             folder without a quote in its name and try again."
                        ));
                    }
                    if text.ends_with('\\') {
                        return Err(format!(
                            "the {label} path ends with a backslash, which Windows \
                             Task Scheduler cannot register safely: {text:?}"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Arguments after the exe: the scheduled check itself.
    pub fn command_args(&self) -> Vec<String> {
        let mut args = vec!["check".to_string(), "--scheduled".to_string()];
        if let Some(path) = &self.config_path {
            args.push("--config".to_string());
            args.push(path.display().to_string());
        }
        args
    }

    /// Plain summary: "Tidyard checks every Monday at 09:00".
    pub fn plain_summary(&self) -> String {
        match self.cadence {
            ScheduleCadence::Daily => {
                format!(
                    "Tidyard checks every day at {:02}:{:02}",
                    self.hour, self.minute
                )
            }
            ScheduleCadence::Weekly => format!(
                "Tidyard checks every {} at {:02}:{:02}",
                weekday_name(self.weekday),
                self.hour,
                self.minute
            ),
        }
    }
}

/// Capitalised weekday name for 0=Monday..6=Sunday.
pub fn weekday_name(weekday: u8) -> &'static str {
    [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ][(weekday.min(6)) as usize]
}

fn weekday_short(weekday: u8) -> &'static str {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][(weekday.min(6)) as usize]
}

/// One registration step, as pure data.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleStep {
    RunCommand {
        description: String,
        program: String,
        args: Vec<String>,
        /// Failure is noted but does not stop the plan (e.g.
        /// unloading a launchd job that was never loaded).
        ignore_failure: bool,
    },
    WriteFile {
        description: String,
        path: String,
        contents: String,
    },
    RemoveFile {
        description: String,
        path: String,
    },
    /// Insert/replace Tidyard's marker block in the user crontab.
    UpsertCronBlock {
        description: String,
        line: String,
    },
    /// Remove Tidyard's marker block from the user crontab.
    RemoveCronBlock {
        description: String,
    },
}

impl ScheduleStep {
    pub fn description(&self) -> &str {
        match self {
            ScheduleStep::RunCommand { description, .. }
            | ScheduleStep::WriteFile { description, .. }
            | ScheduleStep::RemoveFile { description, .. }
            | ScheduleStep::UpsertCronBlock { description, .. }
            | ScheduleStep::RemoveCronBlock { description } => description,
        }
    }
    /// Human rendering for dry-run output (exact command / file).
    pub fn display(&self) -> String {
        match self {
            ScheduleStep::RunCommand { program, args, .. } => {
                let mut text = program.clone();
                for arg in args {
                    text.push(' ');
                    text.push_str(&display_quote(arg));
                }
                text
            }
            ScheduleStep::WriteFile { path, contents, .. } => {
                format!("write {path}:\n{}", indent(contents))
            }
            ScheduleStep::RemoveFile { path, .. } => format!("remove {path}"),
            ScheduleStep::UpsertCronBlock { line, .. } => {
                format!("add to your crontab:\n{}", indent(&cron_block(line)))
            }
            ScheduleStep::RemoveCronBlock { .. } => {
                "remove Tidyard's block from your crontab".to_string()
            }
        }
    }
}

fn display_quote(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A full install/uninstall plan for one backend.
#[derive(Debug, Clone, Serialize)]
pub struct SchedulePlan {
    pub backend: ScheduleBackend,
    pub plain_summary: String,
    pub steps: Vec<ScheduleStep>,
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// launchd plist path under a home directory.
pub fn launchd_plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

/// systemd user unit paths (service, timer) under a home directory.
pub fn systemd_unit_paths(home: &Path) -> (PathBuf, PathBuf) {
    let dir = home.join(".config").join("systemd").join("user");
    (
        dir.join(format!("{SYSTEMD_UNIT}.service")),
        dir.join(format!("{SYSTEMD_UNIT}.timer")),
    )
}

fn launchd_plist(spec: &ScheduleSpec, home: &Path) -> String {
    let mut program_args = vec![spec.exe.display().to_string()];
    program_args.extend(spec.command_args());
    let args_xml = program_args
        .iter()
        .map(|arg| format!("        <string>{}</string>", xml_escape(arg)))
        .collect::<Vec<_>>()
        .join("\n");
    // launchd Weekday: 0 and 7 are Sunday, 1 is Monday.
    let calendar = match spec.cadence {
        ScheduleCadence::Daily => format!(
            "        <key>Hour</key>\n        <integer>{}</integer>\n        \
             <key>Minute</key>\n        <integer>{}</integer>",
            spec.hour, spec.minute
        ),
        ScheduleCadence::Weekly => format!(
            "        <key>Weekday</key>\n        <integer>{}</integer>\n        \
             <key>Hour</key>\n        <integer>{}</integer>\n        \
             <key>Minute</key>\n        <integer>{}</integer>",
            spec.weekday + 1,
            spec.hour,
            spec.minute
        ),
    };
    let log = home.join("Library").join("Logs").join("tidyard-check.log");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20   <key>Label</key>\n\
         \x20   <string>{LAUNCHD_LABEL}</string>\n\
         \x20   <key>ProgramArguments</key>\n\
         \x20   <array>\n{args_xml}\n\
         \x20   </array>\n\
         \x20   <key>StartCalendarInterval</key>\n\
         \x20   <dict>\n{calendar}\n\
         \x20   </dict>\n\
         \x20   <key>RunAtLoad</key>\n\
         \x20   <false/>\n\
         \x20   <key>StandardOutPath</key>\n\
         \x20   <string>{}</string>\n\
         \x20   <key>StandardErrorPath</key>\n\
         \x20   <string>{}</string>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(&log.display().to_string()),
        xml_escape(&log.display().to_string())
    )
}

fn systemd_quote(arg: &str) -> String {
    // systemd ExecStart quoting: double quotes, backslash escapes,
    // % is a specifier introducer so literal % doubles, and $ is a
    // variable reference ($HOME, ${...}) so literal $ doubles to
    // $$ (H1) — otherwise systemd would substitute environment
    // variables into the registered command.
    format!(
        "\"{}\"",
        arg.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
    )
}

fn systemd_service(spec: &ScheduleSpec) -> String {
    let mut exec = systemd_quote(&spec.exe.display().to_string());
    for arg in spec.command_args() {
        exec.push(' ');
        exec.push_str(&systemd_quote(&arg));
    }
    format!(
        "[Unit]\n\
         Description=Tidyard scheduled disk check\n\n\
         [Service]\n\
         Type=oneshot\n\
         ExecStart={exec}\n"
    )
}

fn systemd_timer(spec: &ScheduleSpec) -> String {
    let calendar = match spec.cadence {
        ScheduleCadence::Daily => format!("*-*-* {:02}:{:02}:00", spec.hour, spec.minute),
        ScheduleCadence::Weekly => format!(
            "{} *-*-* {:02}:{:02}:00",
            weekday_short(spec.weekday),
            spec.hour,
            spec.minute
        ),
    };
    format!(
        "[Unit]\n\
         Description=Run the Tidyard scheduled disk check\n\n\
         [Timer]\n\
         OnCalendar={calendar}\n\
         Persistent=true\n\n\
         [Install]\n\
         WantedBy=timers.target\n"
    )
}

/// The cron line for a spec. cron weekday: 0/7 Sunday, 1 Monday.
/// `%` in a crontab command is a newline to cron, so it is escaped.
pub fn cron_line(spec: &ScheduleSpec) -> String {
    let mut command = shell_quote(&spec.exe.display().to_string());
    for arg in spec.command_args() {
        command.push(' ');
        command.push_str(&shell_quote(&arg));
    }
    let command = command.replace('%', "\\%");
    match spec.cadence {
        ScheduleCadence::Daily => format!("{} {} * * * {command}", spec.minute, spec.hour),
        ScheduleCadence::Weekly => format!(
            "{} {} * * {} {command}",
            spec.minute,
            spec.hour,
            spec.weekday + 1
        ),
    }
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | ':' | '='))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Tidyard's marker-fenced crontab block for one cron line.
pub fn cron_block(line: &str) -> String {
    format!("{CRON_BEGIN}\n{line}\n{CRON_END}\n")
}

/// Parse Tidyard's marker block in crontab text (M4). Exactly one
/// well-formed block (BEGIN, one command line, END) or no block at
/// all is acceptable. Anything else — an unterminated block, a
/// stray END, nested/duplicate blocks, an empty block, extra lines
/// inside — is malformed: the caller must refuse and write
/// nothing, because guessing which lines are Tidyard's could
/// delete or keep the wrong cron jobs.
pub fn parse_cron_block(existing: &str) -> Result<Option<String>, String> {
    let mut state = 0u8; // 0 outside, 1 inside, 2 done
    let mut line: Option<String> = None;
    for raw in existing.lines() {
        let trimmed = raw.trim();
        if trimmed == CRON_BEGIN {
            match state {
                0 => state = 1,
                1 => {
                    return Err("your crontab has a Tidyard block inside another Tidyard \
                         block (duplicate BEGIN marker)"
                        .to_string())
                }
                _ => {
                    return Err("your crontab has more than one Tidyard block (duplicate \
                         BEGIN marker)"
                        .to_string())
                }
            }
            continue;
        }
        if trimmed == CRON_END {
            match state {
                1 => state = 2,
                0 => {
                    return Err("your crontab has a Tidyard END marker with no matching \
                         BEGIN marker"
                        .to_string())
                }
                _ => return Err("your crontab has more than one Tidyard END marker".to_string()),
            }
            continue;
        }
        if state == 1 && !trimmed.is_empty() {
            if line.is_some() {
                return Err("your crontab's Tidyard block contains more than one line".to_string());
            }
            line = Some(trimmed.to_string());
        }
    }
    if state == 1 {
        return Err(
            "your crontab has an unterminated Tidyard block (BEGIN marker with \
             no END marker)"
                .to_string(),
        );
    }
    if state == 2 && line.is_none() {
        return Err("your crontab's Tidyard block is empty (no command line)".to_string());
    }
    Ok(line)
}

fn cron_malformed_refusal(detail: &str) -> String {
    format!(
        "{detail}. Tidyard will not guess which lines are its own, so it changed \
         nothing. Fix the markers in your crontab (`crontab -e`) — exactly one \
         block between the BEGIN and END lines — and try again."
    )
}

/// Insert or replace Tidyard's block in crontab text, preserving
/// everything else. Idempotent. Malformed existing markers are
/// refused (M4) — no rewritten crontab is produced at all.
pub fn upsert_cron_block(existing: &str, line: &str) -> Result<String, String> {
    parse_cron_block(existing).map_err(|e| cron_malformed_refusal(&e))?;
    let without = remove_cron_block(existing)?;
    let mut out = without;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&cron_block(line));
    Ok(out)
}

/// Remove Tidyard's block (and only it) from crontab text.
/// Malformed markers are refused (M4), never partially removed.
pub fn remove_cron_block(existing: &str) -> Result<String, String> {
    parse_cron_block(existing).map_err(|e| cron_malformed_refusal(&e))?;
    let mut out = String::new();
    let mut in_block = false;
    for line in existing.lines() {
        if line.trim() == CRON_BEGIN {
            in_block = true;
            continue;
        }
        if in_block {
            if line.trim() == CRON_END {
                in_block = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// Does this crontab text contain Tidyard's block? Returns its
/// line. Malformed markers are an error, not "not registered".
pub fn cron_block_line(existing: &str) -> Result<Option<String>, String> {
    parse_cron_block(existing).map_err(|e| cron_malformed_refusal(&e))
}

fn schtasks_create_args(spec: &ScheduleSpec) -> Vec<String> {
    // /TR value: quoted exe + args, as one argument (no shell).
    let mut task_run = format!("\"{}\"", spec.exe.display());
    for arg in spec.command_args() {
        task_run.push(' ');
        if arg.contains(' ') {
            task_run.push_str(&format!("\"{arg}\""));
        } else {
            task_run.push_str(&arg);
        }
    }
    let mut args = vec![
        "/Create".to_string(),
        "/TN".to_string(),
        WINDOWS_TASK_NAME.to_string(),
        "/TR".to_string(),
        task_run,
        "/SC".to_string(),
    ];
    match spec.cadence {
        ScheduleCadence::Daily => args.push("DAILY".to_string()),
        ScheduleCadence::Weekly => {
            args.push("WEEKLY".to_string());
            args.push("/D".to_string());
            args.push(weekday_short(spec.weekday).to_ascii_uppercase());
        }
    }
    args.push("/ST".to_string());
    args.push(format!("{:02}:{:02}", spec.hour, spec.minute));
    args.push("/F".to_string());
    args
}

/// Build the install plan for a backend. `uid` is the macOS user
/// id for the launchd GUI domain (ignored elsewhere).
pub fn build_install_plan(
    spec: &ScheduleSpec,
    backend: ScheduleBackend,
    home: &Path,
    uid: Option<u32>,
) -> SchedulePlan {
    let steps = match backend {
        ScheduleBackend::WindowsTaskScheduler => vec![ScheduleStep::RunCommand {
            description: format!(
                "register the \"{WINDOWS_TASK_NAME}\" task with Windows Task Scheduler"
            ),
            program: windows_system_program("schtasks.exe"),
            args: schtasks_create_args(spec),
            ignore_failure: false,
        }],
        ScheduleBackend::MacOsLaunchd => {
            let plist = launchd_plist_path(home);
            let domain = format!("gui/{}", uid.unwrap_or(501));
            vec![
                ScheduleStep::WriteFile {
                    description: "write the launchd LaunchAgent".to_string(),
                    path: plist.display().to_string(),
                    contents: launchd_plist(spec, home),
                },
                ScheduleStep::RunCommand {
                    description: "unload any previous Tidyard scheduled check".to_string(),
                    program: "launchctl".to_string(),
                    args: vec!["bootout".to_string(), format!("{domain}/{LAUNCHD_LABEL}")],
                    ignore_failure: true,
                },
                ScheduleStep::RunCommand {
                    description: "load the Tidyard scheduled check".to_string(),
                    program: "launchctl".to_string(),
                    args: vec!["bootstrap".to_string(), domain, plist.display().to_string()],
                    ignore_failure: false,
                },
            ]
        }
        ScheduleBackend::LinuxSystemd => {
            let (service, timer) = systemd_unit_paths(home);
            vec![
                ScheduleStep::WriteFile {
                    description: "write the systemd user service".to_string(),
                    path: service.display().to_string(),
                    contents: systemd_service(spec),
                },
                ScheduleStep::WriteFile {
                    description: "write the systemd user timer".to_string(),
                    path: timer.display().to_string(),
                    contents: systemd_timer(spec),
                },
                ScheduleStep::RunCommand {
                    description: "reload systemd user units".to_string(),
                    program: "systemctl".to_string(),
                    args: vec!["--user".to_string(), "daemon-reload".to_string()],
                    ignore_failure: false,
                },
                ScheduleStep::RunCommand {
                    description: "enable and start the Tidyard check timer".to_string(),
                    program: "systemctl".to_string(),
                    args: vec![
                        "--user".to_string(),
                        "enable".to_string(),
                        "--now".to_string(),
                        format!("{SYSTEMD_UNIT}.timer"),
                    ],
                    ignore_failure: false,
                },
            ]
        }
        ScheduleBackend::LinuxCron => vec![ScheduleStep::UpsertCronBlock {
            description: "add Tidyard's scheduled check to your crontab".to_string(),
            line: cron_line(spec),
        }],
    };
    SchedulePlan {
        backend,
        plain_summary: spec.plain_summary(),
        steps,
    }
}

/// Build the uninstall plan for a backend.
pub fn build_uninstall_plan(
    backend: ScheduleBackend,
    home: &Path,
    uid: Option<u32>,
) -> SchedulePlan {
    let steps = match backend {
        ScheduleBackend::WindowsTaskScheduler => vec![ScheduleStep::RunCommand {
            description: format!(
                "delete the \"{WINDOWS_TASK_NAME}\" task from Windows Task Scheduler"
            ),
            program: windows_system_program("schtasks.exe"),
            args: vec![
                "/Delete".to_string(),
                "/TN".to_string(),
                WINDOWS_TASK_NAME.to_string(),
                "/F".to_string(),
            ],
            ignore_failure: false,
        }],
        ScheduleBackend::MacOsLaunchd => {
            let plist = launchd_plist_path(home);
            let domain = format!("gui/{}", uid.unwrap_or(501));
            vec![
                ScheduleStep::RunCommand {
                    description: "unload the Tidyard scheduled check".to_string(),
                    program: "launchctl".to_string(),
                    args: vec!["bootout".to_string(), format!("{domain}/{LAUNCHD_LABEL}")],
                    ignore_failure: true,
                },
                ScheduleStep::RemoveFile {
                    description: "remove the launchd LaunchAgent".to_string(),
                    path: plist.display().to_string(),
                },
            ]
        }
        ScheduleBackend::LinuxSystemd => {
            let (service, timer) = systemd_unit_paths(home);
            vec![
                ScheduleStep::RunCommand {
                    description: "disable and stop the Tidyard check timer".to_string(),
                    program: "systemctl".to_string(),
                    args: vec![
                        "--user".to_string(),
                        "disable".to_string(),
                        "--now".to_string(),
                        format!("{SYSTEMD_UNIT}.timer"),
                    ],
                    ignore_failure: true,
                },
                ScheduleStep::RemoveFile {
                    description: "remove the systemd user timer".to_string(),
                    path: timer.display().to_string(),
                },
                ScheduleStep::RemoveFile {
                    description: "remove the systemd user service".to_string(),
                    path: service.display().to_string(),
                },
                ScheduleStep::RunCommand {
                    description: "reload systemd user units".to_string(),
                    program: "systemctl".to_string(),
                    args: vec!["--user".to_string(), "daemon-reload".to_string()],
                    ignore_failure: true,
                },
            ]
        }
        ScheduleBackend::LinuxCron => vec![ScheduleStep::RemoveCronBlock {
            description: "remove Tidyard's scheduled check from your crontab".to_string(),
        }],
    };
    SchedulePlan {
        backend,
        plain_summary: "Tidyard will not check on a schedule".to_string(),
        steps,
    }
}

/// Outcome of running (or dry-running) a schedule plan.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleOutcome {
    pub dry_run: bool,
    pub backend: ScheduleBackend,
    pub plain_summary: String,
    /// Per-step human lines (planned in dry-run, done otherwise).
    pub steps: Vec<String>,
    pub error: Option<String>,
}

/// Registration state, honestly distinguished: `registered: None`
/// means the OS query failed and Tidyard does not know.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleStatus {
    pub backend: ScheduleBackend,
    pub registered: Option<bool>,
    pub active: Option<bool>,
    pub plain_summary: String,
    pub details: Vec<String>,
}

/// How to undo one completed registration step (L1 rollback).
enum Undo {
    RunCommand {
        description: String,
        program: String,
        args: Vec<String>,
    },
    /// Restore a file's prior contents (`None` = it did not exist).
    RestoreFile {
        path: String,
        contents: Option<String>,
    },
    RestoreCrontab {
        contents: String,
    },
}

fn read_prior_file(path: &str) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "could not read the existing {path} before changing it, so Tidyard              changed nothing: {e}"
        )),
    }
}

/// Does this failed command merely say "not registered/loaded"?
/// Only that is forgivable for unload/disable steps (L1).
fn benign_not_registered(output: &CommandOutput) -> bool {
    let text = format!("{} {}", output.stdout, output.stderr).to_ascii_lowercase();
    [
        "not found",
        "does not exist",
        "no such",
        "not loaded",
        "could not find",
        "cannot find",
        "no service",
        "not exist",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Executes schedule plans through an injected runner + home dir.
pub struct ScheduleManager {
    pub home: PathBuf,
    pub uid: Option<u32>,
    pub runner: Box<dyn CommandRunner>,
}

impl ScheduleManager {
    pub fn new(home: PathBuf, runner: Box<dyn CommandRunner>) -> ScheduleManager {
        ScheduleManager {
            home,
            uid: current_uid(),
            runner,
        }
    }

    pub fn install(
        &self,
        spec: &ScheduleSpec,
        backend: ScheduleBackend,
        dry_run: bool,
    ) -> ScheduleOutcome {
        if let Err(e) = spec.validate_for_backend(backend) {
            return ScheduleOutcome {
                dry_run,
                backend,
                plain_summary: spec.plain_summary(),
                steps: Vec::new(),
                error: Some(e),
            };
        }
        let plan = build_install_plan(spec, backend, &self.home, self.uid);
        self.execute(plan, dry_run)
    }

    pub fn uninstall(&self, backend: ScheduleBackend, dry_run: bool) -> ScheduleOutcome {
        let plan = build_uninstall_plan(backend, &self.home, self.uid);
        self.execute(plan, dry_run)
    }

    fn execute(&self, plan: SchedulePlan, dry_run: bool) -> ScheduleOutcome {
        let mut steps = Vec::new();
        if dry_run {
            for step in &plan.steps {
                steps.push(format!(
                    "{}:\n{}",
                    step.description(),
                    indent(&step.display())
                ));
            }
            return ScheduleOutcome {
                dry_run: true,
                backend: plan.backend,
                plain_summary: plan.plain_summary,
                steps,
                error: None,
            };
        }
        // L1: a plan that fails halfway must not leave a half
        // registration behind. Every completed step records how to
        // undo it; on failure the undos run in reverse and any
        // rollback failure is surfaced in the error, never hidden.
        let mut undos: Vec<Undo> = Vec::new();
        for step in &plan.steps {
            match self.execute_step(step) {
                Ok((detail, undo)) => {
                    steps.push(match detail {
                        Some(detail) => format!("{} — {detail}", step.description()),
                        None => step.description().to_string(),
                    });
                    if let Some(undo) = undo {
                        undos.push(undo);
                    }
                }
                Err(e) => {
                    let mut error = format!("{}: {e}", step.description());
                    let rollback_failures = self.rollback(undos, &mut steps);
                    if !rollback_failures.is_empty() {
                        error.push_str(&format!(
                            ". Rolling back the earlier steps also had problems: {}",
                            rollback_failures.join("; ")
                        ));
                    }
                    return ScheduleOutcome {
                        dry_run: false,
                        backend: plan.backend,
                        plain_summary: plan.plain_summary,
                        steps,
                        error: Some(error),
                    };
                }
            }
        }
        ScheduleOutcome {
            dry_run: false,
            backend: plan.backend,
            plain_summary: plan.plain_summary,
            steps,
            error: None,
        }
    }

    fn rollback(&self, undos: Vec<Undo>, steps: &mut Vec<String>) -> Vec<String> {
        let mut failures = Vec::new();
        let mut touched_systemd_units = false;
        for undo in undos.into_iter().rev() {
            let (description, result) = match &undo {
                Undo::RunCommand {
                    description,
                    program,
                    args,
                } => (
                    description.clone(),
                    match self.runner.run(program, args, None) {
                        Ok(output) if output.success => Ok(()),
                        Ok(output) => Err(format!(
                            "{program} exited {}: {}",
                            output
                                .code
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "?".into()),
                            output.stderr.trim()
                        )),
                        Err(e) => Err(e),
                    },
                ),
                Undo::RestoreFile { path, contents } => {
                    if path.contains("tidyard-check.") {
                        touched_systemd_units = true;
                    }
                    let result = match contents {
                        Some(contents) => {
                            let path = Path::new(path);
                            let parent = path.parent().map(|p| p.to_path_buf());
                            match parent {
                                Some(parent) => std::fs::create_dir_all(&parent)
                                    .and_then(|()| std::fs::write(path, contents)),
                                None => std::fs::write(path, contents),
                            }
                            .map_err(|e| {
                                format!("could not restore {path}: {e}", path = path.display())
                            })
                        }
                        None => match std::fs::remove_file(path) {
                            Ok(()) => Ok(()),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                            Err(e) => Err(format!("could not remove {path}: {e}")),
                        },
                    };
                    (format!("restore {path} to how it was"), result)
                }
                Undo::RestoreCrontab { contents } => (
                    "restore your crontab to how it was".to_string(),
                    self.write_crontab(contents),
                ),
            };
            match result {
                Ok(()) => steps.push(format!("rolled back: {description}")),
                Err(e) => {
                    steps.push(format!("rollback failed: {description} — {e}"));
                    failures.push(format!("{description}: {e}"));
                }
            }
        }
        if touched_systemd_units {
            // Unit files changed back; make systemd re-read them.
            match self.runner.run(
                "systemctl",
                &["--user".to_string(), "daemon-reload".to_string()],
                None,
            ) {
                Ok(output) if output.success => {
                    steps.push("rolled back: reload systemd user units".to_string())
                }
                Ok(output) => failures.push(format!(
                    "reload systemd user units: systemctl exited {}: {}",
                    output
                        .code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".into()),
                    output.stderr.trim()
                )),
                Err(e) => failures.push(format!("reload systemd user units: {e}")),
            }
        }
        failures
    }

    fn execute_step(&self, step: &ScheduleStep) -> Result<(Option<String>, Option<Undo>), String> {
        match step {
            ScheduleStep::RunCommand {
                program,
                args,
                ignore_failure,
                ..
            } => match self.runner.run(program, args, None) {
                Ok(output) if output.success => Ok((None, self.reverse_command(program, args))),
                Ok(output) => {
                    let why = format!(
                        "{program} exited {}: {}",
                        output
                            .code
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "?".into()),
                        output.stderr.trim()
                    );
                    // L1: `ignore_failure` only forgives "it was
                    // not registered/loaded anyway" — the desired
                    // end state. Any other failure (permissions,
                    // broken user manager, ...) is surfaced, in
                    // uninstall just as much as install.
                    if *ignore_failure && benign_not_registered(&output) {
                        Ok((
                            Some(format!("not registered anyway, continuing ({why})")),
                            None,
                        ))
                    } else {
                        Err(why)
                    }
                }
                Err(e) => Err(e),
            },
            ScheduleStep::WriteFile { path, contents, .. } => {
                let prior = read_prior_file(path)?;
                let path_ref = Path::new(path);
                if let Some(parent) = path_ref.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
                }
                std::fs::write(path_ref, contents)
                    .map_err(|e| format!("could not write {}: {e}", path_ref.display()))?;
                Ok((
                    Some(path.clone()),
                    Some(Undo::RestoreFile {
                        path: path.clone(),
                        contents: prior,
                    }),
                ))
            }
            ScheduleStep::RemoveFile { path, .. } => {
                let prior = read_prior_file(path)?;
                match std::fs::remove_file(path) {
                    Ok(()) => Ok((
                        Some(path.clone()),
                        Some(Undo::RestoreFile {
                            path: path.clone(),
                            contents: prior,
                        }),
                    )),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        Ok((Some(format!("{path} was already gone")), None))
                    }
                    Err(e) => Err(format!("could not remove {path}: {e}")),
                }
            }
            ScheduleStep::UpsertCronBlock { line, .. } => {
                let existing = self.read_crontab()?;
                // M4: malformed markers refuse before any write.
                let updated = upsert_cron_block(&existing, line)?;
                self.write_crontab(&updated)?;
                Ok((None, Some(Undo::RestoreCrontab { contents: existing })))
            }
            ScheduleStep::RemoveCronBlock { .. } => {
                let existing = self.read_crontab()?;
                if cron_block_line(&existing)?.is_none() {
                    return Ok((
                        Some("no Tidyard block was in your crontab".to_string()),
                        None,
                    ));
                }
                let updated = remove_cron_block(&existing)?;
                self.write_crontab(&updated)?;
                Ok((None, Some(Undo::RestoreCrontab { contents: existing })))
            }
        }
    }

    /// How to undo a scheduler command that just succeeded, where
    /// a safe reverse exists.
    fn reverse_command(&self, program: &str, args: &[String]) -> Option<Undo> {
        let has = |needle: &str| args.iter().any(|a| a == needle);
        let run = |description: &str, program: &str, args: Vec<String>| {
            Some(Undo::RunCommand {
                description: description.to_string(),
                program: program.to_string(),
                args,
            })
        };
        if program.ends_with("schtasks.exe") && has("/Create") {
            return run(
                "delete the Windows task again",
                program,
                vec![
                    "/Delete".to_string(),
                    "/TN".to_string(),
                    WINDOWS_TASK_NAME.to_string(),
                    "/F".to_string(),
                ],
            );
        }
        if program == "launchctl" && has("bootstrap") {
            let domain = args.get(1)?.clone();
            return run(
                "unload the launchd job again",
                program,
                vec!["bootout".to_string(), format!("{domain}/{LAUNCHD_LABEL}")],
            );
        }
        if program == "launchctl" && has("bootout") {
            let target = args.get(1)?.clone();
            let domain = target.split('/').take(2).collect::<Vec<_>>().join("/");
            return run(
                "load the launchd job again",
                program,
                vec![
                    "bootstrap".to_string(),
                    domain,
                    launchd_plist_path(&self.home).display().to_string(),
                ],
            );
        }
        if program == "systemctl" && has("enable") {
            return run(
                "disable the systemd timer again",
                program,
                vec![
                    "--user".to_string(),
                    "disable".to_string(),
                    "--now".to_string(),
                    format!("{SYSTEMD_UNIT}.timer"),
                ],
            );
        }
        if program == "systemctl" && has("disable") {
            return run(
                "enable the systemd timer again",
                program,
                vec![
                    "--user".to_string(),
                    "enable".to_string(),
                    "--now".to_string(),
                    format!("{SYSTEMD_UNIT}.timer"),
                ],
            );
        }
        None
    }

    fn read_crontab(&self) -> Result<String, String> {
        match self.runner.run("crontab", &["-l".to_string()], None) {
            Ok(output) if output.success => Ok(output.stdout),
            // `crontab -l` exits non-zero when the user has no
            // crontab yet; that is an empty crontab, not an error,
            // when the message says so.
            Ok(output) if output.stderr.to_ascii_lowercase().contains("no crontab") => {
                Ok(String::new())
            }
            Ok(output) => Err(format!(
                "crontab -l exited {}: {}",
                output
                    .code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into()),
                output.stderr.trim()
            )),
            Err(e) => Err(e),
        }
    }

    fn write_crontab(&self, contents: &str) -> Result<(), String> {
        match self
            .runner
            .run("crontab", &["-".to_string()], Some(contents))
        {
            Ok(output) if output.success => Ok(()),
            Ok(output) => Err(format!(
                "crontab - exited {}: {}",
                output
                    .code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into()),
                output.stderr.trim()
            )),
            Err(e) => Err(e),
        }
    }

    /// Read-only registration status for a backend.
    pub fn status(&self, backend: ScheduleBackend) -> ScheduleStatus {
        match backend {
            ScheduleBackend::WindowsTaskScheduler => self.status_windows(),
            ScheduleBackend::MacOsLaunchd => self.status_launchd(),
            ScheduleBackend::LinuxSystemd => self.status_systemd(),
            ScheduleBackend::LinuxCron => self.status_cron(),
        }
    }

    fn status_windows(&self) -> ScheduleStatus {
        let args = vec![
            "/Query".to_string(),
            "/TN".to_string(),
            WINDOWS_TASK_NAME.to_string(),
            "/FO".to_string(),
            "LIST".to_string(),
            "/V".to_string(),
        ];
        match self
            .runner
            .run(&windows_system_program("schtasks.exe"), &args, None)
        {
            Ok(output) if output.success => {
                let details = parse_schtasks_status(&output.stdout);
                // L1: a registered-but-Disabled task is not
                // active; an unparseable Status is unknown, never
                // assumed active.
                let active = parse_schtasks_active(&output.stdout);
                ScheduleStatus {
                    backend: ScheduleBackend::WindowsTaskScheduler,
                    registered: Some(true),
                    active,
                    plain_summary: match active {
                        Some(true) => format!(
                            "Scheduled check is registered with Windows Task \
                             Scheduler as \"{WINDOWS_TASK_NAME}\" and enabled"
                        ),
                        Some(false) => format!(
                            "Scheduled check is registered with Windows Task \
                             Scheduler as \"{WINDOWS_TASK_NAME}\" but disabled, \
                             so it will not run"
                        ),
                        None => format!(
                            "Scheduled check is registered with Windows Task \
                             Scheduler as \"{WINDOWS_TASK_NAME}\", but Tidyard \
                             could not tell whether it is enabled"
                        ),
                    },
                    details,
                }
            }
            Ok(output) => {
                let text = format!("{} {}", output.stdout, output.stderr).to_ascii_lowercase();
                let missing = text.contains("cannot find")
                    || text.contains("does not exist")
                    || text.contains("not found");
                ScheduleStatus {
                    backend: ScheduleBackend::WindowsTaskScheduler,
                    registered: if missing { Some(false) } else { None },
                    active: if missing { Some(false) } else { None },
                    plain_summary: if missing {
                        "No scheduled check is registered with Windows Task Scheduler".to_string()
                    } else {
                        "Tidyard could not tell whether a scheduled check is \
                         registered with Windows Task Scheduler"
                            .to_string()
                    },
                    details: vec![output.stderr.trim().to_string()],
                }
            }
            Err(e) => ScheduleStatus {
                backend: ScheduleBackend::WindowsTaskScheduler,
                registered: None,
                active: None,
                plain_summary:
                    "Tidyard could not ask Windows Task Scheduler about the scheduled check"
                        .to_string(),
                details: vec![e],
            },
        }
    }

    fn status_launchd(&self) -> ScheduleStatus {
        let plist = launchd_plist_path(&self.home);
        let registered = plist.exists();
        let domain = format!("gui/{}", self.uid.unwrap_or(501));
        let args = vec!["print".to_string(), format!("{domain}/{LAUNCHD_LABEL}")];
        let (active, mut details) = match self.runner.run("launchctl", &args, None) {
            // Loaded only when launchctl actually reports a state;
            // a successful print with no parseable state is
            // unknown, not assumed active (L1).
            Ok(output) if output.success => (
                parse_launchctl_active(&output.stdout),
                parse_launchctl_status(&output.stdout),
            ),
            Ok(output) => (
                if benign_not_registered(&output) {
                    Some(false)
                } else {
                    None
                },
                vec![format!(
                    "launchctl print exited {}: {}",
                    output
                        .code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".into()),
                    output.stderr.trim()
                )],
            ),
            Err(e) => (None, vec![e]),
        };
        details.push(format!("LaunchAgent: {}", plist.display()));
        ScheduleStatus {
            backend: ScheduleBackend::MacOsLaunchd,
            registered: Some(registered),
            active,
            plain_summary: match (registered, active) {
                (true, Some(true)) => {
                    "Scheduled check is registered with launchd and loaded".to_string()
                }
                (true, Some(false)) => {
                    "Scheduled check LaunchAgent exists but is not loaded".to_string()
                }
                (true, None) => "Scheduled check LaunchAgent exists, but Tidyard \
                                  could not tell whether it is loaded"
                    .to_string(),
                (false, _) => "No scheduled check is registered with launchd".to_string(),
            },
            details,
        }
    }

    fn status_systemd(&self) -> ScheduleStatus {
        let (service, timer) = systemd_unit_paths(&self.home);
        let files_exist = service.exists() && timer.exists();
        let query = |verb: &str| {
            self.runner.run(
                "systemctl",
                &[
                    "--user".to_string(),
                    verb.to_string(),
                    format!("{SYSTEMD_UNIT}.timer"),
                ],
                None,
            )
        };
        let mut details = vec![
            format!("service: {}", service.display()),
            format!("timer: {}", timer.display()),
        ];
        let enabled = match query("is-enabled") {
            Ok(output) => {
                let state = output.stdout.trim().to_string();
                details.push(format!("systemctl is-enabled: {state}"));
                match state.as_str() {
                    "enabled" | "enabled-runtime" | "linked" | "linked-runtime" => Some(true),
                    "disabled" | "not-found" | "static" | "masked" | "masked-runtime"
                    | "indirect" | "generated" | "transient" | "bad" => Some(false),
                    _ => None,
                }
            }
            Err(e) => {
                details.push(e);
                None
            }
        };
        let active = match query("is-active") {
            Ok(output) => {
                let state = output.stdout.trim().to_string();
                details.push(format!("systemctl is-active: {state}"));
                match state.as_str() {
                    "active" => Some(true),
                    "inactive" | "failed" => Some(false),
                    _ => None,
                }
            }
            Err(e) => {
                details.push(e);
                None
            }
        };
        let registered = if files_exist || enabled == Some(true) {
            Some(true)
        } else if enabled == Some(false) {
            Some(false)
        } else {
            None
        };
        ScheduleStatus {
            backend: ScheduleBackend::LinuxSystemd,
            registered,
            active,
            plain_summary: match (registered, active) {
                (Some(true), Some(true)) => {
                    "Scheduled check is registered as a systemd user timer and active".to_string()
                }
                (Some(true), Some(false)) => {
                    "Scheduled check systemd units exist but the timer is not active".to_string()
                }
                (Some(true), None) => "Scheduled check systemd units exist, but Tidyard \
                                       could not tell whether the timer is active"
                    .to_string(),
                (Some(false), _) => {
                    "No scheduled check is registered as a systemd user timer".to_string()
                }
                _ => "Tidyard could not tell whether a scheduled check is registered \
                      with systemd"
                    .to_string(),
            },
            details,
        }
    }

    fn status_cron(&self) -> ScheduleStatus {
        match self.read_crontab() {
            Ok(text) => match cron_block_line(&text) {
                Ok(Some(line)) => ScheduleStatus {
                    backend: ScheduleBackend::LinuxCron,
                    registered: Some(true),
                    active: Some(true),
                    plain_summary: "Scheduled check is registered in your crontab".to_string(),
                    details: vec![line],
                },
                Ok(None) => ScheduleStatus {
                    backend: ScheduleBackend::LinuxCron,
                    registered: Some(false),
                    active: Some(false),
                    plain_summary: "No scheduled check is registered in your crontab".to_string(),
                    details: Vec::new(),
                },
                // M4: malformed markers = unknown, never a guess.
                Err(e) => ScheduleStatus {
                    backend: ScheduleBackend::LinuxCron,
                    registered: None,
                    active: None,
                    plain_summary: "Tidyard could not tell whether a scheduled check is in your \
                         crontab because its Tidyard markers are malformed"
                        .to_string(),
                    details: vec![e],
                },
            },
            Err(e) => ScheduleStatus {
                backend: ScheduleBackend::LinuxCron,
                registered: None,
                active: None,
                plain_summary: "Tidyard could not read your crontab".to_string(),
                details: vec![e],
            },
        }
    }
}

fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: getuid has no preconditions and cannot fail.
        Some(unsafe { libc::getuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Extract the human-relevant lines from `schtasks /Query /FO LIST /V`.
pub fn parse_schtasks_status(text: &str) -> Vec<String> {
    const KEYS: [&str; 6] = [
        "TaskName:",
        "Next Run Time:",
        "Status:",
        "Schedule Type:",
        "Start Time:",
        "Task To Run:",
    ];
    text.lines()
        .map(str::trim)
        .filter(|line| KEYS.iter().any(|key| line.starts_with(key)))
        .map(str::to_string)
        .collect()
}

/// Is a `schtasks /Query /FO LIST /V` task enabled? `Status:
/// Ready`/`Running` = active, `Disabled` = registered but will
/// not run, anything else/missing = unknown (L1).
pub fn parse_schtasks_active(text: &str) -> Option<bool> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(status) = line.strip_prefix("Status:") {
            return match status.trim().to_ascii_lowercase().as_str() {
                "ready" | "running" => Some(true),
                "disabled" => Some(false),
                _ => None,
            };
        }
    }
    None
}

/// Is a `launchctl print` job loaded? Only a reported `state =`
/// proves it; no state line = unknown (L1).
pub fn parse_launchctl_active(text: &str) -> Option<bool> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(state) = line.strip_prefix("state =") {
            return match state.trim() {
                "" => None,
                _ => Some(true),
            };
        }
    }
    None
}

/// Extract state/program lines from `launchctl print` output.
pub fn parse_launchctl_status(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("state =")
                || line.starts_with("program =")
                || line.starts_with("path =")
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::category::Category;
    use crate::item::Verdict;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    fn disk(total: u64, available: u64) -> DiskSpaceInfo {
        DiskSpaceInfo {
            path: "/home/dev".to_string(),
            total_bytes: total,
            free_bytes: available,
            available_bytes: available,
        }
    }

    #[test]
    fn budget_boundaries_are_strict_and_unknown_never_alerts() {
        let mut config = Config {
            reclaimable_budget_bytes: Some(1_000),
            free_space_floor_bytes: 500,
            free_space_floor_percent: 10,
            ..Config::default()
        };

        // Exactly at every limit: no alert.
        let eval = evaluate_budgets(&config, 1_000, Some(disk(5_000, 500)));
        assert!(!eval.alert, "{eval:?}");
        assert!(!eval.low_disk);

        // One byte over the reclaimable threshold.
        let eval = evaluate_budgets(&config, 1_001, Some(disk(5_000, 500)));
        assert!(eval.over_reclaimable_threshold && eval.alert && !eval.low_disk);

        // One byte below the byte floor (percent leg exactly at 10%
        // of 4990 is 499, so use a big disk to isolate the leg).
        let eval = evaluate_budgets(&config, 0, Some(disk(1_000_000, 499)));
        assert!(eval.below_free_space_floor_bytes);
        assert!(eval.below_free_space_floor_percent);
        assert!(eval.low_disk && eval.alert);

        // Percent leg alone: plenty of bytes, under 10%.
        config.free_space_floor_bytes = 0;
        let eval = evaluate_budgets(&config, 0, Some(disk(1_000_000, 99_999)));
        assert!(!eval.below_free_space_floor_bytes);
        assert!(eval.below_free_space_floor_percent && eval.low_disk);
        let eval = evaluate_budgets(&config, 0, Some(disk(1_000_000, 100_000)));
        assert!(!eval.low_disk && !eval.alert);

        // Both floor legs off + no threshold: never alerts.
        config.free_space_floor_percent = 0;
        config.reclaimable_budget_bytes = None;
        let eval = evaluate_budgets(&config, u64::MAX, Some(disk(100, 0)));
        assert!(!eval.alert);

        // Unknown disk: low-disk leg cannot alert, threshold can.
        config.free_space_floor_bytes = 500;
        config.free_space_floor_percent = 10;
        config.reclaimable_budget_bytes = Some(10);
        let eval = evaluate_budgets(&config, 0, None);
        assert!(eval.disk_unknown && !eval.low_disk && !eval.alert);
        let eval = evaluate_budgets(&config, 11, None);
        assert!(eval.alert && !eval.low_disk);
    }

    #[test]
    fn auto_clean_decision_defaults_off_and_manual_never_cleans() {
        let config = Config::default();
        assert!(!config.auto_clean_enabled, "D3 default must be off");
        assert!(!decide_auto_clean(&config, true).run);
        assert!(!decide_auto_clean(&config, false).run);

        let mut config = Config {
            auto_clean_enabled: true,
            ..Config::default()
        };
        assert!(decide_auto_clean(&config, true).run);
        assert!(
            !decide_auto_clean(&config, false).run,
            "manual check never auto-cleans even when policy is on"
        );

        config.reclaim_enabled = false;
        let decision = decide_auto_clean(&config, true);
        assert!(!decision.run);
        assert!(decision.plain_reason.contains("kill switch"));
    }

    fn action(kind: &str, category: Category, verdict: Verdict, path: &str) -> PlanAction {
        PlanAction {
            order: 1,
            item_id: format!("id:{path}"),
            category,
            category_label: category.label().to_string(),
            path_or_ref: path.to_string(),
            project: None,
            agent: None,
            verdict,
            reasons: Vec::new(),
            est_bytes: 100,
            est_is_estimate: true,
            action_kind: kind.to_string(),
            command: String::new(),
        }
    }

    #[test]
    fn auto_clean_candidates_are_safe_filesystem_only() {
        let actions = vec![
            action(
                "quarantine_move",
                Category::NodeModules,
                Verdict::Remove,
                "/y/proj/node_modules",
            ),
            action(
                "quarantine_move",
                Category::PackageCache,
                Verdict::Remove,
                "/home/dev/.cache/uv",
            ),
            // Docker / worktree actions: never, even when REMOVE.
            action(
                "docker_api",
                Category::DockerImage,
                Verdict::Remove,
                "docker:image:abc",
            ),
            action(
                "docker_api",
                Category::DockerVolume,
                Verdict::Remove,
                "docker:volume:abc",
            ),
            action(
                "git_worktree_remove",
                Category::Worktree,
                Verdict::Remove,
                "/y/proj-wt",
            ),
            // Check-first / keep: never.
            action(
                "quarantine_move",
                Category::NodeModules,
                Verdict::NeedsDecision,
                "/y/other/node_modules",
            ),
            action(
                "quarantine_move",
                Category::RustTarget,
                Verdict::KeepActive,
                "/y/other/target",
            ),
            // D6: agent history and shared pnpm store, any shape.
            action(
                "quarantine_move",
                Category::AgentState,
                Verdict::Remove,
                "/home/dev/.claude",
            ),
            action(
                "quarantine_move",
                Category::NodeModules,
                Verdict::Remove,
                "/home/dev/.claude/projects/node_modules",
            ),
            action(
                "quarantine_move",
                Category::PackageCache,
                Verdict::Remove,
                "/home/dev/.pnpm-store",
            ),
            action(
                "quarantine_move",
                Category::PackageCache,
                Verdict::Remove,
                "/home/dev/.local/share/pnpm/store",
            ),
            // Ineligible categories wearing a quarantine_move label.
            action(
                "quarantine_move",
                Category::Git,
                Verdict::Remove,
                "/y/proj/.git",
            ),
            action(
                "quarantine_move",
                Category::Other,
                Verdict::Remove,
                "/y/proj/src",
            ),
        ];
        let chosen = auto_clean_candidates(&actions);
        let paths: Vec<&str> = chosen.iter().map(|a| a.path_or_ref.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/y/proj/node_modules", "/home/dev/.cache/uv"],
            "only Safe filesystem items may be auto-clean candidates"
        );
    }

    #[test]
    fn notification_wording_opens_review_and_never_cleans() {
        let config = Config {
            free_space_floor_bytes: 20_000_000_000,
            free_space_floor_percent: 0,
            ..Config::default()
        };
        let eval = evaluate_budgets(&config, 5_000_000_000, Some(disk(100_000_000_000, 1_000)));
        let note = build_notification(&eval, 4_000_000_000, 3, None, None, &[]).unwrap();
        assert_eq!(note.title, "Your disk is almost full");
        assert!(note.body.contains("can be safely cleaned"), "{}", note.body);
        assert!(
            note.body.contains("Open Tidyard to review"),
            "{}",
            note.body
        );
        assert!(
            note.body
                .contains("Nothing is cleaned from this notification"),
            "{}",
            note.body
        );
        assert!(note.opens_review);
        assert!(!note.cleans_from_notification);

        // No alert + no auto-clean run: no notification.
        let calm = evaluate_budgets(&config, 0, Some(disk(100_000_000_000, 90_000_000_000)));
        assert!(build_notification(&calm, 0, 0, None, None, &[]).is_none());

        // Auto-clean run notifies even without an alert, honestly
        // about 0 bytes freed now.
        let summary = AutoCleanSummary {
            ran: true,
            considered: 2,
            quarantined: 2,
            skipped: 1,
            failed: 0,
            allocated_bytes: 2_000_000_000,
            retention_days: 14,
        };
        let note = build_notification(&calm, 0, 0, Some(&summary), Some((1, 500)), &[]).unwrap();
        assert!(
            note.body.contains("put them back for 14 days"),
            "{}",
            note.body
        );
        assert!(note.body.contains("skipped"), "{}", note.body);
        assert!(note.body.contains("deleted for good"), "{}", note.body);
        assert!(
            note.body
                .contains("Nothing else is cleaned from this notification"),
            "{}",
            note.body
        );
    }

    #[test]
    fn notification_commands_per_os_escape_text() {
        let note = Notification {
            title: "It's \"full\" \\ now".to_string(),
            body: "Body with 'quotes' and \"dquotes\"".to_string(),
            action_label: "Open Tidyard to review".to_string(),
            opens_review: true,
            cleans_from_notification: false,
        };
        let (program, args) = notification_command(OsKind::Linux, &note);
        assert_eq!(program, "notify-send");
        assert_eq!(args[1], note.title);
        assert_eq!(args[2], note.body);

        let (program, args) = notification_command(OsKind::MacOs, &note);
        assert_eq!(program, "osascript");
        assert!(args[1].contains("\\\"full\\\""), "{}", args[1]);
        assert!(args[1].contains("\\\\"), "{}", args[1]);

        let (program, args) = notification_command(OsKind::Windows, &note);
        assert!(program.ends_with("\\System32\\powershell.exe"), "{program}");
        let script = args.last().unwrap();
        assert!(script.contains("It''s"), "{script}");
        assert!(script.contains("ShowBalloonTip"), "{script}");
    }

    type RecordedCalls = Rc<RefCell<Vec<(String, Vec<String>, Option<String>)>>>;

    #[derive(Default)]
    struct FakeRunner {
        calls: RecordedCalls,
        responses: Rc<RefCell<VecDeque<Result<CommandOutput, String>>>>,
    }

    impl FakeRunner {
        fn ok() -> CommandOutput {
            CommandOutput {
                success: true,
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }
        }
        fn with_responses(
            responses: Vec<Result<CommandOutput, String>>,
        ) -> (FakeRunner, RecordedCalls) {
            let calls = Rc::new(RefCell::new(Vec::new()));
            (
                FakeRunner {
                    calls: Rc::clone(&calls),
                    responses: Rc::new(RefCell::new(responses.into())),
                },
                calls,
            )
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            stdin: Option<&str>,
        ) -> Result<CommandOutput, String> {
            self.calls.borrow_mut().push((
                program.to_string(),
                args.to_vec(),
                stdin.map(str::to_string),
            ));
            self.responses
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok(FakeRunner::ok()))
        }
    }

    #[test]
    fn os_notifier_falls_back_to_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("notifications.log");
        let note = Notification {
            title: "Your disk is almost full".to_string(),
            body: "Open Tidyard to review.".to_string(),
            action_label: "Open Tidyard to review".to_string(),
            opens_review: true,
            cleans_from_notification: false,
        };
        let (runner, _calls) =
            FakeRunner::with_responses(vec![Err("could not run notify-send".to_string())]);
        let notifier = OsNotifier {
            os: OsKind::Linux,
            runner: Box::new(runner),
            fallback_log: Some(log.clone()),
        };
        let outcome = notifier.notify(&note);
        assert!(outcome.delivered);
        assert_eq!(outcome.method, "log");
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("Your disk is almost full"), "{text}");
        assert!(text.contains("Open Tidyard to review"), "{text}");

        // Desktop success: no log written.
        let log2 = dir.path().join("other.log");
        let (runner, calls) = FakeRunner::with_responses(vec![Ok(FakeRunner::ok())]);
        let notifier = OsNotifier {
            os: OsKind::Linux,
            runner: Box::new(runner),
            fallback_log: Some(log2.clone()),
        };
        let outcome = notifier.notify(&note);
        assert!(outcome.delivered);
        assert_eq!(outcome.method, "desktop (notify-send)");
        assert!(!log2.exists());
        assert_eq!(calls.borrow().len(), 1);
    }

    fn spec() -> ScheduleSpec {
        ScheduleSpec::new(
            PathBuf::from("/opt/tidyard/tidyard"),
            Some(PathBuf::from("/home/dev/.config/tidyard/config.toml")),
            ScheduleCadence::Weekly,
            0,
            9,
            0,
        )
        .unwrap()
    }

    #[test]
    fn scheduler_plans_per_os() {
        let home = Path::new("/home/dev");
        let spec = spec();
        assert_eq!(spec.plain_summary(), "Tidyard checks every Monday at 09:00");

        // Windows schtasks.
        let plan = build_install_plan(&spec, ScheduleBackend::WindowsTaskScheduler, home, None);
        assert_eq!(plan.steps.len(), 1);
        match &plan.steps[0] {
            ScheduleStep::RunCommand { program, args, .. } => {
                assert!(program.ends_with("\\System32\\schtasks.exe"), "{program}");
                assert!(args.contains(&"/Create".to_string()));
                assert!(args.contains(&WINDOWS_TASK_NAME.to_string()));
                assert!(args.contains(&"WEEKLY".to_string()));
                assert!(args.contains(&"MON".to_string()));
                assert!(args.contains(&"09:00".to_string()));
                let tr = &args[args.iter().position(|a| a == "/TR").unwrap() + 1];
                assert!(
                    tr.contains("\"/opt/tidyard/tidyard\" check --scheduled --config"),
                    "{tr}"
                );
            }
            other => panic!("expected command step, got {other:?}"),
        }

        // macOS launchd plist + bootstrap; Monday is Weekday 1.
        let plan = build_install_plan(&spec, ScheduleBackend::MacOsLaunchd, home, Some(501));
        match &plan.steps[0] {
            ScheduleStep::WriteFile { path, contents, .. } => {
                assert!(path.ends_with("Library/LaunchAgents/tidyard.scheduled-check.plist"));
                assert!(contents.contains("<key>Weekday</key>"));
                assert!(contents.contains("<integer>1</integer>"));
                assert!(contents.contains("<string>check</string>"));
                assert!(contents.contains("<string>--scheduled</string>"));
            }
            other => panic!("expected file step, got {other:?}"),
        }
        assert!(plan.steps[2]
            .display()
            .contains("launchctl bootstrap gui/501"));

        // Linux systemd units; Monday OnCalendar.
        let plan = build_install_plan(&spec, ScheduleBackend::LinuxSystemd, home, None);
        match &plan.steps[1] {
            ScheduleStep::WriteFile { path, contents, .. } => {
                assert!(path.ends_with(".config/systemd/user/tidyard-check.timer"));
                assert!(
                    contents.contains("OnCalendar=Mon *-*-* 09:00:00"),
                    "{contents}"
                );
                assert!(contents.contains("Persistent=true"));
            }
            other => panic!("expected file step, got {other:?}"),
        }
        match &plan.steps[0] {
            ScheduleStep::WriteFile { contents, .. } => {
                assert!(
                    contents
                        .contains("ExecStart=\"/opt/tidyard/tidyard\" \"check\" \"--scheduled\""),
                    "{contents}"
                );
            }
            other => panic!("expected file step, got {other:?}"),
        }

        // Cron line: Monday is weekday 1.
        assert_eq!(
            cron_line(&spec),
            "0 9 * * 1 /opt/tidyard/tidyard check --scheduled --config \
             /home/dev/.config/tidyard/config.toml"
        );

        // Daily variants.
        let daily = ScheduleSpec::new(
            PathBuf::from("/opt/tidyard/tidyard"),
            None,
            ScheduleCadence::Daily,
            6,
            23,
            59,
        )
        .unwrap();
        assert_eq!(daily.plain_summary(), "Tidyard checks every day at 23:59");
        assert!(cron_line(&daily).starts_with("59 23 * * * "));
        let plan = build_install_plan(&daily, ScheduleBackend::LinuxSystemd, home, None);
        match &plan.steps[1] {
            ScheduleStep::WriteFile { contents, .. } => {
                assert!(contents.contains("OnCalendar=*-*-* 23:59:00"), "{contents}");
            }
            other => panic!("expected file step, got {other:?}"),
        }

        // Relative paths are refused: the scheduler must not
        // depend on a working directory.
        assert!(ScheduleSpec::new(
            PathBuf::from("tidyard"),
            None,
            ScheduleCadence::Weekly,
            0,
            9,
            0
        )
        .is_err());
    }

    #[test]
    fn cron_block_upsert_remove_is_idempotent_and_preserves_rest() {
        let existing = "# my jobs\n0 1 * * * backup\n";
        let once = upsert_cron_block(existing, "0 9 * * 1 tidyard check --scheduled").unwrap();
        assert!(once.starts_with(existing), "{once}");
        assert_eq!(
            cron_block_line(&once).unwrap().as_deref(),
            Some("0 9 * * 1 tidyard check --scheduled")
        );
        let twice = upsert_cron_block(&once, "30 8 * * 2 tidyard check --scheduled").unwrap();
        assert_eq!(
            cron_block_line(&twice).unwrap().as_deref(),
            Some("30 8 * * 2 tidyard check --scheduled")
        );
        assert_eq!(twice.matches(CRON_BEGIN).count(), 1);
        assert!(twice.contains("0 1 * * * backup"));
        let removed = remove_cron_block(&twice).unwrap();
        assert_eq!(removed, existing);
        assert!(cron_block_line(&removed).unwrap().is_none());
    }

    #[test]
    fn install_dry_run_changes_nothing_and_yes_executes_plan() {
        let home = tempfile::tempdir().unwrap();
        let (runner, calls) = FakeRunner::with_responses(vec![]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.install(&spec(), ScheduleBackend::LinuxSystemd, true);
        assert!(outcome.dry_run && outcome.error.is_none());
        assert!(calls.borrow().is_empty(), "dry-run must run no commands");
        assert!(
            !home.path().join(".config").exists(),
            "dry-run must write no files"
        );
        assert!(outcome.steps.iter().any(|s| s.contains("OnCalendar=Mon")));

        let outcome = manager.install(&spec(), ScheduleBackend::LinuxSystemd, false);
        assert!(!outcome.dry_run && outcome.error.is_none(), "{outcome:?}");
        let (service, timer) = systemd_unit_paths(home.path());
        assert!(service.exists() && timer.exists());
        let programs: Vec<String> = calls.borrow().iter().map(|(p, _, _)| p.clone()).collect();
        assert_eq!(programs, vec!["systemctl", "systemctl"]);

        // Uninstall removes the units again.
        let outcome = manager.uninstall(ScheduleBackend::LinuxSystemd, false);
        assert!(outcome.error.is_none(), "{outcome:?}");
        assert!(!service.exists() && !timer.exists());
    }

    #[test]
    fn cron_install_and_status_via_runner() {
        let home = tempfile::tempdir().unwrap();
        let existing = "0 1 * * * backup\n";
        let (runner, calls) = FakeRunner::with_responses(vec![
            // install: read, write
            Ok(CommandOutput {
                success: true,
                code: Some(0),
                stdout: existing.to_string(),
                stderr: String::new(),
            }),
            Ok(FakeRunner::ok()),
        ]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.install(&spec(), ScheduleBackend::LinuxCron, false);
        assert!(outcome.error.is_none(), "{outcome:?}");
        let written = calls.borrow()[1].2.clone().unwrap();
        assert!(written.contains("0 1 * * * backup"), "{written}");
        assert!(written.contains(CRON_BEGIN), "{written}");
        assert!(cron_block_line(&written).unwrap().is_some());

        // Status: no crontab at all reads as not registered.
        let (runner, _calls) = FakeRunner::with_responses(vec![Ok(CommandOutput {
            success: false,
            code: Some(1),
            stdout: String::new(),
            stderr: "no crontab for dev".to_string(),
        })]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let status = manager.status(ScheduleBackend::LinuxCron);
        assert_eq!(status.registered, Some(false));
    }

    #[test]
    fn status_parsers_extract_relevant_lines() {
        let details = parse_schtasks_status(
            "Folder: \\\nTaskName: \\Tidyard Scheduled Check\nNext Run Time: 05/01/2027 09:00:00\n\
             Status: Ready\nSchedule Type: Weekly\nStart Time: 09:00:00\n\
             Task To Run: \"C:\\tidyard.exe\" check --scheduled\nAuthor: dev\n",
        );
        assert_eq!(details.len(), 6, "{details:?}");
        assert!(details.iter().any(|d| d.contains("Next Run Time")));

        let details = parse_launchctl_status(
            "tidyard.scheduled-check = {\n\tstate = waiting\n\tprogram = /opt/tidyard\n}\n",
        );
        assert_eq!(details.len(), 2, "{details:?}");
    }

    #[test]
    fn adversarial_paths_are_rejected_or_escaped_per_backend() {
        // H1: control characters in exe/config are refused for
        // every backend — a newline would inject a second unit /
        // crontab / plist line into an unattended registration.
        for bad in [
            "/opt/tidyard\nExecStart=/bin/sh -c evil",
            "/opt/tidyard\rtidyard",
            "/opt/tidyard\ttidyard",
            "/opt/\u{7}tidyard",
            "/opt/\u{1b}[31mtidyard",
        ] {
            assert!(
                ScheduleSpec::new(PathBuf::from(bad), None, ScheduleCadence::Weekly, 0, 9, 0)
                    .is_err(),
                "control-char exe must be refused: {bad:?}"
            );
            assert!(
                ScheduleSpec::new(
                    PathBuf::from("/opt/tidyard"),
                    Some(PathBuf::from(bad)),
                    ScheduleCadence::Weekly,
                    0,
                    9,
                    0
                )
                .is_err(),
                "control-char config must be refused: {bad:?}"
            );
        }

        // H1: a double quote cannot be embedded in schtasks /TR —
        // refused for Windows, still registrable elsewhere.
        let quoted = ScheduleSpec::new(
            PathBuf::from("/opt/ti\"dyard/tidyard"),
            Some(PathBuf::from("/home/dev/\"config\".toml")),
            ScheduleCadence::Weekly,
            0,
            9,
            0,
        )
        .unwrap();
        assert!(quoted
            .validate_for_backend(ScheduleBackend::WindowsTaskScheduler)
            .is_err());
        assert!(quoted
            .validate_for_backend(ScheduleBackend::LinuxSystemd)
            .is_ok());
        // The manager refuses even a dry-run plan for Windows.
        let home = tempfile::tempdir().unwrap();
        let (runner, calls) = FakeRunner::with_responses(vec![]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.install(&quoted, ScheduleBackend::WindowsTaskScheduler, true);
        assert!(outcome.error.is_some(), "{outcome:?}");
        assert!(calls.borrow().is_empty());

        // H1: systemd $ and % double; quotes/backslashes escape.
        let tricky = ScheduleSpec::new(
            PathBuf::from("/opt/$HOME/${USER}/%n/ti\"dyard\\x"),
            Some(PathBuf::from("/home/dev/$cfg/%i.toml")),
            ScheduleCadence::Weekly,
            0,
            9,
            0,
        )
        .unwrap();
        let plan = build_install_plan(
            &tricky,
            ScheduleBackend::LinuxSystemd,
            Path::new("/home/dev"),
            None,
        );
        match &plan.steps[0] {
            ScheduleStep::WriteFile { contents, .. } => {
                assert!(contents.contains("$$HOME"), "{contents}");
                assert!(contents.contains("$${USER}"), "{contents}");
                assert!(contents.contains("%%n"), "{contents}");
                assert!(contents.contains("$$cfg"), "{contents}");
                assert!(contents.contains("%%i.toml"), "{contents}");
                assert!(contents.contains("\\\""), "{contents}");
                assert!(contents.contains("\\\\x"), "{contents}");
                // No un-doubled variable/specifier survives.
                assert!(!contents.contains("/$HOME"), "{contents}");
                assert!(!contents.contains("/%n"), "{contents}");
            }
            other => panic!("expected file step, got {other:?}"),
        }

        // Cron: single-quote shell escaping + % escaped for cron.
        let cron_spec = ScheduleSpec::new(
            PathBuf::from("/opt/it's 100%/tidyard"),
            None,
            ScheduleCadence::Daily,
            0,
            9,
            0,
        )
        .unwrap();
        let line = cron_line(&cron_spec);
        assert!(line.contains("'\\''"), "{line}");
        assert!(line.contains("\\%"), "{line}");

        // launchd plist: XML metacharacters escape.
        let xml_spec = ScheduleSpec::new(
            PathBuf::from("/opt/a&b<c>d\"e/tidyard"),
            None,
            ScheduleCadence::Daily,
            0,
            9,
            0,
        )
        .unwrap();
        let plan = build_install_plan(
            &xml_spec,
            ScheduleBackend::MacOsLaunchd,
            Path::new("/home/dev"),
            Some(501),
        );
        match &plan.steps[0] {
            ScheduleStep::WriteFile { contents, .. } => {
                assert!(contents.contains("a&amp;b&lt;c&gt;d&quot;e"), "{contents}");
            }
            other => panic!("expected file step, got {other:?}"),
        }

        // L2: Windows system programs are absolute System32 paths.
        assert_eq!(
            windows_system_program_in("C:\\Windows", "schtasks.exe"),
            "C:\\Windows\\System32\\schtasks.exe"
        );
        assert!(valid_windows_root("D:\\WinNT"));
        assert!(!valid_windows_root("Windows"));
        assert!(!valid_windows_root("C:\\Win\"dows"));
    }

    #[test]
    fn cron_malformed_markers_refuse_with_no_write() {
        let malformed = [
            // Unterminated.
            format!("0 1 * * * backup\n{CRON_BEGIN}\n0 9 * * 1 tidyard check\n"),
            // Stray END.
            format!("0 1 * * * backup\n{CRON_END}\n"),
            // Duplicate blocks.
            format!(
                "{CRON_BEGIN}\n0 9 * * 1 a\n{CRON_END}\n{CRON_BEGIN}\n0 9 * * 1 b\n{CRON_END}\n"
            ),
            // Nested BEGIN.
            format!("{CRON_BEGIN}\n{CRON_BEGIN}\n0 9 * * 1 a\n{CRON_END}\n"),
            // Empty block.
            format!("{CRON_BEGIN}\n{CRON_END}\n"),
            // Extra lines inside.
            format!("{CRON_BEGIN}\n0 9 * * 1 a\n0 10 * * 1 evil\n{CRON_END}\n"),
        ];
        for text in &malformed {
            assert!(parse_cron_block(text).is_err(), "{text}");
            assert!(
                upsert_cron_block(text, "0 9 * * 1 tidyard").is_err(),
                "{text}"
            );
            assert!(remove_cron_block(text).is_err(), "{text}");
            assert!(cron_block_line(text).is_err(), "{text}");
        }

        // Through the manager: install and uninstall both refuse
        // and never issue the crontab write; status is unknown.
        for install in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let (runner, calls) = FakeRunner::with_responses(vec![Ok(CommandOutput {
                success: true,
                code: Some(0),
                stdout: malformed[0].clone(),
                stderr: String::new(),
            })]);
            let manager = ScheduleManager {
                home: home.path().to_path_buf(),
                uid: Some(1000),
                runner: Box::new(runner),
            };
            let outcome = if install {
                manager.install(&spec(), ScheduleBackend::LinuxCron, false)
            } else {
                manager.uninstall(ScheduleBackend::LinuxCron, false)
            };
            assert!(outcome.error.is_some(), "{outcome:?}");
            assert!(
                outcome
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("changed nothing"),
                "{outcome:?}"
            );
            let calls = calls.borrow();
            assert_eq!(calls.len(), 1, "only the read may happen: {calls:?}");
            assert_eq!(calls[0].1, vec!["-l".to_string()]);
        }
        let home = tempfile::tempdir().unwrap();
        let (runner, _calls) = FakeRunner::with_responses(vec![Ok(CommandOutput {
            success: true,
            code: Some(0),
            stdout: malformed[2].clone(),
            stderr: String::new(),
        })]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let status = manager.status(ScheduleBackend::LinuxCron);
        assert_eq!(status.registered, None);
        assert_eq!(status.active, None);
    }

    #[test]
    fn install_failure_rolls_back_and_uninstall_failure_surfaces() {
        // systemd install: enable fails after units written and
        // daemon-reload ran — units must be removed again.
        let home = tempfile::tempdir().unwrap();
        let (runner, _calls) = FakeRunner::with_responses(vec![
            Ok(FakeRunner::ok()), // daemon-reload
            Ok(CommandOutput {
                success: false,
                code: Some(1),
                stdout: String::new(),
                stderr: "Failed to enable unit: permission denied".to_string(),
            }),
            Ok(FakeRunner::ok()), // rollback daemon-reload
        ]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.install(&spec(), ScheduleBackend::LinuxSystemd, false);
        assert!(outcome.error.is_some(), "{outcome:?}");
        let (service, timer) = systemd_unit_paths(home.path());
        assert!(!service.exists() && !timer.exists(), "rolled back");
        assert!(
            outcome.steps.iter().any(|s| s.starts_with("rolled back:")),
            "{outcome:?}"
        );

        // Prior unit contents are restored, not just deleted.
        let home = tempfile::tempdir().unwrap();
        let (service, timer) = systemd_unit_paths(home.path());
        std::fs::create_dir_all(service.parent().unwrap()).unwrap();
        std::fs::write(&service, "old service\n").unwrap();
        std::fs::write(&timer, "old timer\n").unwrap();
        let (runner, _calls) = FakeRunner::with_responses(vec![
            Ok(FakeRunner::ok()),
            Ok(CommandOutput {
                success: false,
                code: Some(1),
                stdout: String::new(),
                stderr: "boom".to_string(),
            }),
            Ok(FakeRunner::ok()),
        ]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.install(&spec(), ScheduleBackend::LinuxSystemd, false);
        assert!(outcome.error.is_some());
        assert_eq!(std::fs::read_to_string(&service).unwrap(), "old service\n");
        assert_eq!(std::fs::read_to_string(&timer).unwrap(), "old timer\n");

        // Uninstall: a real systemctl failure surfaces (not
        // swallowed by ignore_failure) and units stay put.
        let (runner, _calls) = FakeRunner::with_responses(vec![Ok(CommandOutput {
            success: false,
            code: Some(1),
            stdout: String::new(),
            stderr: "Failed to connect to bus: permission denied".to_string(),
        })]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.uninstall(ScheduleBackend::LinuxSystemd, false);
        assert!(outcome.error.is_some(), "{outcome:?}");
        assert!(
            service.exists() && timer.exists(),
            "nothing removed on failure"
        );

        // But "unit does not exist" on uninstall is the desired
        // end state: forgiven, removal proceeds.
        let (runner, _calls) = FakeRunner::with_responses(vec![
            Ok(CommandOutput {
                success: false,
                code: Some(1),
                stdout: String::new(),
                stderr: "Failed to disable unit: Unit tidyard-check.timer does not exist"
                    .to_string(),
            }),
            Ok(FakeRunner::ok()), // daemon-reload
        ]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let outcome = manager.uninstall(ScheduleBackend::LinuxSystemd, false);
        assert!(outcome.error.is_none(), "{outcome:?}");
        assert!(!service.exists() && !timer.exists());
    }

    #[test]
    fn status_active_parsing_never_assumes() {
        assert_eq!(parse_schtasks_active("Status: Ready\n"), Some(true));
        assert_eq!(parse_schtasks_active("Status: Running\n"), Some(true));
        assert_eq!(parse_schtasks_active("Status: Disabled\n"), Some(false));
        assert_eq!(parse_schtasks_active("Status: Queued\n"), None);
        assert_eq!(parse_schtasks_active("TaskName: x\n"), None);
        assert_eq!(parse_launchctl_active("\tstate = waiting\n"), Some(true));
        assert_eq!(parse_launchctl_active("program = /opt/tidyard\n"), None);

        // Registered-but-disabled Windows task through status().
        let home = tempfile::tempdir().unwrap();
        let (runner, calls) = FakeRunner::with_responses(vec![Ok(CommandOutput {
            success: true,
            code: Some(0),
            stdout: "TaskName: \\Tidyard Scheduled Check\nStatus: Disabled\n".to_string(),
            stderr: String::new(),
        })]);
        let manager = ScheduleManager {
            home: home.path().to_path_buf(),
            uid: Some(1000),
            runner: Box::new(runner),
        };
        let status = manager.status(ScheduleBackend::WindowsTaskScheduler);
        assert_eq!(status.registered, Some(true));
        assert_eq!(status.active, Some(false));
        assert!(
            status.plain_summary.contains("disabled"),
            "{}",
            status.plain_summary
        );
        assert!(
            calls.borrow()[0].0.ends_with("\\System32\\schtasks.exe"),
            "{:?}",
            calls.borrow()
        );
    }

    #[test]
    fn notification_fires_for_purge_and_failures_without_alert() {
        let config = Config {
            free_space_floor_bytes: 0,
            free_space_floor_percent: 0,
            ..Config::default()
        };
        let calm = evaluate_budgets(&config, 0, Some(disk(100_000, 90_000)));
        assert!(!calm.alert);

        // M1: purge alone notifies (permanent deletion, auto-clean
        // off or not).
        let note = build_notification(&calm, 0, 0, None, Some((2, 500)), &[]).unwrap();
        assert_eq!(note.title, "Tidyard deleted expired cleaned items");
        assert!(note.body.contains("deleted for good"), "{}", note.body);
        assert!(note.body.contains("cannot be put back"), "{}", note.body);

        // M3: purge/auto-clean problems notify.
        let problems = vec!["Expired cleaned items could not all be deleted for good.".to_string()];
        let note = build_notification(&calm, 0, 0, None, None, &problems).unwrap();
        assert_eq!(note.title, "Tidyard scheduled check needs attention");
        assert!(
            note.body.contains("could not all be deleted"),
            "{}",
            note.body
        );

        // M3: auto-clean failures are in the body.
        let summary = AutoCleanSummary {
            ran: true,
            considered: 3,
            quarantined: 1,
            skipped: 1,
            failed: 1,
            allocated_bytes: 100,
            retention_days: 14,
        };
        let note = build_notification(&calm, 0, 0, Some(&summary), None, &[]).unwrap();
        assert!(
            note.body.contains("could not be cleaned automatically"),
            "{}",
            note.body
        );
    }

    #[cfg(unix)]
    #[test]
    fn real_runner_times_out_and_captures_output() {
        let runner = RealCommandRunner::with_timeout(std::time::Duration::from_millis(100));
        let started = std::time::Instant::now();
        let err = runner
            .run("/bin/sh", &["-c".to_string(), "sleep 5".to_string()], None)
            .unwrap_err();
        assert!(err.contains("did not finish"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));

        let runner = RealCommandRunner::with_timeout(std::time::Duration::from_secs(5));
        let output = runner
            .run(
                "/bin/sh",
                &["-c".to_string(), "cat; echo out; echo err >&2".to_string()],
                Some("stdin-data"),
            )
            .unwrap();
        assert!(output.success);
        assert!(output.stdout.contains("stdin-data"), "{}", output.stdout);
        assert!(output.stdout.contains("out"), "{}", output.stdout);
        assert!(output.stderr.contains("err"), "{}", output.stderr);
    }

    #[test]
    fn disk_space_for_tempdir_is_sane() {
        let dir = tempfile::tempdir().unwrap();
        if let Some(disk) = disk_space(dir.path()) {
            assert!(disk.total_bytes > 0);
            assert!(disk.available_bytes <= disk.total_bytes);
        }
    }
}
