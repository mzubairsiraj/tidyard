//! User config (Phase 2): TOML, versioned schema, zero-config defaults.
//!
//! Location: `$TIDYARD_CONFIG` if set, else the OS config dir —
//! Windows `%APPDATA%\tidyard\config.toml`, macOS
//! `~/Library/Application Support/tidyard/config.toml`, Linux
//! `$XDG_CONFIG_HOME/tidyard/config.toml` or `~/.config/tidyard/config.toml`.
//! Path resolution is hand-rolled (no `dirs` dependency); Windows/macOS
//! paths are documented best-effort until Phase 7 validation.
//!
//! A missing default config file means defaults. A present-but-invalid
//! config is a hard, clear error — never silently ignored, never a panic.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Schema version; must equal [`SCHEMA_VERSION`] for this build.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Project roots to discover (folders containing projects, or projects).
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    /// Minimum age (days) before an item is even a reclaim candidate.
    /// Consumed by the Phase 3 classifier; recorded as evidence in Phase 2.
    #[serde(default = "default_min_age_days")]
    pub min_age_days: u64,
    /// Do not cross filesystem boundaries while scanning.
    #[serde(default)]
    pub stay_on_device: bool,
    #[serde(default)]
    pub categories: CategoryToggles,
    /// Persist scan/plan snapshots to the local history DB (Phase 4).
    /// `--no-history` on the CLI overrides this per run.
    #[serde(default = "yes")]
    pub history_enabled: bool,
    /// Optional reclaimable-bytes budget. When set and a report/plan's
    /// reclaimable estimate exceeds it, the CLI exits 2 (CI/agent use).
    /// Unset = never exit 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reclaimable_budget_bytes: Option<u64>,
    /// Keep at most this many history scans (Phase 5 retention).
    /// Older scans (with their items/plans) are pruned after insert.
    #[serde(default = "default_history_retention")]
    pub history_retention: usize,
    /// v0.2 kill switch (plan §3): when false, every mutating reclaim
    /// entry point (quarantine/restore/purge) refuses. Default on.
    /// Env `TIDYARD_NO_CLEAN` also disables, and wins over this.
    #[serde(default = "yes")]
    pub reclaim_enabled: bool,
    /// v0.2 quarantine retention / undo window in days (decision D1).
    /// Validated 1..=90; baked into each manifest at quarantine time.
    #[serde(default = "default_quarantine_retention_days")]
    pub quarantine_retention_days: u64,
    /// v0.2 quarantine root override (decision D2). Unset = OS data
    /// dir + `quarantine`. Env `TIDYARD_QUARANTINE_DIR` is the
    /// fallback when this is unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_dir: Option<PathBuf>,
    /// v0.2 decision D5: allow individually-approved "Check first"
    /// filesystem items to be quarantined when the only blocker is
    /// the unknown process check (Windows). Default OFF: Check-first
    /// items are never cleaned by default, and never by the CLI batch
    /// (`tidyard clean --yes` is Safe items only) even when this is on.
    #[serde(default)]
    pub allow_check_first_quarantine: bool,
    /// v0.2 Phase 6 low-disk floor, bytes leg: alert when available
    /// free space on the checked volume drops below this. Default
    /// 20 GB (plan Phase 6); `0` turns this leg off.
    #[serde(default = "default_free_space_floor_bytes")]
    pub free_space_floor_bytes: u64,
    /// v0.2 Phase 6 low-disk floor, percent leg: alert when
    /// available free space drops below this percent of the volume.
    /// Default 10; `0` turns this leg off. Whichever leg trips
    /// first alerts.
    #[serde(default = "default_free_space_floor_percent")]
    pub free_space_floor_percent: u32,
    /// v0.2 Phase 6: deliver a desktop notification (or fallback
    /// log entry) when a scheduled check alerts or auto-cleans.
    /// Default on; off suppresses delivery, never the decision
    /// being reported.
    #[serde(default = "yes")]
    pub notifications_enabled: bool,
    /// v0.2 decision D3 auto-clean policy. Default OFF: a scheduled
    /// check then moves nothing new into quarantine. (Expiry
    /// housekeeping is separate: already-expired cleaned items are
    /// still deleted for good, with a notification, unless the
    /// kill switch is on.) When explicitly on, a
    /// scheduled check moves only Safe-to-clean filesystem items
    /// into quarantine (never Docker, never worktrees, never
    /// Check-first) and notifies after every run. A manual
    /// `tidyard check` never auto-cleans, whatever this says.
    #[serde(default)]
    pub auto_clean_enabled: bool,
    /// v0.2 Phase 6 scheduled-check cadence used by
    /// `tidyard schedule install` when no flag overrides it.
    #[serde(default)]
    pub scheduled_check_cadence: ScheduleCadence,
    /// Weekday for a weekly scheduled check (`monday`..`sunday`).
    #[serde(default = "default_scheduled_check_weekday")]
    pub scheduled_check_weekday: String,
    /// Local time of day for the scheduled check, `HH:MM` 24-hour.
    #[serde(default = "default_scheduled_check_time")]
    pub scheduled_check_time: String,
    /// v0.2 decision D7 recent-activity rule. Default OFF:
    /// recent activity (newest file inside the item, or a matched
    /// agent session for its project, changed < 60 minutes ago)
    /// is evidence only and never changes a verdict. When
    /// explicitly on, recent activity downgrades Safe to clean
    /// (REMOVE) to Check first (NEEDS-DECISION) in the classifier
    /// and at executor re-proof; it never upgrades anything and
    /// never proves an item is inactive. Turning this on is the
    /// D7 safety-rule approval; see
    /// `docs/v0.2/phase-7-design.md`.
    #[serde(default)]
    pub recent_activity_blocks_remove: bool,
    /// v0.2 Phase 9 (decision D8): show the tray icon while
    /// Tidyard runs. Default ON — the tray is a status window
    /// (last check, scheduled-check state) with Open / Check my
    /// disk / Cleaned items / Quit; it never scans or cleans on
    /// its own. Turning it off also disables close-to-tray (see
    /// `effective_close_to_tray`), so Tidyard can never be hidden
    /// with no way back.
    #[serde(default = "yes")]
    pub show_tray_icon: bool,
    /// v0.2 Phase 9 (decision D8): closing the window hides
    /// Tidyard to the tray instead of quitting. Default OFF:
    /// close quits, exactly as before Phase 9. Only takes effect
    /// while `show_tray_icon` is on.
    #[serde(default)]
    pub close_to_tray: bool,
    /// v0.2 Phase 9 (decision D8): start Tidyard when the user
    /// signs in (per-user autostart registration, never
    /// administrator). Default OFF; turning it on in Settings (or
    /// `tidyard autostart on --yes`) registers it, turning it off
    /// removes the registration. Autostart only opens the window;
    /// scheduled checks stay with the Phase 6 scheduler.
    #[serde(default)]
    pub start_at_login: bool,
}

