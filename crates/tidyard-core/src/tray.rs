//! Tray state logic (v0.2 Phase 9, decision D8).
//!
//! The tray is a window onto Tidyard, not a daemon: it shows the
//! last check's summary and the scheduled-check status, and offers
//! Open / Check my disk / Cleaned items / Quit. It never scans,
//! never cleans, and does no periodic work — the Phase 6 scheduler
//! owns periodic work. Every decision lives here so it is
//! unit-tested headlessly; the Tauri shell only renders the menu
//! this module describes and forwards clicks.
//!
//! Status is composed from facts the caller gathered read-only
//! (latest history scan, current free space, cleaned-items count,
//! schedule registration). Unknown stays unknown: no recorded
//! check is "not checked yet", an unanswerable schedule query is
//! "could not tell", never "off".

use crate::config::{Config, ScheduleCadence};
use crate::scheduled::ScheduleStatus;
use serde::Serialize;

/// Facts for one tray-status composition. All optional: the tray
/// renders honestly with whatever is known.
#[derive(Debug, Clone, Default)]
pub struct TrayFacts {
    /// When the last recorded check finished (unix seconds).
    pub last_check_finished_unix: Option<i64>,
    /// Safe-to-clean estimate from that check (bytes, estimate).
    pub last_reclaimable_bytes: Option<u64>,
    /// Free space available to the user right now (bytes).
    pub free_bytes: Option<u64>,
    /// Cleaned items waiting to be put back, when known.
    pub cleaned_items: Option<u64>,
    /// Scheduled-check registration, when it could be asked.
    pub schedule: Option<ScheduleStatus>,
    /// Configured cadence/weekday/time, for the schedule line.
    pub cadence: ScheduleCadence,
    pub weekday: String,
    pub time: String,
    /// "Now" for relative wording ("checked 2 hours ago").
    pub now_unix: i64,
}

/// Everything the shell needs to render the tray.
#[derive(Debug, Clone, Serialize)]
pub struct TrayStatus {
    /// Disabled status line: last check + free space, plain words.
    pub summary_line: String,
    /// Disabled status line: scheduled-check state, plain words.
    pub schedule_line: String,
    /// Hover tooltip (summary, one line).
    pub tooltip: String,
    pub cleaned_items: Option<u64>,
    pub last_check_finished_unix: Option<i64>,
    pub last_reclaimable_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

/// One tray menu entry. `id` is the stable action id the shell
/// forwards; `separator` entries carry no action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrayMenuItem {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
}

/// What closing the main window should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Quit Tidyard (the default, and whenever the tray icon is
    /// hidden — see `Config::effective_close_to_tray`).
    Quit,
    /// Hide to the tray; Quit stays in the tray menu.
    HideToTray,
}

/// Decide what closing the window does. `tray_available` is the
/// shell's ground truth — the tray icon actually built and is
/// currently visible — not just the config wish: if tray creation
/// failed (or showing it failed), hiding would strand Tidyard
/// with no icon to reopen it from, so close quits instead.
pub fn close_action(config: &Config, tray_available: bool) -> CloseAction {
    if tray_available && config.effective_close_to_tray() {
        CloseAction::HideToTray
    } else {
        CloseAction::Quit
    }
}

/// "just now" / "5 minutes ago" / "2 hours ago" / "3 days ago".
/// Clock skew (a check timestamped in the future) reads as
/// "just now", never a negative age.
pub fn checked_ago(finished_unix: i64, now_unix: i64) -> String {
    let age = now_unix.saturating_sub(finished_unix);
    if age < 90 {
        "just now".to_string()
    } else if age < 3_600 {
        // Clamp so 59m59s never rounds up to "60 minutes ago".
        let minutes = ((age + 30) / 60).min(59);
        format!(
            "{minutes} minute{} ago",
            if minutes == 1 { "" } else { "s" }
        )
    } else if age < 86_400 {
        let hours = ((age + 1_800) / 3_600).min(23);
        format!("{hours} hour{} ago", if hours == 1 { "" } else { "s" })
    } else {
        let days = (age + 43_200) / 86_400;
        format!("{days} day{} ago", if days == 1 { "" } else { "s" })
    }
}

