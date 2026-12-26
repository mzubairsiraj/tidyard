# Phase 7 preparation — Windows code paths + validation pack

Date: 2026-12-26 · Environment: Linux VM, rustc 1.101.0,
`x86_64-pc-windows-gnu` target + mingw-w64 gcc installed in the VM
for cross-compilation. **Nothing in this phase has run on Windows.**
Phase 7 closes only after Muhammad runs
[`windows-validation.md`](windows-validation.md) on his machine —
that is the checkpoint; this document is the preparation for it.

## What was implemented

### `crates/tidyard-core/src/winapi.rs` (new, `#[cfg(windows)]` only)

Hand-rolled Win32 FFI, **zero new dependencies**. Decision: we need
six kernel32 calls; `windows-sys` (MIT OR Apache-2.0, acceptable) is
a large generated surface for that, and hand-rolling matches the
Phase 2 precedent (raw Docker HTTP instead of ~70 crates). Revisit
if the FFI surface grows. All handles read-only
(`FILE_READ_ATTRIBUTES`, full sharing), every failure returns
`None`/empty so callers fall back conservatively.

- **Allocated size** (`scan.rs`): `GetCompressedFileSizeW`
  (compressed/sparse aware) rounded up to the volume cluster size
  (`GetDiskFreeSpaceW`, cached per drive) to match Explorer
  "Size on disk". Directories contribute 0. Failure ⇒ apparent size
  (overestimate, never hides storage). `\\?\` extended-length prefix
  added for absolute paths so deep `node_modules` trees don't fail
  at 260 chars; UNC handled.
- **Hardlink dedup**: `CreateFileW` + `GetFileInformationByHandle`
  → `(volume serial, file index, link count)`; dedup key used only
  when links > 1. Cost: extra handle open per non-empty file on
  Windows (identity has no path-based API). Accepted for correctness
  (pnpm stores are hardlink farms); validation step 4 measures it on
  real hardware, narrowing is the fallback if slow. Identity-query
  failure on a genuinely hardlinked file can double-count allocated
  bytes — validation step 3 checks exactly this.
- **Disk free space** (GUI dashboard): `GetDiskFreeSpaceExW` wired
  into `tidyard-app-api::disk_space`, replacing the Windows `None`.
- **Process names**: Toolhelp snapshot (`CreateToolhelp32Snapshot` +
  `Process32First/NextW`), names only — see process decision below.

### Windows process check: stays Unknown, with evidence (decision)

There is **no supported Win32 API** for another process's current
directory. The known technique (open process, query PEB address via
`NtQueryInformationProcess`, read `ProcessParameters.CurrentDirectory`
from target memory) is undocumented, bitness-dependent, and fails
for elevated/other-user processes. A partial snapshot is
**false-safe**: "no cwd inside the item" might only mean the agent
process was unreadable. Per the non-negotiables (unknown is never
REMOVE), Windows filesystem verdicts still downgrade REMOVE →
NEEDS-DECISION. Improvement shipped: the evidence reason now names
agent/dev-like processes detected running (node, Code, Cursor,
claude, codex, git, cargo, docker, wsl, … with counts) so the human
deciding sees the signal. Enabling REMOVE on Windows needs a
completeness proof validated on real Windows and is a safety-rule
change requiring explicit approval — not done here.

### Docker: contexts + named-pipe timeout

- **Context resolution** (Docker CLI precedence): `DOCKER_HOST` →
  current context (`~/.docker/config.json` `currentContext` →
  scan `~/.docker/contexts/meta/*/meta.json` for matching `Name`,
  return its docker endpoint `Host`; scanning avoids reimplementing
  the name hash) → platform default. This matters on Windows:
  Docker Desktop's `desktop-linux` context points at
  `npipe:////./pipe/dockerDesktopLinuxEngine`, not the old
  `docker_engine` pipe. `$DOCKER_CONFIG` honoured. Missing/malformed
  files fall through to the default, never hard-fail. Unit-tested
  against fixture files (Desktop-style pipe, `default`, malformed,
  ghost context).
- **Named-pipe timeout**: plain `File` handles on pipes have no
  read/write timeout; a wedged Docker Desktop would hang Tidyard
  forever. The exchange now runs on a worker thread with a 120 s
  deadline (matching the Unix/TCP read timeout). On timeout the
  thread stays blocked until the daemon responds or the process
  exits — one leaked thread per wedged call, bounded and documented
  in code; overlapped I/O would avoid it if it ever bites.

### vhdx caveat in-app

Discovery on Windows now emits a scan note (Dashboard): WSL2/Docker
Desktop virtual disks don't shrink when files are deleted inside
them; compaction is a separate guided step (v0.2). The Docker report
already carried the same caveat.

### Validation pack

[`docs/windows-validation.md`](windows-validation.md) — 9 numbered
PowerShell steps with copy-paste commands, pass criteria, and 📋
outputs to paste back: prerequisites, `cargo test`, doctor,
allocated-vs-Explorer NTFS fixture with hardlink pair, real projects
scan timing, worktrees on a real repo, Docker Desktop pipe/context
vs `docker system df`, plan/report (incl. expected Windows
NEEDS-DECISION behaviour), GUI build/launch/screenshot, MSI/NSIS
installer + first run. Known caveats listed up front so expected
behaviour isn't mistaken for bugs.

## Cross-compile evidence (Linux VM — not Windows runtime)

- `cargo check --workspace --target x86_64-pc-windows-gnu` — **pass**
  (core, CLI, app-api, incl. all new `cfg(windows)` code and bundled
  SQLite via mingw cc).
- `cargo clippy --workspace --all-targets --target
  x86_64-pc-windows-gnu -- -D warnings` — **pass** (after cfg-gating
  three Unix-only test helpers/imports that would have warned on
  Windows; `cargo test` there now compiles warning-free too).
- `cargo build --release -p tidyard-cli --target
  x86_64-pc-windows-gnu` — **pass**, produces a 7.9 MB PE32+ x86-64
  `tidyard.exe`. (Built in the VM; not shipped — Muhammad builds
  with MSVC in validation step 2.)
- MSVC target (`x86_64-pc-windows-msvc`) cannot fully check in this
  VM (bundled SQLite's C build needs `cl.exe`); Muhammad's machine
  (validation step 1) is the MSVC proof, and Phase 8 CI adds a
  Windows runner permanently.
- Tauri shell: after generating icons (`npx tauri icon
  src-tauri/icons/icon.svg`; first attempt failed on missing
  `icon.ico`, exactly as validation step 8 anticipates),
  `cargo check --target x86_64-pc-windows-gnu` in `app/src-tauri`
  **passes** — the shell type-checks against Tauri 2.13 for Windows.
  That still does not prove WebView2 launch; validation step 8 does.
  Generated icon dirs (`android/`, `ios/`) added to `.gitignore`.

## Linux regression evidence

- `cargo test --workspace` — all pass (80 tests: 78 prior + 2 new
  Docker-context tests).
- Clippy `-D warnings` + fmt: clean (verified before commit).

## Remaining unknowns only Muhammad's machine can answer

1. MSVC compile of everything incl. Tauri shell; WebView2 launch.
2. Allocated bytes vs Explorer on NTFS (cluster rounding, MFT-resident
   small files, hardlink dedup actually engaging).
3. Scan speed with per-file identity opens on a real projects tree.
4. Docker Desktop pipe + `desktop-linux` context resolution live;
   totals vs `docker system df`; timeout behaviour if Desktop wedged.
5. Config/data paths (`%APPDATA%`/`%LOCALAPPDATA%`), known-location
   discovery paths, WSL2 `\\wsl$\` scan.
6. GUI numbers = CLI numbers on the same machine; free-space header;
   screenshot.
7. MSI/NSIS bundle, install, first run, SmartScreen behaviour.
8. Whether agent-process evidence reads clearly enough in plan
   output to make the Windows NEEDS-DECISION downgrade acceptable
   UX for v0.1 — or whether to invest in a PEB-based check with a
   completeness proof (safety-rule change, separate approval).