/// Scheduled-check cadence (Phase 6). Weekly is the plan default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleCadence {
    Daily,
    #[default]
    Weekly,
}

impl ScheduleCadence {
    pub fn label(self) -> &'static str {
        match self {
            ScheduleCadence::Daily => "daily",
            ScheduleCadence::Weekly => "weekly",
        }
    }
    pub fn parse(text: &str) -> Option<ScheduleCadence> {
        match text.trim().to_ascii_lowercase().as_str() {
            "daily" => Some(ScheduleCadence::Daily),
            "weekly" => Some(ScheduleCadence::Weekly),
            _ => None,
        }
    }
}

/// Weekday names accepted in config / CLI, Monday first.
pub const WEEKDAY_NAMES: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// Parse a weekday name (full or 3-letter, any case) to 0=Monday..6=Sunday.
pub fn parse_weekday(text: &str) -> Option<u8> {
    let text = text.trim().to_ascii_lowercase();
    WEEKDAY_NAMES
        .iter()
        .position(|name| *name == text || name[..3] == text)
        .map(|idx| idx as u8)
}

/// Parse `HH:MM` (24-hour) to (hour, minute).
pub fn parse_time_of_day(text: &str) -> Option<(u8, u8)> {
    let (hour, minute) = text.trim().split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 {
        return None;
    }
    let hour: u8 = hour.parse().ok()?;
    let minute: u8 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}
