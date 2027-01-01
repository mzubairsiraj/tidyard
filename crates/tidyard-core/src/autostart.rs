//! Start at sign-in (v0.2 Phase 9, decision D8).
//!
//! Opt-in only, off by default, per-user, never administrator:
//! the HKCU `Run` key on Windows, a LaunchAgent plist on macOS,
//! an XDG autostart `.desktop` file on Linux. Registration only
//! opens the Tidyard window at sign-in; it does not scan, check
//! for updates, or clean anything by itself (scheduled checks
//! stay with the Phase 6 scheduler).
//!
//! Plan/apply split mirrors `scheduled`: building a plan is pure
//! and shows exactly what would change (CLI dry-run); applying
//! runs the plan through the injected `CommandRunner` (Windows)
//! or writes/removes one file under the user's home (macOS /
//! Linux). Status reports what is actually registered, separately
//! from what config says — a mismatch is shown, never hidden.

use crate::config::OsKind;
use crate::scheduled::{windows_system_program, CommandRunner};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Windows registry value name under the per-user Run key.
pub const WINDOWS_RUN_VALUE: &str = "Tidyard";
const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// LaunchAgent label (matches the Tauri bundle identifier).
pub const LAUNCH_AGENT_LABEL: &str = "dev.zubairsiraj.tidyard";
/// XDG autostart file name.
pub const DESKTOP_FILE_NAME: &str = "tidyard.desktop";

/// One step of an autostart plan.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutostartStep {
    RunCommand {
        description: String,
        program: String,
        args: Vec<String>,
        /// Removing a registration that is already gone is fine.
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
}

impl AutostartStep {
    pub fn description(&self) -> &str {
        match self {
            AutostartStep::RunCommand { description, .. }
            | AutostartStep::WriteFile { description, .. }
            | AutostartStep::RemoveFile { description, .. } => description,
        }
    }
}

/// What enabling/disabling autostart would do, exactly.
#[derive(Debug, Clone, Serialize)]
pub struct AutostartPlan {
    pub enabled: bool,
    pub plain_summary: String,
    pub steps: Vec<AutostartStep>,
}

/// Outcome of applying a plan.
#[derive(Debug, Clone, Serialize)]
pub struct AutostartOutcome {
    pub enabled: bool,
    pub plain_summary: String,
    pub steps_done: Vec<String>,
    pub error: Option<String>,
}

/// What is actually registered right now. `registered: None`
/// means Tidyard could not tell (never reported as "off").
#[derive(Debug, Clone, Serialize)]
pub struct AutostartStatus {
    pub registered: Option<bool>,
    /// The program the registration points at, when readable.
    pub registered_program: Option<String>,
    pub plain_summary: String,
    pub details: Vec<String>,
}