fn schedule_line(facts: &TrayFacts) -> String {
    let when = match facts.cadence {
        ScheduleCadence::Daily => format!("every day at {}", facts.time),
        ScheduleCadence::Weekly => {
            let day = {
                let mut chars = facts.weekday.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => facts.weekday.clone(),
                }
            };
            format!("every {day} at {}", facts.time)
        }
    };
    match &facts.schedule {
        // Registered is not enough: a disabled task / inactive
        // timer will not run, so it is never plain "on", and an
        // unknown active state is said out loud.
        Some(status) => match (status.registered, status.active) {
            (Some(true), Some(true)) => format!("Scheduled check: on ({when})"),
            (Some(true), Some(false)) => {
                "Scheduled check: registered but turned off — it will not run".to_string()
            }
            (Some(true), None) => "Scheduled check: registered, but Tidyard could not tell \
                 whether it is turned on"
                .to_string(),
            (Some(false), _) => "Scheduled check: off".to_string(),
            (None, _) => "Scheduled check: could not tell".to_string(),
        },
        None => "Scheduled check: could not tell".to_string(),
    }
}

/// Compose the tray status from gathered facts. Pure.
pub fn build_tray_status(facts: &TrayFacts) -> TrayStatus {
    let summary_line = match (facts.last_check_finished_unix, facts.last_reclaimable_bytes) {
        (Some(finished), Some(bytes)) => {
            let ago = checked_ago(finished, facts.now_unix);
            if bytes == 0 {
                format!("Last check {ago}: nothing safe to clean found")
            } else {
                format!("Last check {ago}: {} safe to clean", crate::humanize(bytes))
            }
        }
        _ => "Not checked yet — open Tidyard to check your disk".to_string(),
    };
    let summary_line = match facts.free_bytes {
        Some(free) => format!("{summary_line} · {} free", crate::humanize(free)),
        None => summary_line,
    };
    let tooltip = format!("Tidyard — {summary_line}");
    TrayStatus {
        summary_line,
        schedule_line: schedule_line(facts),
        tooltip,
        cleaned_items: facts.cleaned_items,
        last_check_finished_unix: facts.last_check_finished_unix,
        last_reclaimable_bytes: facts.last_reclaimable_bytes,
        free_bytes: facts.free_bytes,
    }
}