fn default_min_age_days() -> u64 {
    30
}
fn default_history_retention() -> usize {
    100
}
fn default_quarantine_retention_days() -> u64 {
    14
}
fn default_free_space_floor_bytes() -> u64 {
    20_000_000_000 // 20 GB, plan Phase 6 proposed default
}
fn default_free_space_floor_percent() -> u32 {
    10
}
fn default_scheduled_check_weekday() -> String {
    "monday".to_string()
}
fn default_scheduled_check_time() -> String {
    "09:00".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            schema_version: SCHEMA_VERSION,
            roots: Vec::new(),
            min_age_days: default_min_age_days(),
            stay_on_device: false,
            categories: CategoryToggles::default(),
            history_enabled: true,
            reclaimable_budget_bytes: None,
            history_retention: default_history_retention(),
            reclaim_enabled: true,
            quarantine_retention_days: default_quarantine_retention_days(),
            quarantine_dir: None,
            allow_check_first_quarantine: false,
            free_space_floor_bytes: default_free_space_floor_bytes(),
            free_space_floor_percent: default_free_space_floor_percent(),
            notifications_enabled: true,
            auto_clean_enabled: false,
            scheduled_check_cadence: ScheduleCadence::Weekly,
            scheduled_check_weekday: default_scheduled_check_weekday(),
            scheduled_check_time: default_scheduled_check_time(),
            recent_activity_blocks_remove: false,
            show_tray_icon: true,
            close_to_tray: false,
            start_at_login: false,
        }
    }
}

/// Kill switch env (plan §3): `TIDYARD_NO_CLEAN` *set* to anything
/// except an explicit `0`/`false`/`no` (case-insensitive) disables
/// reclaim — including an empty or non-UTF-8 value. Fail-safe: a
/// value we cannot parse as an explicit "off" means "do not clean".
pub fn env_no_clean() -> bool {
    env_no_clean_value(std::env::var_os("TIDYARD_NO_CLEAN").as_deref())
}

/// Pure form of [`env_no_clean`] for tests.
pub fn env_no_clean_value(value: Option<&std::ffi::OsStr>) -> bool {
    match value {
        None => false,
        Some(v) => match v.to_str() {
            Some(v) => {
                let v = v.trim().to_ascii_lowercase();
                v != "0" && v != "false" && v != "no"
            }
            None => true, // non-UTF-8: set, but not an explicit "off"
        },
    }
}

impl Config {
    /// Effective reclaim permission: config flag AND env kill switch.
    pub fn reclaim_allowed(&self) -> bool {
        self.reclaim_enabled && !env_no_clean()
    }

    /// Effective close-to-tray (Phase 9): the opt-in only counts
    /// while the tray icon is shown. With the icon hidden, closing
    /// the window always quits — Tidyard is never stranded hidden
    /// with no way back.
    pub fn effective_close_to_tray(&self) -> bool {
        self.close_to_tray && self.show_tray_icon
    }
}

/// Which discovery sources are enabled. All on by default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategoryToggles {
    #[serde(default = "yes")]
    pub projects: bool,
    #[serde(default = "yes")]
    pub agent_state: bool,
    #[serde(default = "yes")]
    pub package_caches: bool,
    #[serde(default = "yes")]
    pub local_ci: bool,
    #[serde(default = "yes")]
    pub docker: bool,
}

fn yes() -> bool {
    true
}

impl Default for CategoryToggles {
    fn default() -> Self {
        CategoryToggles {
            projects: true,
            agent_state: true,
            package_caches: true,
            local_ci: true,
            docker: true,
        }
    }
}