/// The exe path gets embedded in a registry value / plist /
/// desktop file the OS runs at sign-in, so it must be absolute,
/// valid UTF-8, and free of quotes and control characters.
/// Refused, never escaped-and-hoped (same rule as `scheduled`).
fn validate_exe_path(exe: &Path) -> Result<String, String> {
    if !exe.is_absolute() {
        return Err(format!(
            "the Tidyard program path must be absolute to start at \
             sign-in, got {}",
            exe.display()
        ));
    }
    let Some(text) = exe.to_str() else {
        return Err(format!(
            "the Tidyard program path is not valid UTF-8 and cannot \
             be registered safely: {}",
            exe.display()
        ));
    };
    if text.contains('"') || text.chars().any(|c| c.is_control()) {
        return Err(format!(
            "the Tidyard program path contains a quote or control \
             character and cannot be registered safely: {text:?}. \
             Move Tidyard to a folder without those characters in \
             its name and try again."
        ));
    }
    Ok(text.to_string())
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// XDG desktop-entry Exec quoting: wrap in double quotes and
/// backslash-escape the characters the spec reserves inside them.
/// A literal `%` must be written `%%` — a single `%` starts a
/// field code (`%f`, `%U`, …) the desktop would substitute or
/// drop, so an exe path containing `%` would not run as written.
/// (Quotes/control characters were already refused above.)
fn desktop_exec(exe: &str) -> String {
    let mut out = String::from("\"");
    for c in exe.chars() {
        match c {
            '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn launch_agent_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

pub fn desktop_file_path(home: &Path) -> PathBuf {
    home.join(".config")
        .join("autostart")
        .join(DESKTOP_FILE_NAME)
}

fn plist_contents(exe: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{LAUNCH_AGENT_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(exe)
    )
}

fn desktop_contents(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Tidyard\n\
         Comment=Tidy your dev yard — free up space, safely\n\
         Exec={}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        desktop_exec(exe)
    )
}

/// Build the plan to enable or disable start-at-sign-in. Pure.
pub fn build_autostart_plan(
    enabled: bool,
    os: OsKind,
    home: &Path,
    exe: &Path,
) -> Result<AutostartPlan, String> {
    let exe_text = validate_exe_path(exe)?;
    let steps = match (os, enabled) {
        (OsKind::Windows, true) => vec![AutostartStep::RunCommand {
            description: format!(
                "register Tidyard to start at sign-in ({WINDOWS_RUN_KEY} value \
                 \"{WINDOWS_RUN_VALUE}\" = \"{exe_text}\"; per-user, no \
                 administrator needed)"
            ),
            program: windows_system_program("reg.exe"),
            args: vec![
                "add".to_string(),
                WINDOWS_RUN_KEY.to_string(),
                "/v".to_string(),
                WINDOWS_RUN_VALUE.to_string(),
                "/t".to_string(),
                "REG_SZ".to_string(),
                "/d".to_string(),
                format!("\"{exe_text}\""),
                "/f".to_string(),
            ],
            ignore_failure: false,
        }],
        (OsKind::Windows, false) => vec![AutostartStep::RunCommand {
            description: format!(
                "remove the Tidyard start-at-sign-in registration \
                 ({WINDOWS_RUN_KEY} value \"{WINDOWS_RUN_VALUE}\")"
            ),
            program: windows_system_program("reg.exe"),
            args: vec![
                "delete".to_string(),
                WINDOWS_RUN_KEY.to_string(),
                "/v".to_string(),
                WINDOWS_RUN_VALUE.to_string(),
                "/f".to_string(),
            ],
            // Already gone is the desired end state.
            ignore_failure: true,
        }],
        (OsKind::MacOs, true) => {
            let path = launch_agent_path(home);
            vec![AutostartStep::WriteFile {
                description: format!(
                    "write the start-at-sign-in agent {} (opens {exe_text} \
                     when you sign in)",
                    path.display()
                ),
                path: path.display().to_string(),
                contents: plist_contents(&exe_text),
            }]
        }
        (OsKind::MacOs, false) => {
            let path = launch_agent_path(home);
            vec![AutostartStep::RemoveFile {
                description: format!("remove the start-at-sign-in agent {}", path.display()),
                path: path.display().to_string(),
            }]
        }
        (OsKind::Linux, true) => {
            let path = desktop_file_path(home);
            vec![AutostartStep::WriteFile {
                description: format!(
                    "write the start-at-sign-in entry {} (opens {exe_text} \
                     when you sign in)",
                    path.display()
                ),
                path: path.display().to_string(),
                contents: desktop_contents(&exe_text),
            }]
        }
        (OsKind::Linux, false) => {
            let path = desktop_file_path(home);
            vec![AutostartStep::RemoveFile {
                description: format!("remove the start-at-sign-in entry {}", path.display()),
                path: path.display().to_string(),
            }]
        }
    };
    Ok(AutostartPlan {
        enabled,
        plain_summary: if enabled {
            "Tidyard will start when you sign in. It only opens the \
             window; scheduled checks and cleaning stay exactly as \
             you set them."
                .to_string()
        } else {
            "Tidyard will not start when you sign in.".to_string()
        },
        steps,
    })
}

/// Write a registration file without ever following a symlink.
///
/// The target (and its immediate parent directory) must not be a
/// symlink: a planted link at `tidyard.desktop` pointing at e.g.
/// `~/.bashrc` must not turn "start at sign-in" into overwriting
/// that file. The contents go to a fresh temp file in the same
/// directory (`create_new`, so a planted temp link is refused
/// too) and are renamed over the target, so the swap is atomic
/// and a crash never leaves a half-written registration.
fn write_registration_file(path: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write;
    let refuse_link = |what: &Path| {
        format!(
            "refusing to write {}: {} is a symbolic link, and Tidyard \
             will not follow links for start-at-sign-in. Remove the \
             link and try again.",
            path.display(),
            what.display()
        )
    };
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(refuse_link(path));
        }
        if !meta.is_file() {
            return Err(format!(
                "refusing to write {}: something that is not a file is \
                 already there. Move it aside and try again.",
                path.display()
            ));
        }
    }
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let parent_is_link = |parent: &Path| {
        std::fs::symlink_metadata(parent)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
    };
    if parent_is_link(&parent) {
        return Err(refuse_link(&parent));
    }
    std::fs::create_dir_all(&parent)
        .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    if parent_is_link(&parent) {
        return Err(refuse_link(&parent));
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tidyard".to_string());
    // Unique-enough temp name; create_new refuses collisions, and
    // a few retries cover a stale temp from a crashed run.
    let mut last_err = None;
    for attempt in 0..16u32 {
        let temp = parent.join(format!(
            ".{file_name}.tidyard-tmp-{}-{attempt}",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(mut file) => {
                let written = file
                    .write_all(contents.as_bytes())
                    .and_then(|()| file.sync_all());
                drop(file);
                if let Err(e) = written {
                    let _ = std::fs::remove_file(&temp);
                    return Err(format!("could not write {}: {e}", path.display()));
                }
                // Re-check the target right before the rename: if a
                // link appeared since the first check, refuse rather
                // than replace it silently.
                if std::fs::symlink_metadata(path)
                    .map(|meta| meta.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    let _ = std::fs::remove_file(&temp);
                    return Err(refuse_link(path));
                }
                return match std::fs::rename(&temp, path) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        let _ = std::fs::remove_file(&temp);
                        Err(format!("could not write {}: {e}", path.display()))
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => {
                return Err(format!("could not write {}: {e}", path.display()));
            }
        }
    }
    Err(format!(
        "could not write {}: {}",
        path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// Apply a plan. Stops at the first failed step (unless the step
/// is marked ignore-failure) and reports plainly.
pub fn apply_autostart_plan(plan: &AutostartPlan, runner: &dyn CommandRunner) -> AutostartOutcome {
    let mut steps_done = Vec::new();
    let mut error = None;
    for step in &plan.steps {
        let result: Result<(), String> = match step {
            AutostartStep::RunCommand {
                program,
                args,
                ignore_failure,
                ..
            } => match runner.run(program, args, None) {
                Ok(output) if output.success || *ignore_failure => Ok(()),
                Ok(output) => Err(format!(
                    "{program} failed{}",
                    if output.stderr.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", output.stderr.trim())
                    }
                )),
                Err(e) if *ignore_failure => {
                    let _ = e;
                    Ok(())
                }
                Err(e) => Err(e),
            },
            AutostartStep::WriteFile { path, contents, .. } => {
                write_registration_file(Path::new(path), contents)
            }
            AutostartStep::RemoveFile { path, .. } => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("could not remove {path}: {e}")),
            },
        };
        match result {
            Ok(()) => steps_done.push(step.description().to_string()),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    AutostartOutcome {
        enabled: plan.enabled,
        plain_summary: if error.is_none() {
            plan.plain_summary.clone()
        } else {
            "Tidyard could not change the start-at-sign-in setting.".to_string()
        },
        steps_done,
        error,
    }
}

/// Parse `reg query … /v Tidyard` output for the registered
/// program. `None` = value absent or unreadable.
pub fn parse_reg_query(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let line = line.trim();
        // The value name must be followed by whitespace, so a
        // different value like "TidyardFoo" never matches.
        if let Some(rest) = line
            .strip_prefix(WINDOWS_RUN_VALUE)
            .filter(|rest| rest.starts_with(char::is_whitespace))
        {
            // "Tidyard    REG_SZ    \"C:\…\tidyard-app.exe\""
            if let Some((_, value)) = rest.split_once("REG_SZ") {
                let value = value.trim().trim_matches('"').trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Extract the program from a LaunchAgent plist / desktop file
/// this module wrote. Best-effort and honest: `None` when the
/// shape is not recognised.
fn program_from_file(os: OsKind, contents: &str) -> Option<String> {
    match os {
        OsKind::MacOs => {
            let after = contents.split("<array>").nth(1)?;
            let start = after.find("<string>")? + "<string>".len();
            let end = after[start..].find("</string>")? + start;
            let raw = &after[start..end];
            Some(
                raw.replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
            )
        }
        OsKind::Linux => {
            for line in contents.lines() {
                if let Some(exec) = line.strip_prefix("Exec=") {
                    let exec = exec.trim();
                    let exec = exec
                        .strip_prefix('"')
                        .and_then(|rest| rest.strip_suffix('"'))
                        .unwrap_or(exec);
                    if exec.is_empty() {
                        continue;
                    }
                    // Undo desktop_exec: `%%` is a literal `%`, a
                    // backslash escapes the next character. A lone
                    // `%` (older file) is kept as written.
                    let mut program = String::new();
                    let mut chars = exec.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => match chars.next() {
                                Some(escaped) => program.push(escaped),
                                None => program.push('\\'),
                            },
                            '%' => {
                                let mut peek = chars.clone();
                                if peek.next() == Some('%') {
                                    chars = peek;
                                }
                                program.push('%');
                            }
                            _ => program.push(c),
                        }
                    }
                    return Some(program);
                }
            }
            None
        }
        OsKind::Windows => None,
    }
}

/// What is actually registered right now (read-only).
pub fn autostart_status(os: OsKind, home: &Path, runner: &dyn CommandRunner) -> AutostartStatus {
    let (registered, program, details) = match os {
        OsKind::Windows => {
            let program_name = windows_system_program("reg.exe");
            let args = vec![
                "query".to_string(),
                WINDOWS_RUN_KEY.to_string(),
                "/v".to_string(),
                WINDOWS_RUN_VALUE.to_string(),
            ];
            match runner.run(&program_name, &args, None) {
                Ok(output) if output.success => {
                    let program = parse_reg_query(&output.stdout);
                    (Some(true), program, Vec::new())
                }
                Ok(output) => {
                    // reg query exits non-zero when the value is
                    // absent — that is a definite "not registered",
                    // unless stderr says something else entirely.
                    let stderr = output.stderr.to_ascii_lowercase();
                    if stderr.contains("unable to find") || stderr.contains("not found") {
                        (Some(false), None, Vec::new())
                    } else {
                        (
                            None,
                            None,
                            vec![format!("reg query answered: {}", output.stderr.trim())],
                        )
                    }
                }
                Err(e) => (None, None, vec![e]),
            }
        }
        OsKind::MacOs | OsKind::Linux => {
            let path = if os == OsKind::MacOs {
                launch_agent_path(home)
            } else {
                desktop_file_path(home)
            };
            // A symlink at the registration path is not a
            // registration Tidyard wrote (writes refuse links);
            // what it points at is unknown, never "registered".
            if std::fs::symlink_metadata(&path)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
            {
                (
                    None,
                    None,
                    vec![format!(
                        "registration path {} is a symbolic link; Tidyard \
                         will not follow it",
                        path.display()
                    )],
                )
            } else {
                match std::fs::read_to_string(&path) {
                    Ok(contents) => (
                        Some(true),
                        program_from_file(os, &contents),
                        vec![format!("registration file: {}", path.display())],
                    ),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        (Some(false), None, Vec::new())
                    }
                    Err(e) => (
                        None,
                        None,
                        vec![format!("could not read {}: {e}", path.display())],
                    ),
                }
            }
        }
    };
    let plain_summary = match (registered, &program) {
        (Some(true), Some(program)) => {
            format!("Tidyard starts when you sign in (opens {program}).")
        }
        (Some(true), None) => "Tidyard is registered to start when you sign in.".to_string(),
        (Some(false), _) => "Tidyard does not start when you sign in.".to_string(),
        (None, _) => "Tidyard could not tell whether it starts when you sign in.".to_string(),
    };
    AutostartStatus {
        registered,
        registered_program: program,
        plain_summary,
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduled::CommandOutput;
    use std::cell::RefCell;

    struct FakeRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        output: CommandOutput,
    }
    impl FakeRunner {
        fn ok(stdout: &str) -> FakeRunner {
            FakeRunner {
                calls: RefCell::new(Vec::new()),
                output: CommandOutput {
                    success: true,
                    code: Some(0),
                    stdout: stdout.to_string(),
                    stderr: String::new(),
                },
            }
        }
    }
    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _stdin: Option<&str>,
        ) -> Result<CommandOutput, String> {
            self.calls
                .borrow_mut()
                .push((program.to_string(), args.to_vec()));
            Ok(self.output.clone())
        }
    }

    #[test]
    fn windows_plan_uses_hkcu_run_key() {
        let home = Path::new("C:\\Users\\dev");
        let exe = Path::new("C:\\Program Files\\Tidyard\\tidyard-app.exe");
        // Path::is_absolute is host-dependent; on the Linux test
        // host a Windows path is not absolute, so build the plan
        // with a host-absolute exe and check the registry shape.
        let exe = if exe.is_absolute() {
            exe.to_path_buf()
        } else {
            PathBuf::from("/opt/tidyard/tidyard-app.exe")
        };
        let plan = build_autostart_plan(true, OsKind::Windows, home, &exe).unwrap();
        match &plan.steps[0] {
            AutostartStep::RunCommand { args, .. } => {
                assert_eq!(args[0], "add");
                assert_eq!(args[1], WINDOWS_RUN_KEY);
                assert!(args.contains(&WINDOWS_RUN_VALUE.to_string()));
                assert!(
                    args.iter().any(|a| a.starts_with('"') && a.ends_with('"')),
                    "exe quoted in registry value: {args:?}"
                );
            }
            other => panic!("expected RunCommand, got {other:?}"),
        }
        let plan = build_autostart_plan(false, OsKind::Windows, home, &exe).unwrap();
        match &plan.steps[0] {
            AutostartStep::RunCommand {
                args,
                ignore_failure,
                ..
            } => {
                assert_eq!(args[0], "delete");
                assert!(*ignore_failure, "already-gone is success");
            }
            other => panic!("expected RunCommand, got {other:?}"),
        }
    }

    #[test]
    fn file_backends_round_trip() {
        for os in [OsKind::MacOs, OsKind::Linux] {
            let home = tempfile::tempdir().unwrap();
            let exe = PathBuf::from("/opt/tid yard/tidyard-app");
            let runner = FakeRunner::ok("");
            // Not registered yet.
            let status = autostart_status(os, home.path(), &runner);
            assert_eq!(status.registered, Some(false), "{os:?}");
            // Enable, then status sees it with the right program.
            let plan = build_autostart_plan(true, os, home.path(), &exe).unwrap();
            let outcome = apply_autostart_plan(&plan, &runner);
            assert!(outcome.error.is_none(), "{os:?}: {:?}", outcome.error);
            let status = autostart_status(os, home.path(), &runner);
            assert_eq!(status.registered, Some(true), "{os:?}");
            assert_eq!(
                status.registered_program.as_deref(),
                Some("/opt/tid yard/tidyard-app"),
                "{os:?}"
            );
            // Disable removes it; disabling again still succeeds.
            for _ in 0..2 {
                let plan = build_autostart_plan(false, os, home.path(), &exe).unwrap();
                let outcome = apply_autostart_plan(&plan, &runner);
                assert!(outcome.error.is_none(), "{os:?}");
            }
            assert_eq!(
                autostart_status(os, home.path(), &runner).registered,
                Some(false)
            );
            assert!(
                runner.calls.borrow().is_empty(),
                "file backends run nothing"
            );
        }
    }

    #[test]
    fn windows_status_parses_reg_query() {
        let stdout = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    Tidyard    REG_SZ    \"C:\\Program Files\\Tidyard\\tidyard-app.exe\"\r\n";
        assert_eq!(
            parse_reg_query(stdout).as_deref(),
            Some("C:\\Program Files\\Tidyard\\tidyard-app.exe")
        );
        assert!(parse_reg_query("").is_none());
        assert!(
            parse_reg_query("    TidyardFoo    REG_SZ    \"C:\\evil.exe\"").is_none(),
            "a longer value name is a different value"
        );
        let runner = FakeRunner::ok(stdout);
        let status = autostart_status(OsKind::Windows, Path::new("/home/dev"), &runner);
        assert_eq!(status.registered, Some(true));
        assert!(status.plain_summary.contains("starts when you sign in"));
    }

    #[test]
    fn desktop_percent_is_escaped_and_round_trips() {
        let home = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/opt/100%tid$yard/tidyard-app");
        let runner = FakeRunner::ok("");
        let plan = build_autostart_plan(true, OsKind::Linux, home.path(), &exe).unwrap();
        match &plan.steps[0] {
            AutostartStep::WriteFile { contents, .. } => {
                assert!(
                    contents.contains(r#"Exec="/opt/100%%tid\$yard/tidyard-app""#),
                    "literal % must be %% and $ escaped: {contents}"
                );
            }
            other => panic!("expected WriteFile, got {other:?}"),
        }
        let outcome = apply_autostart_plan(&plan, &runner);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let status = autostart_status(OsKind::Linux, home.path(), &runner);
        assert_eq!(
            status.registered_program.as_deref(),
            Some("/opt/100%tid$yard/tidyard-app")
        );
        // Re-applying over the regular file we wrote still works
        // (atomic rename), and no temp file is left behind.
        let outcome = apply_autostart_plan(&plan, &runner);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let entries: Vec<String> = std::fs::read_dir(home.path().join(".config/autostart"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, [DESKTOP_FILE_NAME]);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_registration_is_refused_and_never_followed() {
        let home = tempfile::tempdir().unwrap();
        let victim = home.path().join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        let desktop = desktop_file_path(home.path());
        std::fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&victim, &desktop).unwrap();
        let runner = FakeRunner::ok("");
        // Status: a link is unknown, never "registered".
        let status = autostart_status(OsKind::Linux, home.path(), &runner);
        assert_eq!(status.registered, None);
        // Write: refused, victim untouched, link untouched.
        let exe = PathBuf::from("/opt/tidyard/tidyard-app");
        let plan = build_autostart_plan(true, OsKind::Linux, home.path(), &exe).unwrap();
        let outcome = apply_autostart_plan(&plan, &runner);
        let error = outcome.error.expect("symlink write must fail");
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert!(std::fs::symlink_metadata(&desktop)
            .unwrap()
            .file_type()
            .is_symlink());
        // Removing unlinks the link itself (never its target), so
        // the user has a working remedy through Tidyard.
        let plan = build_autostart_plan(false, OsKind::Linux, home.path(), &exe).unwrap();
        let outcome = apply_autostart_plan(&plan, &runner);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(!desktop.exists());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        // A symlinked autostart directory is refused too.
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::remove_dir(desktop.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), desktop.parent().unwrap()).unwrap();
        let plan = build_autostart_plan(true, OsKind::Linux, home.path(), &exe).unwrap();
        let outcome = apply_autostart_plan(&plan, &runner);
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("symbolic link")),
            "{:?}",
            outcome.error
        );
        assert!(
            std::fs::read_dir(elsewhere.path())
                .unwrap()
                .next()
                .is_none(),
            "nothing written through the linked directory"
        );
    }

    #[test]
    fn unsafe_exe_paths_are_refused() {
        let home = Path::new("/home/dev");
        for exe in [
            "relative/tidyard",
            "/opt/tid\"yard/tidyard",
            "/opt/tid\nyard/tidyard",
        ] {
            let err = build_autostart_plan(true, OsKind::Linux, home, Path::new(exe)).unwrap_err();
            assert!(
                err.contains("absolute") || err.contains("cannot be registered"),
                "{exe:?}: {err}"
            );
        }
    }
}
