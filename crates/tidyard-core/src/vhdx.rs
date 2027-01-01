//! Guided Docker/WSL2 vhdx compaction (v0.2 Phase 8).
//!
//! Design: `docs/v0.2/phase-8-design.md`. The boundary that defines
//! this module: **Tidyard never compacts, never elevates, and never
//! stops Docker/WSL.** It detects `.vhdx` disk files read-only,
//! runs preflight checks (verify, never fix by force), shows the
//! exact steps, and — only on explicit double consent — writes a
//! PowerShell script the user reads and runs themselves from an
//! administrator shell. The script re-checks everything at run
//! time (admin shell, Docker quit, `wsl --shutdown`, then
//! `Optimize-VHD` or `diskpart compact vdisk`) and refuses rather
//! than forcing anything. Nothing in this module spawns a process.

#[cfg(windows)]
use crate::config::home_dir;
use crate::executor::{canonical_plain, is_reparse_point};
use crate::history::HistoryStore;
use crate::humanize;
use crate::quarantine::sha256_hex;
use crate::scheduled::disk_space;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Free-space warning threshold on the vhdx file's drive. A warning,
/// never a blocker: a nearly-full disk is exactly when compaction
/// is wanted, and compaction works in place.
pub const LOW_FREE_SPACE_BYTES: u64 = 1024 * 1024 * 1024;

/// Entry cap for one detection walk, so a pathological tree cannot
/// stall the report. Hitting it only ever loses a listing.
const MAX_WALK_ENTRIES: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VhdxKind {
    DockerDesktop,
    WslDistro,
    Other,
}

#[derive(Debug, Clone, Serialize)]
pub struct VhdxFile {
    /// Absolute, canonicalised path — the exact path a script
    /// would name. Relative roots and reparse-point (symlink /
    /// junction) ancestors are resolved before this is shown, so
    /// the administrator shell's working folder cannot change
    /// which file is meant.
    pub path: String,
    /// The absolute path detection found it through, when that
    /// differs from the canonical `path` (a moved-data junction,
    /// a symlinked `--root`, 8.3/case aliases, `..`). Disclosed,
    /// never hidden: the script names `path`, not this.
    pub found_via: Option<String>,
    pub kind: VhdxKind,
    /// Plain name, e.g. "Docker's disk file".
    pub label: String,
    pub size_bytes: u64,
    pub plain_explanation: String,
}

/// One preflight check. `status` is "ok" | "warning" | "blocker".
/// Warnings never refuse script generation (the script re-checks
/// them as hard refusals at run time); blockers do.
#[derive(Debug, Clone, Serialize)]
pub struct PreflightCheck {
    pub id: String,
    pub status: String,
    pub plain: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VhdxReport {
    /// False on non-Windows with no explicit roots: the report then
    /// says plainly that this only applies on Windows.
    pub applicable: bool,
    pub files: Vec<VhdxFile>,
    pub total_bytes: u64,
    pub checks: Vec<PreflightCheck>,
    /// The exact guided steps, plain language, in order.
    pub steps: Vec<String>,
    pub notes: Vec<String>,
}

impl VhdxReport {
    pub fn blockers(&self) -> Vec<&PreflightCheck> {
        self.checks
            .iter()
            .filter(|c| c.status == "blocker")
            .collect()
    }
}

// ------------------------------------------------------------- detection

fn is_vhdx_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".vhdx")
}

/// Bounded recursive collection of `*.vhdx` regular files under
/// `dir`. Symlinks are never followed (a linked folder must not
/// pull in disks from elsewhere), unreadable entries are skipped.
fn collect_vhdx(dir: &Path, max_depth: usize, budget: &mut usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 || *budget == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let Ok(meta) = entry.metadata() else { continue };
        // entry.metadata() does not follow symlinks (DirEntry
        // metadata is the link itself on Unix and Windows).
        if meta.file_type().is_symlink() {
            continue;
        }
        let path = entry.path();
        if meta.is_dir() {
            collect_vhdx(&path, max_depth - 1, budget, out);
        } else if meta.is_file() && is_vhdx_name(&entry.file_name().to_string_lossy()) {
            out.push(path);
        }
    }
}

fn plain_explanation(kind: VhdxKind, label: &str, size_bytes: u64) -> String {
    match kind {
        VhdxKind::DockerDesktop => format!(
            "Docker keeps its own disk file ({}, {}). Cleaning inside Docker \
             frees space in there, but the file itself only shrinks when it \
             is compacted — that is the guided step below. How much it \
             would give back is only known once compaction runs.",
            label,
            humanize(size_bytes)
        ),
        VhdxKind::WslDistro => format!(
            "This Linux system keeps its files in one disk file ({}, {}). \
             Deleting files inside Linux frees space in there, but the \
             file itself only shrinks when it is compacted — that is the \
             guided step below. How much it would give back is only known \
             once compaction runs.",
            label,
            humanize(size_bytes)
        ),
        VhdxKind::Other => format!(
            "A virtual disk file ({}, {}). Deleting inside it frees space \
             in there, but the file itself only shrinks when it is \
             compacted. How much it would give back is only known once \
             compaction runs.",
            label,
            humanize(size_bytes)
        ),
    }
}

fn make_file(path: PathBuf, kind: VhdxKind, label: String) -> Option<VhdxFile> {
    // Absolutise, then canonicalise (review M2): the disclosed
    // path is the real file, even when detection reached it
    // through a relative root or a reparse-point ancestor. If
    // canonicalisation fails the absolute form is kept and
    // script generation refuses it (it cannot verify the
    // ancestors are not reparse points).
    let absolute = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
    let canonical = canonical_plain(&path).unwrap_or_else(|_| absolute.clone());
    let size_bytes = std::fs::symlink_metadata(&canonical).ok()?.len();
    let found_via = (canonical != absolute).then(|| absolute.display().to_string());
    Some(VhdxFile {
        plain_explanation: plain_explanation(kind, &label, size_bytes),
        path: canonical.display().to_string(),
        found_via,
        kind,
        label,
        size_bytes,
    })
}