#[derive(Debug)]
pub enum ConfigError {
    /// Explicitly requested config file does not exist.
    NotFound(PathBuf),
    /// File exists but could not be read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// File exists but is not valid config (parse or validation).
    Invalid { path: PathBuf, message: String },
    /// Could not determine home/config directory from the environment.
    NoConfigDir,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::NotFound(p) => write!(f, "config file not found: {}", p.display()),
            ConfigError::Io { path, source } => {
                write!(f, "could not read config {}: {source}", path.display())
            }
            ConfigError::Invalid { path, message } => {
                write!(f, "invalid config {}: {message}", path.display())
            }
            ConfigError::NoConfigDir => {
                write!(
                    f,
                    "could not determine config directory (HOME/APPDATA unset)"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Home directory from the environment (`HOME`, else `USERPROFILE`).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

/// Default config file path for this OS/environment.
pub fn config_path() -> Result<PathBuf, ConfigError> {
    if let Some(p) = std::env::var_os("TIDYARD_CONFIG").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let home = home_dir().ok_or(ConfigError::NoConfigDir)?;
    Ok(config_path_for(&home, OsKind::current()))
}

/// Which OS layout to use for known locations / config paths. Explicit so
/// discovery is testable for every OS from any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsKind {
    Linux,
    MacOs,
    Windows,
}

impl OsKind {
    pub fn current() -> OsKind {
        if cfg!(target_os = "windows") {
            OsKind::Windows
        } else if cfg!(target_os = "macos") {
            OsKind::MacOs
        } else {
            OsKind::Linux
        }
    }
}

pub fn config_path_for(home: &Path, os: OsKind) -> PathBuf {
    match os {
        OsKind::Windows => {
            // %APPDATA% is Roaming under the profile; approximate from home
            // when APPDATA is not consulted (tests). Runtime resolution in
            // `config_path` could use APPDATA directly — kept simple and
            // documented; Phase 7 validates on real Windows.
            if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
                if home == home_dir().unwrap_or_default() {
                    return PathBuf::from(appdata).join("tidyard").join("config.toml");
                }
            }
            home.join("AppData")
                .join("Roaming")
                .join("tidyard")
                .join("config.toml")
        }
        OsKind::MacOs => home
            .join("Library")
            .join("Application Support")
            .join("tidyard")
            .join("config.toml"),
        OsKind::Linux => {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
                if home == home_dir().unwrap_or_default() {
                    return PathBuf::from(xdg).join("tidyard").join("config.toml");
                }
            }
            home.join(".config").join("tidyard").join("config.toml")
        }
    }
}

/// Parse + validate config text. `path` is only for error messages.
pub fn parse_config(text: &str, path: &Path) -> Result<Config, ConfigError> {
    let mut config: Config = toml::from_str(text).map_err(|e| ConfigError::Invalid {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    let invalid = |message: String| ConfigError::Invalid {
        path: path.to_path_buf(),
        message,
    };
    if config.min_age_days > 36_500 {
        return Err(invalid(format!(
            "min_age_days {} is implausibly large (max 36500)",
            config.min_age_days
        )));
    }
    if config.history_retention == 0 || config.history_retention > 10_000 {
        return Err(invalid(format!(
            "history_retention {} out of range (1..=10000)",
            config.history_retention
        )));
    }
    for root in &config.roots {
        if root.as_os_str().is_empty() {
            return Err(invalid("roots must not contain empty paths".into()));
        }
    }
    if config.quarantine_retention_days == 0 || config.quarantine_retention_days > 90 {
        return Err(invalid(format!(
            "quarantine_retention_days {} out of range (1..=90)",
            config.quarantine_retention_days
        )));
    }
    if let Some(dir) = &config.quarantine_dir {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return Err(invalid("quarantine_dir must be an absolute path".into()));
        }
    }
    if config.free_space_floor_percent > 100 {
        return Err(invalid(format!(
            "free_space_floor_percent {} out of range (0..=100; 0 turns the percent floor off)",
            config.free_space_floor_percent
        )));
    }
    match parse_weekday(&config.scheduled_check_weekday) {
        // Normalise "fri"/"FRI" to the full name so Settings and
        // `config show` always see one canonical form.
        Some(day) => config.scheduled_check_weekday = WEEKDAY_NAMES[day as usize].to_string(),
        None => {
            return Err(invalid(format!(
                "scheduled_check_weekday {:?} is not a weekday (monday..sunday)",
                config.scheduled_check_weekday
            )));
        }
    }
    if parse_time_of_day(&config.scheduled_check_time).is_none() {
        return Err(invalid(format!(
            "scheduled_check_time {:?} is not a 24-hour HH:MM time",
            config.scheduled_check_time
        )));
    }
    if config.schema_version != SCHEMA_VERSION {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "unsupported schema_version {} (this build supports {SCHEMA_VERSION})",
                config.schema_version
            ),
        });
    }
    Ok(config)
}