/// The exact tray menu, in order. Status lines are disabled;
/// action ids are stable (`open`, `check`, `cleaned`, `quit`).
pub fn tray_menu_items(status: &TrayStatus) -> Vec<TrayMenuItem> {
    let item = |id: &str, label: String, enabled: bool| TrayMenuItem {
        id: id.to_string(),
        label,
        enabled,
        separator: false,
    };
    let separator = TrayMenuItem {
        id: String::new(),
        label: String::new(),
        enabled: false,
        separator: true,
    };
    let cleaned_label = match status.cleaned_items {
        Some(0) | None => "Cleaned items".to_string(),
        Some(n) => format!("Cleaned items ({n})"),
    };
    vec![
        item("status", status.summary_line.clone(), false),
        item("schedule", status.schedule_line.clone(), false),
        separator.clone(),
        item("open", "Open Tidyard".to_string(), true),
        item("check", "Check my disk".to_string(), true),
        item("cleaned", cleaned_label, true),
        separator,
        item("quit", "Quit Tidyard".to_string(), true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduled::ScheduleBackend;

    fn schedule(registered: Option<bool>) -> ScheduleStatus {
        ScheduleStatus {
            backend: ScheduleBackend::WindowsTaskScheduler,
            registered,
            active: registered,
            plain_summary: String::new(),
            details: Vec::new(),
        }
    }

    fn facts() -> TrayFacts {
        TrayFacts {
            last_check_finished_unix: Some(1_000_000),
            last_reclaimable_bytes: Some(12 * 1024 * 1024 * 1024),
            free_bytes: Some(45 * 1024 * 1024 * 1024),
            cleaned_items: Some(3),
            schedule: Some(schedule(Some(true))),
            cadence: ScheduleCadence::Weekly,
            weekday: "monday".to_string(),
            time: "09:00".to_string(),
            now_unix: 1_000_000 + 7_200,
        }
    }

    #[test]
    fn summary_and_schedule_lines_are_plain() {
        let status = build_tray_status(&facts());
        assert_eq!(
            status.summary_line,
            "Last check 2 hours ago: 12.0 GiB safe to clean · 45.0 GiB free"
        );
        assert_eq!(
            status.schedule_line,
            "Scheduled check: on (every Monday at 09:00)"
        );
        assert!(status.tooltip.starts_with("Tidyard — Last check"));
    }

    #[test]
    fn unknown_stays_unknown() {
        let mut f = facts();
        f.last_check_finished_unix = None;
        f.last_reclaimable_bytes = None;
        f.free_bytes = None;
        f.schedule = Some(schedule(None));
        let status = build_tray_status(&f);
        assert!(status.summary_line.starts_with("Not checked yet"));
        assert_eq!(status.schedule_line, "Scheduled check: could not tell");
        f.schedule = None;
        assert_eq!(
            build_tray_status(&f).schedule_line,
            "Scheduled check: could not tell"
        );
        f.schedule = Some(schedule(Some(false)));
        assert_eq!(build_tray_status(&f).schedule_line, "Scheduled check: off");
        // Registered but disabled/inactive is never plain "on".
        let mut disabled = schedule(Some(true));
        disabled.active = Some(false);
        f.schedule = Some(disabled);
        assert_eq!(
            build_tray_status(&f).schedule_line,
            "Scheduled check: registered but turned off — it will not run"
        );
        let mut unknown_active = schedule(Some(true));
        unknown_active.active = None;
        f.schedule = Some(unknown_active);
        assert!(
            build_tray_status(&f)
                .schedule_line
                .contains("could not tell whether it is turned on"),
            "{}",
            build_tray_status(&f).schedule_line
        );
        // Daily cadence wording.
        f.schedule = Some(schedule(Some(true)));
        f.cadence = ScheduleCadence::Daily;
        assert_eq!(
            build_tray_status(&f).schedule_line,
            "Scheduled check: on (every day at 09:00)"
        );
    }

    #[test]
    fn nothing_to_clean_and_checked_ago_edges() {
        let mut f = facts();
        f.last_reclaimable_bytes = Some(0);
        f.free_bytes = None;
        assert_eq!(
            build_tray_status(&f).summary_line,
            "Last check 2 hours ago: nothing safe to clean found"
        );
        assert_eq!(checked_ago(100, 100), "just now");
        assert_eq!(checked_ago(200, 100), "just now", "clock skew");
        assert_eq!(checked_ago(0, 300), "5 minutes ago");
        assert_eq!(checked_ago(0, 3_600), "1 hour ago");
        assert_eq!(checked_ago(0, 86_400 * 3), "3 days ago");
        assert_eq!(checked_ago(0, 3_599), "59 minutes ago");
        assert_eq!(checked_ago(0, 86_399), "23 hours ago");
    }

    #[test]
    fn menu_shape_and_cleaned_count() {
        let status = build_tray_status(&facts());
        let menu = tray_menu_items(&status);
        let ids: Vec<&str> = menu.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            ["status", "schedule", "", "open", "check", "cleaned", "", "quit"]
        );
        assert!(
            !menu[0].enabled && !menu[1].enabled,
            "status lines disabled"
        );
        assert!(menu[2].separator && menu[6].separator);
        assert_eq!(menu[5].label, "Cleaned items (3)");
        for action in ["open", "check", "cleaned", "quit"] {
            let entry = menu.iter().find(|i| i.id == action).unwrap();
            assert!(entry.enabled, "{action} enabled");
        }
        let mut f = facts();
        f.cleaned_items = Some(0);
        assert_eq!(
            tray_menu_items(&build_tray_status(&f))[5].label,
            "Cleaned items"
        );
        f.cleaned_items = None;
        assert_eq!(
            tray_menu_items(&build_tray_status(&f))[5].label,
            "Cleaned items",
            "unknown count is not shown as zero"
        );
    }

    #[test]
    fn close_action_defaults_to_quit_and_never_strands() {
        assert_eq!(close_action(&Config::default(), true), CloseAction::Quit);
        let mut cfg = Config {
            close_to_tray: true,
            ..Config::default()
        };
        assert_eq!(close_action(&cfg, true), CloseAction::HideToTray);
        assert_eq!(
            close_action(&cfg, false),
            CloseAction::Quit,
            "tray failed to build/show => close quits, never strands"
        );
        cfg.show_tray_icon = false;
        assert_eq!(
            close_action(&cfg, true),
            CloseAction::Quit,
            "hidden icon => close always quits"
        );
    }
}