/// The first component of `path` (the file itself or an
/// ancestor) that is a symlink / Windows reparse point, if any.
/// Script generation refuses such paths and the generated
/// script re-checks at run time: a junction swapped in after
/// generation must not redirect an administrator compaction.
fn reparse_component(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors() {
        if let Ok(md) = std::fs::symlink_metadata(ancestor) {
            if md.file_type().is_symlink() || is_reparse_point(&md) {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    None
}

/// Plain distro name from a Store package folder, e.g.
/// `CanonicalGroupLimited.Ubuntu24.04LTS_79rhkp1fndgsc` → "Ubuntu".
fn distro_label_from_package(package: &str) -> String {
    let segment = package
        .split('.')
        .nth(1)
        .unwrap_or(package)
        .split('_')
        .next()
        .unwrap_or(package);
    let lower = segment.to_ascii_lowercase();
    for known in [
        "ubuntu", "debian", "kali", "opensuse", "suse", "alpine", "fedora", "arch", "oracle",
    ] {
        if lower.contains(known) {
            let pretty = match known {
                "opensuse" => "openSUSE",
                "suse" => "SUSE",
                other => {
                    let mut chars = other.chars();
                    match chars.next() {
                        Some(first) => {
                            return format!(
                                "{}{} (Linux) disk file",
                                first.to_ascii_uppercase(),
                                chars.as_str()
                            )
                        }
                        None => other,
                    }
                }
            };
            return format!("{pretty} (Linux) disk file");
        }
    }
    if segment.is_empty() {
        "Linux disk file".to_string()
    } else {
        format!("{segment} (Linux) disk file")
    }
}

fn classify_explicit(path: &Path) -> (VhdxKind, String) {
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if components.iter().any(|c| c == "docker") || file_name.starts_with("docker_data") {
        return (VhdxKind::DockerDesktop, "Docker's disk file".to_string());
    }
    if file_name == "ext4.vhdx" || components.iter().any(|c| c == "wsl" || c == "packages") {
        return (VhdxKind::WslDistro, "Linux disk file".to_string());
    }
    (VhdxKind::Other, "Virtual disk file".to_string())
}

/// Detect vhdx files in the known Windows locations under
/// `local_app_data`, or under explicit `roots` when given.
fn detect(local_app_data: Option<&Path>, roots: &[PathBuf]) -> Vec<VhdxFile> {
    let mut found: Vec<VhdxFile> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut push = |file: Option<VhdxFile>, found: &mut Vec<VhdxFile>| {
        if let Some(file) = file {
            // `path` is already canonical, so it is the dedup key:
            // overlapping roots (merged CLI --root flags, a root
            // inside another) list each real file once.
            let key = PathBuf::from(&file.path);
            if !seen.contains(&key) {
                seen.push(key);
                found.push(file);
            }
        }
    };

    if !roots.is_empty() {
        for root in roots {
            // An explicit root may be the vhdx file itself.
            if root.is_file() && is_vhdx_name(&root.to_string_lossy()) {
                let (kind, label) = classify_explicit(root);
                push(make_file(root.clone(), kind, label), &mut found);
                continue;
            }
            let mut paths = Vec::new();
            let mut budget = MAX_WALK_ENTRIES;
            collect_vhdx(root, 4, &mut budget, &mut paths);
            for path in paths {
                let (kind, label) = classify_explicit(&path);
                push(make_file(path, kind, label), &mut found);
            }
        }
    } else if let Some(local) = local_app_data {
        // Docker Desktop: current disk\docker_data.vhdx and legacy
        // data\ext4.vhdx / main\ext4.vhdx all live under Docker\wsl.
        let mut paths = Vec::new();
        let mut budget = MAX_WALK_ENTRIES;
        collect_vhdx(
            &local.join("Docker").join("wsl"),
            3,
            &mut budget,
            &mut paths,
        );
        for path in paths {
            push(
                make_file(path, VhdxKind::DockerDesktop, "Docker's disk file".into()),
                &mut found,
            );
        }
        // Store distros: Packages\<package>\LocalState\*.vhdx.
        if let Ok(packages) = std::fs::read_dir(local.join("Packages")) {
            for package in packages.flatten() {
                let Ok(meta) = package.metadata() else {
                    continue;
                };
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    continue;
                }
                let label = distro_label_from_package(&package.file_name().to_string_lossy());
                let mut paths = Vec::new();
                let mut budget = MAX_WALK_ENTRIES;
                collect_vhdx(
                    &package.path().join("LocalState"),
                    1,
                    &mut budget,
                    &mut paths,
                );
                for path in paths {
                    push(
                        make_file(path, VhdxKind::WslDistro, label.clone()),
                        &mut found,
                    );
                }
            }
        }
        // Newer/imported distros: wsl\*.vhdx and wsl\<distro>\*.vhdx.
        let wsl_dir = local.join("wsl");
        let mut paths = Vec::new();
        let mut budget = MAX_WALK_ENTRIES;
        collect_vhdx(&wsl_dir, 2, &mut budget, &mut paths);
        for path in paths {
            let label = match path.parent().and_then(|p| p.file_name()) {
                Some(name) if name.to_string_lossy().to_ascii_lowercase() != "wsl" => {
                    format!("{} (Linux) disk file", name.to_string_lossy())
                }
                _ => "Linux disk file".to_string(),
            };
            push(make_file(path, VhdxKind::WslDistro, label), &mut found);
        }
    }

    found.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then(a.path.cmp(&b.path)));
    found
}

// ------------------------------------------------------- process checks

/// What a process-name snapshot proves about Docker/WSL. Positive
/// only: names present are evidence; absence in a snapshot that
/// could not be taken is `None` at the call site, never "stopped".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VhdxProcessState {
    /// Docker Desktop processes that hold the disk file.
    pub docker_desktop: Vec<String>,
    /// `com.docker.service.exe` only — the always-on Windows
    /// service. Information only (review M4): it runs even with
    /// Docker Desktop quit and does not hold the disk file, so
    /// it must never block compaction by itself.
    pub docker_service: bool,
    /// `docker.exe` CLI only — does not hold the disk.
    pub docker_cli: bool,
    /// WSL VM/host processes.
    pub wsl: Vec<String>,
}