/// Load config. `explicit = Some(path)`: file must exist.
/// `explicit = None`: default location; missing file ⇒ defaults.
pub fn load_config(explicit: Option<&Path>) -> Result<(Config, PathBuf), ConfigError> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => config_path()?,
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok((parse_config(&text, &path)?, path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if explicit.is_some() {
                Err(ConfigError::NotFound(path))
            } else {
                Ok((Config::default(), path))
            }
        }
        Err(e) => Err(ConfigError::Io { path, source: e }),
    }
}

/// Serialize the effective config back to TOML (for `config show`).
pub fn config_to_toml(config: &Config) -> Result<String, ConfigError> {
    toml::to_string_pretty(config).map_err(|e| ConfigError::Invalid {
        path: PathBuf::from("<effective config>"),
        message: e.to_string(),
    })
}

/// Validate then atomically write the config TOML (tmp file +
/// rename in the same directory), returning the validated config.
/// Invalid values are rejected before any write. Shared by the
/// GUI settings save and `tidyard autostart on|off` (Phase 9) so
/// both write config exactly the same way.
pub fn write_config(path: &Path, config: &Config) -> Result<Config, ConfigError> {
    let text = config_to_toml(config)?;
    // Round-trip through the same validation the loader uses.
    let validated = parse_config(&text, path)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| ConfigError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, &text).map_err(|e| ConfigError::Io {
        path: tmp.clone(),
        source: e,
    })?;
    std::fs::rename(&tmp, path).map_err(|e| ConfigError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let cfg = Config::default();
        let text = config_to_toml(&cfg).unwrap();
        let back = parse_config(&text, Path::new("test.toml")).unwrap();
        assert_eq!(back.schema_version, SCHEMA_VERSION);
        assert_eq!(back.min_age_days, 30);
        assert!(back.categories.docker);
        assert!(back.roots.is_empty());
    }

    #[test]
    fn partial_config_fills_defaults() {
        let cfg = parse_config(
            "roots = [\"/home/dev/projects\"]\n[categories]\ndocker = false\n",
            Path::new("test.toml"),
        )
        .unwrap();
        assert_eq!(cfg.roots.len(), 1);
        assert!(!cfg.categories.docker);
        assert!(cfg.categories.projects);
        assert_eq!(cfg.min_age_days, 30);
    }

    #[test]
    fn invalid_config_is_clear_error() {
        let err = parse_config("roots = [", Path::new("bad.toml")).unwrap_err();
        assert!(err.to_string().contains("invalid config"));
        let err = parse_config("schema_version = 99\n", Path::new("bad.toml")).unwrap_err();
        assert!(err.to_string().contains("schema_version 99"));
        let err = parse_config("nope = true\n", Path::new("bad.toml")).unwrap_err();
        assert!(err.to_string().contains("invalid config"));
    }

    #[test]
    fn env_no_clean_value_is_fail_safe() {
        use std::ffi::OsStr;
        assert!(!env_no_clean_value(None));
        for off in ["0", "false", "FALSE", " no ", "No"] {
            assert!(!env_no_clean_value(Some(OsStr::new(off))), "{off:?}");
        }
        // Set-but-empty and set-to-anything-else disable (design §3:
        // "set (any value except 0/false/no)").
        for on in ["", "1", "true", "yes", "anything", " "] {
            assert!(env_no_clean_value(Some(OsStr::new(on))), "{on:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(env_no_clean_value(Some(OsStr::from_bytes(&[0xff, 0xfe]))));
        }
    }

    #[test]
    fn config_paths_per_os() {
        let home = Path::new("/home/dev");
        assert_eq!(
            config_path_for(home, OsKind::Linux),
            PathBuf::from("/home/dev/.config/tidyard/config.toml")
        );
        assert_eq!(
            config_path_for(home, OsKind::MacOs),
            PathBuf::from("/home/dev/Library/Application Support/tidyard/config.toml")
        );
        assert!(
            config_path_for(Path::new("C:\\Users\\dev"), OsKind::Windows)
                .ends_with("tidyard/config.toml")
        );
    }
}

