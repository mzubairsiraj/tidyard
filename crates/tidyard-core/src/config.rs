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
        }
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
    let config: Config = toml::from_str(text).map_err(|e| ConfigError::Invalid {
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
}