pub fn classify_vhdx_processes(names: &[String]) -> VhdxProcessState {
    let mut state = VhdxProcessState::default();
    for name in names {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "docker desktop.exe" | "com.docker.backend.exe" | "com.docker.build.exe"
                if !state.docker_desktop.contains(&lower) =>
            {
                state.docker_desktop.push(lower);
            }
            // Info only, never a blocker (see VhdxProcessState).
            "com.docker.service.exe" => state.docker_service = true,
            "docker.exe" => state.docker_cli = true,
            // wslservice.exe idles on Windows 11 with no distro
            // running, so it is deliberately not flagged.
            "vmmem" | "vmmem.exe" | "vmmemwsl" | "vmmemwsl.exe" | "wslhost.exe" | "wsl.exe"
                if !state.wsl.contains(&lower) =>
            {
                state.wsl.push(lower);
            }
            _ => {}
        }
    }
    state.docker_desktop.sort();
    state.wsl.sort();
    state
}

fn check(id: &str, status: &str, plain: String) -> PreflightCheck {
    PreflightCheck {
        id: id.to_string(),
        status: status.to_string(),
        plain,
    }
}

fn preflight(
    files: &[VhdxFile],
    processes: Option<&VhdxProcessState>,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> Vec<PreflightCheck> {
    let mut checks = Vec::new();
    if files.is_empty() {
        checks.push(check(
            "found",
            "warning",
            "No Docker/Linux disk files found in the usual places. If Docker's \
             data folder was moved to another drive, point Tidyard at it with \
             --root."
                .into(),
        ));
        return checks;
    }
    match processes {
        None => checks.push(check(
            "processes-unknown",
            "warning",
            "Tidyard could not check whether Docker/Linux is running right \
             now, so it is not claiming they are stopped. The script checks \
             again before it does anything and refuses if Docker is open."
                .into(),
        )),
        Some(state) => {
            if state.docker_desktop.is_empty() {
                checks.push(check(
                    "docker-running",
                    "ok",
                    "Docker Desktop does not appear to be running.".into(),
                ));
            } else {
                checks.push(check(
                    "docker-running",
                    "warning",
                    format!(
                        "Docker Desktop is running ({}). Quit it from its tray \
                         icon before compacting — Tidyard will not close it for \
                         you, and the script refuses while it is open.",
                        state.docker_desktop.join(", ")
                    ),
                ));
            }
            if state.docker_service {
                checks.push(check(
                    "docker-service",
                    "ok",
                    "Docker's background service (com.docker.service) is \
                     present. That is normal even with Docker Desktop quit \
                     and it does not hold the disk file, so it does not \
                     block compaction by itself."
                        .into(),
                ));
            }
            if state.docker_cli && state.docker_desktop.is_empty() {
                checks.push(check(
                    "docker-cli",
                    "warning",
                    "A docker command appears to be running. Let it finish \
                     before compacting."
                        .into(),
                ));
            }
            if state.wsl.is_empty() {
                checks.push(check(
                    "wsl-running",
                    "ok",
                    "Linux (WSL) does not appear to be running.".into(),
                ));
            } else {
                checks.push(check(
                    "wsl-running",
                    "warning",
                    format!(
                        "Linux (WSL) is running ({}). Save your work in Linux \
                         first — the script shuts WSL down (wsl --shutdown) \
                         before compacting.",
                        state.wsl.join(", ")
                    ),
                ));
            }
        }
    }
    // Free space on each file's drive: warn under the threshold or
    // when unknown for ANY file; never block (see
    // LOW_FREE_SPACE_BYTES). An unknown drive is never hidden
    // behind another drive's healthy number (review low).
    let mut lowest: Option<u64> = None;
    let mut unknown = false;
    for file in files {
        let parent = Path::new(&file.path).parent().unwrap_or(Path::new("."));
        match free_bytes(parent) {
            Some(free) => lowest = Some(lowest.map_or(free, |l: u64| l.min(free))),
            None => unknown = true,
        }
    }
    if unknown {
        let measured = match lowest {
            Some(free) => format!(
                " The drives Tidyard could measure have at least {} free.",
                humanize(free)
            ),
            None => String::new(),
        };
        checks.push(check(
            "free-space",
            "warning",
            format!(
                "Tidyard could not measure free space on every disk file's \
                 drive, so it is not claiming there is enough.{measured} \
                 Compaction works in place, but if a drive is completely \
                 full it may fail — free a little space first if it does."
            ),
        ));
    } else if let Some(free) = lowest {
        if free < LOW_FREE_SPACE_BYTES {
            checks.push(check(
                "free-space",
                "warning",
                format!(
                    "Only {} free on the tightest disk file's drive. \
                     Compaction works in place and is still worth trying, \
                     but if it fails, free a little space first and run it \
                     again.",
                    humanize(free)
                ),
            ));
        } else {
            checks.push(check(
                "free-space",
                "ok",
                format!("{} free on the tightest disk file's drive.", humanize(free)),
            ));
        }
    }
    // Non-ASCII paths (review H2): the script file itself is
    // UTF-8 with BOM so Windows PowerShell reads them correctly,
    // and Optimize-VHD handles them, but the diskpart fallback
    // receives its commands over stdin where non-ASCII cannot be
    // trusted to survive — the script detects that plainly and
    // skips the fallback for such a file instead of mangling it.
    if files.iter().any(|f| !f.path.is_ascii()) {
        checks.push(check(
            "non-ascii-path",
            "warning",
            "A disk file's path contains non-English (non-ASCII) characters. \
             Optimize-VHD handles that fine, but the diskpart fallback \
             cannot be trusted with it, so the script will say so plainly \
             and skip diskpart for that file rather than risk compacting \
             the wrong path."
                .into(),
        ));
    }
    checks.push(check(
        "clean-inside-first",
        "warning",
        "Clean inside Docker/Linux first (Tidyard's Docker clean, deleting \
         files in Linux): compaction only gives back space that is already \
         free inside the disk file, so cleaning afterwards means compacting \
         again."
            .into(),
    ));
    checks.push(check(
        "backup",
        "warning",
        "Back up first if anything in Docker/Linux matters and is not backed \
         up or pushed anywhere: compaction rewrites the disk file, and \
         Tidyard cannot undo it."
            .into(),
    ));
    checks
}

pub fn guided_steps() -> Vec<String> {
    vec![
        "Clean inside Docker/Linux first, so there is free space inside the \
         disk file to give back."
            .into(),
        "Quit Docker Desktop from its tray icon (Tidyard never closes it \
         for you) and save your work in Linux."
            .into(),
        "Ask Tidyard to prepare the compaction script: tidyard vhdx compact \
         --yes --admin-understood (or the Settings card). Tidyard only \
         writes the script file — it never runs it and never asks for \
         administrator rights itself."
            .into(),
        "Open PowerShell as administrator yourself, read the script, check \
         its SHA-256 matches the one Tidyard printed when it prepared it \
         (Get-FileHash), then run it. It refuses if the shell is not \
         administrator or Docker Desktop is still open, shuts WSL down \
         (wsl --shutdown), re-checks Docker/WSL and each file's path \
         before every file, and compacts each disk file (Optimize-VHD \
         when available, otherwise diskpart compact vdisk)."
            .into(),
        "Check the before/after sizes the script prints, then start Docker \
         Desktop / Linux again as normal."
            .into(),
    ]
}

/// Report with injected environment (tests). `process_names: None`
/// means the snapshot could not be taken — unknown, never stopped.
pub fn vhdx_report_with(
    roots: &[PathBuf],
    local_app_data: Option<&Path>,
    process_names: Option<&[String]>,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> VhdxReport {
    let applicable = !roots.is_empty() || local_app_data.is_some();
    let files = detect(local_app_data, roots);
    let total_bytes = files.iter().map(|f| f.size_bytes).sum();
    let processes = process_names.map(classify_vhdx_processes);
    let checks = preflight(&files, processes.as_ref(), free_bytes);
    let mut notes = Vec::new();
    if !applicable {
        notes.push(
            "Docker/Linux disk files (vhdx) are a Windows thing — there is \
             nothing to compact on this system. On Windows, run tidyard vhdx \
             there."
                .into(),
        );
    }
    notes.push(
        "Tidyard never compacts these files itself and never asks for \
         administrator rights. It prepares exact steps and a script you \
         read and run yourself."
            .into(),
    );
    VhdxReport {
        applicable,
        files,
        total_bytes,
        checks,
        steps: guided_steps(),
        notes,
    }
}

fn local_app_data_dir() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(local));
    }
    #[cfg(windows)]
    {
        home_dir().map(|h| h.join("AppData").join("Local"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Live report: known Windows locations (or explicit roots), real
/// process snapshot on Windows, real free-space measurement.
pub fn vhdx_report(roots: &[PathBuf]) -> VhdxReport {
    let local = local_app_data_dir();
    #[cfg(windows)]
    let names: Option<Vec<String>> =
        crate::winapi::process_names().map(|rows| rows.into_iter().map(|(_, name)| name).collect());
    #[cfg(not(windows))]
    let names: Option<Vec<String>> = None;
    vhdx_report_with(roots, local.as_deref(), names.as_deref(), &|path| {
        disk_space(path).map(|d| d.available_bytes)
    })
}

// --------------------------------------------------------- script build

/// PowerShell single-quoted literal. Inside single quotes the only
/// escape is `'` doubled; `$`, backtick, `;` and spaces are inert.
/// Refuses `"` (cannot occur in a real Windows path and would break
/// the generated diskpart `file="…"` line), control characters,
/// and smart/curly quotes U+2018–U+201D (review H1): PowerShell's
/// tokenizer treats ‘ ’ as single-quote delimiters and “ ” as
/// double-quote delimiters, so one inside a literal could end the
/// string and turn the rest of the path into script.
pub fn ps_single_quote(path: &str) -> Result<String, String> {
    if path.contains('"')
        || path
            .chars()
            .any(|c| c.is_control() || ('\u{2018}'..='\u{201d}').contains(&c))
    {
        return Err(format!(
            "Tidyard will not put this path in a script because it contains a \
             quote (including a curly/smart quote, which PowerShell treats \
             as a real quote) or control character: {path:?}. Rename or \
             move the folder so the path has no curly quotes, or compact \
             it by hand with diskpart."
        ));
    }
    Ok(format!("'{}'", path.replace('\'', "''")))
}

/// Select the files a compaction script would cover. `only` must
/// name a detected file exactly — Tidyard only scripts files it
/// found and sized.
pub fn select_vhdx_files<'a>(
    report: &'a VhdxReport,
    only: Option<&str>,
) -> Result<Vec<&'a VhdxFile>, String> {
    if report.files.is_empty() {
        return Err(
            "No Docker/Linux disk files were found, so there is nothing to \
             compact. Run tidyard vhdx to see where Tidyard looked."
                .into(),
        );
    }
    match only {
        None => Ok(report.files.iter().collect()),
        // Match the canonical path, the found-via path, or any
        // equivalent spelling of the same real file (relative,
        // `..`, junction) — canonicalised before comparing, so
        // equivalence never widens the set beyond detected files.
        Some(path) => report
            .files
            .iter()
            .find(|f| {
                f.path == path
                    || f.found_via.as_deref() == Some(path)
                    || canonical_plain(Path::new(path))
                        .map(|c| c.display().to_string() == f.path)
                        .unwrap_or(false)
            })
            .map(|f| vec![f])
            .ok_or_else(|| {
                format!(
                    "Tidyard did not find a disk file at {path}, so it will not \
                     script it. Run tidyard vhdx and copy a path from there, \
                     or use --root if Docker's data folder was moved."
                )
            }),
    }
}

/// The exact PowerShell script for `files`. Pure text generation:
/// this function runs nothing.
pub fn build_compact_script(files: &[&VhdxFile]) -> Result<String, String> {
    if files.is_empty() {
        return Err("No disk files selected — nothing to compact.".into());
    }
    let mut literals = Vec::new();
    for file in files {
        literals.push(ps_single_quote(&file.path)?);
        // Generation-time reparse refusal (review M2): the
        // canonical path must still be a plain file with plain
        // ancestors right now. The script re-checks at run time.
        let path = Path::new(&file.path);
        match std::fs::symlink_metadata(path) {
            Ok(md) if md.is_file() && !md.file_type().is_symlink() && !is_reparse_point(&md) => {}
            _ => {
                return Err(format!(
                    "Tidyard will not script {} because it is no longer a \
                     plain disk file there (missing, or a link). Run \
                     tidyard vhdx again to check the current files.",
                    file.path
                ));
            }
        }
        if let Some(component) = reparse_component(path) {
            return Err(format!(
                "Tidyard will not script {} because part of its path ({}) \
                 is a link/junction (reparse point), which could redirect \
                 an administrator compaction elsewhere. Point Tidyard at \
                 the real folder with --root so the real path is used.",
                file.path,
                component.display()
            ));
        }
    }
    let file_list = literals.join(",\n    ");
    // UTF-8 BOM first (review H2): Windows PowerShell 5.1 reads a
    // BOM-less .ps1 as ANSI, which would mangle non-ASCII paths.
    // The BOM is part of the script text, so the dry-run output
    // and the SHA-256 Tidyard prints cover the exact file bytes.
    let body = format!(
        r#"# Tidyard guided compaction script — generated by Tidyard, run by you.
# Tidyard did not run this and never asks for administrator rights itself.
# Read it before running. It compacts the Docker/Linux disk file(s) below
# so space already free inside them is given back to Windows.
# It deletes nothing. Back up first if anything inside matters and is
# not backed up or pushed anywhere — compaction cannot be undone.
# (UTF-8 with BOM, so Windows PowerShell reads non-ASCII paths right.
# Check this file's SHA-256 against the one Tidyard printed: Get-FileHash.)

$ErrorActionPreference = 'Continue'

$files = @(
    {file_list}
)

# 1. This shell must already be administrator. Never self-elevate.
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {{
    Write-Host 'This PowerShell is not running as administrator.'
    Write-Host 'Close it, open PowerShell as administrator yourself, and run this script again.'
    exit 1
}}

# 2. Docker Desktop must be quit (from its tray icon). Refuse, never kill.
#    com.docker.service is the always-on background service: it does
#    not hold the disk file, so it is noted, never a refusal by itself.
function Test-DockerDesktopRunning {{
    return [bool](Get-Process -Name 'Docker Desktop', 'com.docker.backend', 'com.docker.build' -ErrorAction SilentlyContinue)
}}
function Test-WslRunning {{
    return [bool](Get-Process -Name 'vmmem', 'vmmemWSL', 'wslhost' -ErrorAction SilentlyContinue)
}}
if (Get-Process -Name 'com.docker.service' -ErrorAction SilentlyContinue) {{
    Write-Host 'Note: Docker background service (com.docker.service) is present. That is normal and does not block compaction by itself.'
}}
if (Test-DockerDesktopRunning) {{
    Write-Host 'Docker Desktop is still running. Quit it from its tray icon, then run this script again.'
    Write-Host 'Nothing was changed.'
    exit 1
}}

# 3. Shut WSL down and wait for its virtual machine to stop.
if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {{
    Write-Host 'Shutting down WSL (wsl --shutdown)...'
    & wsl.exe --shutdown
    $waited = 0
    while ((Test-WslRunning) -and $waited -lt 60) {{
        Start-Sleep -Seconds 2
        $waited += 2
    }}
    if (Test-WslRunning) {{
        Write-Host 'WSL is still running after wsl --shutdown. Save your work in Linux, shut it down, and run this script again.'
        Write-Host 'Nothing was compacted.'
        exit 1
    }}
}}

# 4. Compact each disk file: Optimize-VHD when the Hyper-V module
#    provides it (Pro/Enterprise), otherwise diskpart (every edition).
#    Docker/WSL and the file path are re-checked before EVERY file:
#    starting Docker again mid-run, or swapping a folder for a
#    junction after this script was prepared, stops the rest.
$failures = 0
for ($index = 0; $index -lt $files.Count; $index++) {{
    $file = $files[$index]
    if (Test-DockerDesktopRunning) {{
        Write-Host "Docker Desktop is running again, so this script is stopping before: $file"
        Write-Host 'Quit Docker Desktop from its tray icon and run this script again for the remaining file(s).'
        $failures += ($files.Count - $index)
        break
    }}
    if (Test-WslRunning) {{
        Write-Host "Linux (WSL) is running again, so this script is stopping before: $file"
        Write-Host 'Save your work in Linux, shut WSL down, and run this script again for the remaining file(s).'
        $failures += ($files.Count - $index)
        break
    }}
    $item = Get-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
    if (-not $item -or $item.PSIsContainer -or $item.Extension -ine '.vhdx') {{
        Write-Host "Not found as a disk file, skipped: $file"
        $failures += 1
        continue
    }}
    # Refuse links/junctions (reparse points) in the file or any
    # parent folder: they could redirect this administrator
    # compaction to a different file than Tidyard disclosed.
    $reparse = $null
    $cursorPath = $item.FullName
    while ($cursorPath) {{
        $cursor = Get-Item -LiteralPath $cursorPath -Force -ErrorAction SilentlyContinue
        if (-not $cursor) {{ break }}
        if (($cursor.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {{
            $reparse = $cursor.FullName
            break
        }}
        $parentPath = Split-Path -Parent $cursorPath
        if (-not $parentPath -or $parentPath -eq $cursorPath) {{ break }}
        $cursorPath = $parentPath
    }}
    if ($reparse) {{
        Write-Host "Refusing $file because part of its path is a link/junction: $reparse"
        Write-Host 'Run tidyard vhdx again so the real path is checked and disclosed.'
        $failures += 1
        continue
    }}
    $before = $item.Length
    Write-Host "Compacting $file ($([math]::Round($before / 1GB, 2)) GB)..."
    $ok = $false
    $verifyShrink = $false
    if (Get-Command Optimize-VHD -ErrorAction SilentlyContinue) {{
        try {{
            Optimize-VHD -Path $file -ErrorAction Stop
            $ok = $true
        }} catch {{
            Write-Host "Optimize-VHD failed: $($_.Exception.Message)"
            Write-Host 'Trying diskpart instead...'
        }}
    }}
    if (-not $ok) {{
        if ($file -match '[^\x00-\x7F]') {{
            # Plain detection, no mangling: diskpart commands go
            # over stdin, where non-ASCII path characters cannot
            # be trusted to arrive unchanged.
            Write-Host "This path contains non-English (non-ASCII) characters, and the diskpart fallback cannot be trusted to receive it unchanged, so diskpart was not tried for: $file"
            Write-Host 'Use a Windows edition with Optimize-VHD, or move the disk file to an all-English (ASCII) path and prepare a fresh script.'
        }} else {{
            $verifyShrink = $true
            try {{
                # Commands over stdin: no temp file for anyone to
                # pre-plant or swap under an administrator shell.
                $dpLines = @(
                    "select vdisk file=`"$file`"",
                    'attach vdisk readonly',
                    'compact vdisk',
                    'exit'
                )
                $dpOutput = $dpLines | & diskpart.exe
                $dpExit = $LASTEXITCODE
                $dpOutput | ForEach-Object {{ Write-Host $_ }}
                $dpText = $dpOutput -join "`n"
                if ($dpExit -eq 0 -and $dpText -match 'successfully compacted') {{ $ok = $true }}
            }} finally {{
                # Detach ALWAYS, as its own separate diskpart run,
                # even if attach/compact failed above.
                $detachLines = @(
                    "select vdisk file=`"$file`"",
                    'detach vdisk',
                    'exit'
                )
                $detachOutput = $detachLines | & diskpart.exe
                $detachOutput | ForEach-Object {{ Write-Host $_ }}
            }}
        }}
    }}
    $afterItem = Get-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
    if (-not $afterItem) {{
        Write-Host "The disk file is no longer there after compacting: $file"
        $failures += 1
        continue
    }}
    $after = $afterItem.Length
    # Verify by size, not by exit code alone: a file that grew is
    # a failure, and diskpart success is only believed when the
    # file actually got smaller (its messages may be localised).
    if (-not $ok -and $verifyShrink -and $after -lt $before) {{
        $ok = $true
        Write-Host 'Verified by size: the disk file got smaller.'
    }}
    if ($ok -and $after -gt $before) {{
        $ok = $false
        Write-Host "The disk file got bigger ($before -> $after bytes), so compaction is not counted as done."
    }}
    if ($ok -and $verifyShrink -and $after -ge $before) {{
        Write-Host "Diskpart finished but the file did not get smaller ($([math]::Round($before / 1GB, 2)) GB -> $([math]::Round($after / 1GB, 2)) GB), so compaction could not be verified for: $file"
        Write-Host 'Clean inside Docker/Linux first so there is free space inside to give back, then run this script again.'
        $failures += 1
        continue
    }}
    if ($ok) {{
        $freed = $before - $after
        Write-Host "Done: $([math]::Round($before / 1GB, 2)) GB -> $([math]::Round($after / 1GB, 2)) GB (gave back $([math]::Round($freed / 1GB, 2)) GB)."
        if ($freed -le 0) {{
            Write-Host 'It barely shrank: there was little free space inside. Clean inside Docker/Linux first, then compact again.'
        }}
    }} else {{
        Write-Host "Could not compact $file. Make sure Docker Desktop is quit and WSL is shut down, free a little space on the drive, and run this script again."
        $failures += 1
    }}
}}

if ($failures -gt 0) {{
    Write-Host "Finished with $failures file(s) not compacted. Nothing was deleted."
    exit 1
}}
Write-Host 'All done. Start Docker Desktop / Linux again as normal.'
exit 0
"#
    );
    Ok(format!("\u{feff}{body}"))
}

/// Dry-run plan: selected files, guided steps, and the exact script
/// text that generation would write. Writes and runs nothing.
#[derive(Debug, Clone, Serialize)]
pub struct VhdxCompactPlan {
    pub files: Vec<VhdxFile>,
    pub steps: Vec<String>,
    pub script: String,
}

pub fn vhdx_compact_plan(
    report: &VhdxReport,
    only: Option<&str>,
) -> Result<VhdxCompactPlan, String> {
    let selected = select_vhdx_files(report, only)?;
    let script = build_compact_script(&selected)?;
    Ok(VhdxCompactPlan {
        files: selected.into_iter().cloned().collect(),
        steps: guided_steps(),
        script,
    })
}

// ------------------------------------------------- generation + audit

#[derive(Debug, Clone)]
pub struct PrepareVhdxOptions {
    pub roots: Vec<PathBuf>,
    pub only: Option<String>,
    pub script_out: Option<PathBuf>,
    pub yes: bool,
    pub admin_understood: bool,
    /// The exact file set the user saw and ticked for (Settings
    /// card, review M3). When set, generation refuses if the
    /// currently detected/selected set differs — consent for one
    /// set must never silently script another. `None` = CLI,
    /// where both consent flags are given in the same invocation
    /// that re-detects (and `--only` can pin one file).
    pub expected_files: Option<Vec<String>>,
    /// Effective kill-switch permission (config + env).
    pub reclaim_allowed: bool,
    pub now_unix: i64,
    /// Test seams; `None` = Tidyard's real data dir / history DB.
    pub data_dir: Option<PathBuf>,
    pub history_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreparedVhdxScript {
    /// Absolute, canonicalised script path (disclosed exactly).
    pub script_path: String,
    pub files: Vec<VhdxFile>,
    pub steps: Vec<String>,
    pub plain_summary: String,
    /// SHA-256 of the exact script file bytes (UTF-8 BOM
    /// included), printed/rendered so the user can verify the
    /// file is unchanged before running it as administrator
    /// (`Get-FileHash`). Also recorded in the audit detail.
    pub script_sha256: String,
    /// Exact single-quoted run command for an administrator
    /// PowerShell (review low: never a double-quoted path, where
    /// `$`/backtick would expand).
    pub run_command: String,
}

fn audit(
    opts: &PrepareVhdxOptions,
    result: &str,
    plain_reason: &str,
    target: &str,
    files: &[VhdxFile],
    script_sha256: Option<&str>,
) -> Result<(), String> {
    let mut store = match &opts.history_path {
        Some(path) => HistoryStore::open(path),
        None => HistoryStore::open_default(),
    }
    .map_err(|e| {
        format!(
            "Tidyard could not open its history log ({e}), so it will not \
             prepare a compaction script it cannot record."
        )
    })?;
    // Audit detail carries the exact file set and script hash
    // (review M5): History can prove what was prepared, and the
    // hash can be compared with the file on disk later.
    let detail = serde_json::json!({
        "status": if result == "ok" { "script-prepared" } else { "refused" },
        "plain_reason": plain_reason,
        "display_label": "Docker/Linux disk file compaction",
        "files": files.iter().map(|f| serde_json::json!({
            "path": f.path,
            "found_via": f.found_via,
            "label": f.label,
            "size_bytes": f.size_bytes,
        })).collect::<Vec<_>>(),
        "script_sha256": script_sha256,
    })
    .to_string();
    store
        .record_audit(
            opts.now_unix,
            "vhdx-compact-script",
            target,
            None,
            None,
            result,
            Some(&detail),
        )
        .map_err(|e| {
            format!(
                "Tidyard could not write its history log ({e}), so it will \
                 not prepare a compaction script it cannot record."
            )
        })?;
    Ok(())
}

/// Generate the script file under explicit double consent. Refuses
/// (plain message, audit-logged where the log is reachable) when:
/// consent flags are incomplete, the kill switch is on, no/unknown
/// files, the file set changed since the user ticked, an unsafe
/// path, the output file already exists, or the audit log is
/// unavailable. Never runs or elevates anything.
pub fn prepare_vhdx_script(opts: &PrepareVhdxOptions) -> Result<PreparedVhdxScript, String> {
    let refuse = |plain: String| -> String {
        // Best-effort refusal audit; the refusal stands either way.
        let _ = audit(opts, "refused", &plain, "vhdx", &[], None);
        plain
    };
    if !(opts.yes && opts.admin_understood) {
        return Err(refuse(
            "Compaction needs both confirmations: --yes and \
             --admin-understood (you understand Tidyard only writes a script \
             and you run it yourself as administrator). Nothing was written. \
             Run tidyard vhdx compact without them for a dry run."
                .into(),
        ));
    }
    if !opts.reclaim_allowed {
        return Err(refuse(
            "Cleaning is turned off (reclaim_enabled = false or \
             TIDYARD_NO_CLEAN), so Tidyard will not prepare a compaction \
             script. Nothing was written."
                .into(),
        ));
    }
    let report = vhdx_report(&opts.roots);
    let plan = vhdx_compact_plan(&report, opts.only.as_deref()).map_err(refuse)?;
    let script_sha256 = sha256_hex(plan.script.as_bytes());
    // Set-change refusal (review M3): the tick was for the set
    // the user saw. Compare canonical path sets; any difference
    // means check + tick again, never a silent substitution.
    if let Some(expected) = &opts.expected_files {
        let mut expected_set: Vec<String> = expected
            .iter()
            .map(|p| {
                canonical_plain(Path::new(p))
                    .map(|c| c.display().to_string())
                    .unwrap_or_else(|_| p.clone())
            })
            .collect();
        expected_set.sort();
        expected_set.dedup();
        let mut current_set: Vec<String> = plan.files.iter().map(|f| f.path.clone()).collect();
        current_set.sort();
        current_set.dedup();
        if expected_set != current_set {
            let plain = format!(
                "The Docker/Linux disk files changed since you checked \
                 (you ticked for {} file(s); Tidyard now finds {}: {}). \
                 Nothing was written. Check again, read the new list, and \
                 tick again so the script only covers files you have seen.",
                expected_set.len(),
                current_set.len(),
                current_set.join(", ")
            );
            let _ = audit(
                opts,
                "refused",
                &plain,
                "vhdx",
                &plan.files,
                Some(&script_sha256),
            );
            return Err(plain);
        }
    }
    let raw_script_path = match &opts.script_out {
        Some(path) => path.clone(),
        None => {
            let dir = match &opts.data_dir {
                Some(dir) => dir.clone(),
                None => crate::history::data_dir().map_err(|e| {
                    refuse(format!(
                        "Tidyard could not find its data folder ({e}), so it \
                         does not know where to write the script. Pass \
                         --script-out with a path."
                    ))
                })?,
            };
            dir.join(format!("vhdx-compact-{}.ps1", opts.now_unix))
        }
    };
    // Absolutise + canonicalise the script path too (review M2):
    // the disclosed/run path is the real file, whatever folder
    // the administrator shell happens to start in, and a linked
    // parent folder is resolved and disclosed, not hidden.
    let absolute_script =
        std::path::absolute(&raw_script_path).unwrap_or_else(|_| raw_script_path.clone());
    let Some(script_name) = absolute_script.file_name().map(|n| n.to_os_string()) else {
        return Err(refuse(format!(
            "Tidyard will not write a script to {} because that is not a \
             file path. Pass --script-out with a .ps1 file path.",
            absolute_script.display()
        )));
    };
    if let Some(parent) = absolute_script.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                refuse(format!(
                    "Tidyard could not create the folder for the script ({}): {e}",
                    parent.display()
                ))
            })?;
        }
    }
    let script_path = match absolute_script.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => canonical_plain(parent)
            .map(|dir| dir.join(&script_name))
            .unwrap_or_else(|_| absolute_script.clone()),
        _ => absolute_script.clone(),
    };
    // The run command is single-quoted (review low + H1): a
    // script path that cannot be quoted safely is refused here,
    // before anything is written.
    let run_command = match ps_single_quote(&script_path.display().to_string()) {
        Ok(quoted) => format!("powershell -ExecutionPolicy Bypass -File {quoted}"),
        Err(plain) => {
            let _ = audit(
                opts,
                "refused",
                &plain,
                &script_path.display().to_string(),
                &plan.files,
                Some(&script_sha256),
            );
            return Err(plain);
        }
    };
    if std::fs::symlink_metadata(&script_path).is_ok() {
        let plain = format!(
            "A file already exists at {} — Tidyard never overwrites it. \
             Pick another --script-out path or move the old file away.",
            script_path.display()
        );
        let _ = audit(
            opts,
            "refused",
            &plain,
            &script_path.display().to_string(),
            &plan.files,
            Some(&script_sha256),
        );
        return Err(plain);
    }
    // Audit before writing: no unaudited script. If the write then
    // fails, a second row records the failure honestly.
    audit(
        opts,
        "ok",
        "Prepared the Docker/Linux disk compaction script for you to read \
         and run yourself as administrator. Tidyard did not run it.",
        &script_path.display().to_string(),
        &plan.files,
        Some(&script_sha256),
    )?;
    use std::io::Write;
    // Track creation separately from writing (review M5): a
    // partial script must never be left behind to be run or to
    // block the next attempt with an overwrite refusal.
    let mut created = false;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&script_path)?;
        created = true;
        file.write_all(plan.script.as_bytes())?;
        file.sync_all()?;
        drop(file);
        // Read back and verify the exact bytes/hash before
        // claiming the script is prepared.
        let on_disk = std::fs::read(&script_path)?;
        if on_disk != plan.script.as_bytes() || sha256_hex(&on_disk) != script_sha256 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "script read-back did not match the prepared script",
            ));
        }
        Ok(())
    })();
    if let Err(e) = write_result {
        let mut plain = if e.kind() == std::io::ErrorKind::AlreadyExists && !created {
            format!(
                "A file already exists at {} — Tidyard never overwrites it. \
                 Pick another --script-out path or move the old file away.",
                script_path.display()
            )
        } else {
            format!(
                "Tidyard could not write the script to {}: {e}.",
                script_path.display()
            )
        };
        if created {
            match std::fs::remove_file(&script_path) {
                Ok(()) => plain.push_str(
                    " The partial script was removed, so nothing half-written \
                     is left to run.",
                ),
                Err(remove_err) => plain.push_str(&format!(
                    " Tidyard also could not remove the partial script \
                     ({remove_err}) — delete {} yourself and do not run it.",
                    script_path.display()
                )),
            }
        }
        let _ = audit(
            opts,
            "failed",
            &plain,
            &script_path.display().to_string(),
            &plan.files,
            Some(&script_sha256),
        );
        return Err(plain);
    }
    let total: u64 = plan.files.iter().map(|f| f.size_bytes).sum();
    Ok(PreparedVhdxScript {
        plain_summary: format!(
            "Script written for {} disk file(s) ({} total) at {}. Tidyard did \
             not run it. Quit Docker Desktop, open PowerShell as \
             administrator yourself, read the script, check its SHA-256, \
             then run it.",
            plan.files.len(),
            humanize(total),
            script_path.display()
        ),
        script_path: script_path.display().to_string(),
        files: plan.files,
        steps: plan.steps,
        script_sha256,
        run_command,
    })
}