#[cfg(test)]
mod validation_tests {
    use super::*;
    #[test]
    fn rejects_implausible_values() {
        for text in [
            "min_age_days = 999999999\n",
            "history_retention = 0\n",
            "history_retention = 99999\n",
            "roots = [\"\"]\n",
        ] {
            let err = parse_config(text, Path::new("bad.toml")).unwrap_err();
            assert!(err.to_string().contains("invalid config"), "{text}: {err}");
        }
        let cfg = parse_config("history_retention = 5\n", Path::new("ok.toml")).unwrap();
        assert_eq!(cfg.history_retention, 5);
        assert_eq!(Config::default().history_retention, 100);
    }

    #[test]
    fn quarantine_config_defaults_and_validation() {
        let cfg = Config::default();
        assert!(cfg.reclaim_enabled);
        assert_eq!(cfg.quarantine_retention_days, 14);
        assert!(cfg.quarantine_dir.is_none());
        assert!(!cfg.allow_check_first_quarantine);
        let cfg = parse_config(
            "reclaim_enabled = false\nquarantine_retention_days = 30\n\
             quarantine_dir = \"/tmp/q\"\n",
            Path::new("ok.toml"),
        )
        .unwrap();
        assert!(!cfg.reclaim_enabled);
        assert_eq!(cfg.quarantine_retention_days, 30);
        assert_eq!(cfg.quarantine_dir.as_deref(), Some(Path::new("/tmp/q")));
        for text in [
            "quarantine_retention_days = 0\n",
            "quarantine_retention_days = 91\n",
            "quarantine_dir = \"\"\n",
            "quarantine_dir = \"relative/q\"\n",
        ] {
            let err = parse_config(text, Path::new("bad.toml")).unwrap_err();
            assert!(err.to_string().contains("invalid config"), "{text}: {err}");
        }
    }

    #[test]
    fn phase6_budgets_schedule_and_auto_clean_defaults() {
        // D3: auto-clean is OFF unless explicitly opted into.
        let cfg = Config::default();
        assert!(!cfg.auto_clean_enabled);
        assert!(cfg.notifications_enabled);
        assert_eq!(cfg.free_space_floor_bytes, 20_000_000_000);
        assert_eq!(cfg.free_space_floor_percent, 10);
        assert_eq!(cfg.scheduled_check_cadence, ScheduleCadence::Weekly);
        assert_eq!(cfg.scheduled_check_weekday, "monday");
        assert_eq!(cfg.scheduled_check_time, "09:00");
        // Round-trip keeps the Phase 6 fields.
        let text = config_to_toml(&cfg).unwrap();
        let back = parse_config(&text, Path::new("ok.toml")).unwrap();
        assert!(!back.auto_clean_enabled);
        assert_eq!(back.free_space_floor_bytes, 20_000_000_000);

        let cfg = parse_config(
            "auto_clean_enabled = true\nfree_space_floor_bytes = 0\n\
             free_space_floor_percent = 0\nnotifications_enabled = false\n\
             scheduled_check_cadence = \"daily\"\n\
             scheduled_check_weekday = \"fri\"\nscheduled_check_time = \"23:59\"\n",
            Path::new("ok.toml"),
        )
        .unwrap();
        assert!(cfg.auto_clean_enabled);
        assert_eq!(cfg.scheduled_check_cadence, ScheduleCadence::Daily);
        assert_eq!(parse_weekday(&cfg.scheduled_check_weekday), Some(4));
        assert_eq!(cfg.scheduled_check_weekday, "friday", "weekday normalised");
        assert_eq!(parse_time_of_day(&cfg.scheduled_check_time), Some((23, 59)));

        for text in [
            "free_space_floor_percent = 101\n",
            "scheduled_check_weekday = \"funday\"\n",
            "scheduled_check_time = \"9:00\"\n",
            "scheduled_check_time = \"24:00\"\n",
            "scheduled_check_time = \"09:60\"\n",
            "scheduled_check_cadence = \"monthly\"\n",
        ] {
            let err = parse_config(text, Path::new("bad.toml")).unwrap_err();
            assert!(err.to_string().contains("invalid config"), "{text}: {err}");
        }
        assert_eq!(parse_weekday("SUN"), Some(6));
        assert_eq!(parse_weekday(""), None);
        assert_eq!(parse_time_of_day("00:00"), Some((0, 0)));
    }

    #[test]
    fn phase7_d7_recent_activity_default_off() {
        // D7: evidence-only unless explicitly turned on.
        assert!(!Config::default().recent_activity_blocks_remove);
        let cfg = parse_config(
            "recent_activity_blocks_remove = true\n",
            Path::new("ok.toml"),
        )
        .unwrap();
        assert!(cfg.recent_activity_blocks_remove);
        let text = config_to_toml(&cfg).unwrap();
        assert!(text.contains("recent_activity_blocks_remove = true"));
        let back = parse_config(&text, Path::new("ok.toml")).unwrap();
        assert!(back.recent_activity_blocks_remove);
    }

    #[test]
    fn phase9_tray_and_autostart_defaults_are_quiet() {
        // D8: tray shown, but close quits and nothing starts at
        // sign-in unless the user opts in.
        let cfg = Config::default();
        assert!(cfg.show_tray_icon);
        assert!(!cfg.close_to_tray);
        assert!(!cfg.start_at_login);
        assert!(!cfg.effective_close_to_tray());
        let cfg = parse_config(
            "close_to_tray = true\nstart_at_login = true\n",
            Path::new("ok.toml"),
        )
        .unwrap();
        assert!(cfg.effective_close_to_tray());
        assert!(cfg.start_at_login);
        // Hiding the icon disables close-to-tray: never stranded.
        let cfg = parse_config(
            "show_tray_icon = false\nclose_to_tray = true\n",
            Path::new("ok.toml"),
        )
        .unwrap();
        assert!(!cfg.show_tray_icon);
        assert!(cfg.close_to_tray, "the opt-in is recorded…");
        assert!(!cfg.effective_close_to_tray(), "…but cannot take effect");
        // Round-trip keeps all three.
        let text = config_to_toml(&cfg).unwrap();
        let back = parse_config(&text, Path::new("ok.toml")).unwrap();
        assert!(!back.show_tray_icon && back.close_to_tray && !back.start_at_login);
    }

    #[test]
    fn write_config_validates_and_writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let mut cfg = Config {
            start_at_login: true,
            ..Config::default()
        };
        let validated = write_config(&path, &cfg).unwrap();
        assert!(validated.start_at_login);
        let (loaded, _) = load_config(Some(&path)).unwrap();
        assert!(loaded.start_at_login);
        assert!(
            !path.with_extension("toml.tmp").exists(),
            "tmp file renamed away"
        );
        // Invalid values are rejected before any write.
        cfg.quarantine_retention_days = 0;
        let err = write_config(&path, &cfg).unwrap_err();
        assert!(err.to_string().contains("invalid config"), "{err}");
        let (loaded, _) = load_config(Some(&path)).unwrap();
        assert_eq!(loaded.quarantine_retention_days, 14, "file untouched");
    }
}
