# Phase 7 — Windows validation pack (for Muhammad's machine)

Tidyard is Windows-first, but Phases 1–6 were built and tested in a
Linux VM. The Windows code paths (allocated size, hardlink dedup,
Docker named pipe + contexts, GUI free-space, Tauri shell) are
**cross-compiled only** — they have never run on Windows. This pack is
the checkpoint that changes that. Everything here is read-only
regarding your data: Tidyard v0.1 deletes nothing, and the fixture
steps only create files inside one scratch folder you can delete
afterwards.

**How to use:** run the steps in order in PowerShell, check each
**Pass:** line, and paste back the outputs marked 📋 (plus any step
that fails, with its full error). Roughly 30–60 minutes, most of it
toolchain installs/compiles. Skip nothing silently — "step N failed
with X" is a perfectly good result; that's what this phase is for.

---

## 0. Prerequisites (install once)

| Tool | Why | Install |
|---|---|---|
| Git for Windows | clone + worktree checks | https://git-scm.com/download/win |
| Rust (rustup, MSVC toolchain) | build CLI + app | https://rustup.rs — accept defaults (`x86_64-pc-windows-msvc`) |
| Visual Studio Build Tools 2022 | MSVC linker + Windows SDK | https://visualstudio.microsoft.com/visual-cpp-build-tools/ — workload **"Desktop development with C++"** |
| Node.js 20+ LTS | frontend + Tauri CLI | https://nodejs.org |
| WebView2 runtime | Tauri GUI renders in it | Preinstalled on Windows 11 / current Windows 10; else https://developer.microsoft.com/microsoft-edge/webview2/ |
| Docker Desktop | named-pipe live test (step 6) | https://www.docker.com/products/docker-desktop/ — start it before step 6 |

Verify (📋 paste output):

```powershell
git --version; rustc --version; cargo --version; node --version; npm --version; docker --version
```

**Pass:** all six print versions. (`docker --version` only proves the
CLI exists; the daemon test is step 6.)

## 1. Clone and run the test suite

```powershell
cd $HOME
git clone https://github.com/mzubairsiraj/tidyard.git
cd tidyard
cargo test --workspace
```

**Pass:** every suite `ok`, 0 failed (80 tests at Phase 7 prep).
📋 Paste the final `test result:` lines (or the first failure in full).
This is the first time the Windows `cfg` code — `winapi.rs`, process
check, named pipe — actually compiles under MSVC and the
Windows-only logic runs at all.

## 2. Build the CLI and run doctor

```powershell
cargo build --release -p tidyard-cli
$tid = ".\target\release\tidyard.exe"
& $tid --version
& $tid doctor
```

**Pass:** version prints; doctor lines are `ok`/`warn` with no `fail`
(Docker warning is fine if Desktop isn't started yet; config/roots
warnings are fine on first run). 📋 Paste doctor output — it also
confirms the config path (`%APPDATA%\tidyard\config.toml`) and data
dir (`%LOCALAPPDATA%\tidyard`) resolve where expected.

## 3. Allocated size vs Explorer (NTFS fixture)

Creates a scratch folder with known files, including a sparse-ish
case and a hardlink pair (pnpm-store style):

```powershell
$fix = "$HOME\tidyard-fixture"
New-Item -ItemType Directory -Force "$fix\node_modules\pkg" | Out-Null
[IO.File]::WriteAllBytes("$fix\node_modules\pkg\a.bin", (New-Object byte[] 100000))
[IO.File]::WriteAllBytes("$fix\node_modules\pkg\b.bin", (New-Object byte[] 12345))
[IO.File]::WriteAllBytes("$fix\small.txt", (New-Object byte[] 10))
New-Item -ItemType HardLink -Path "$fix\node_modules\pkg\a-link.bin" -Target "$fix\node_modules\pkg\a.bin" | Out-Null
& $tid scan $fix
```

Then in Explorer: right-click `$fix` → Properties → note **Size** and
**Size on disk**.

**Pass:**
- Tidyard *apparent* ≈ Explorer **Size** (212,355 bytes: hardlink
  counted per link in apparent, like Explorer).
- Tidyard *allocated* ≈ Explorer **Size on disk**, and crucially the
  100,000-byte hardlinked file is counted **once** in allocated, not
  twice. Small differences (one cluster, 4 KiB) are acceptable —
  note them; a ~100 KB excess means hardlink dedup failed.
📋 Paste the scan output + Explorer's two numbers.

Cleanup when done (optional, your call): `Remove-Item -Recurse $fix`

## 4. Scan your real projects folder (performance + sanity)

```powershell
Measure-Command { & $tid scan "C:\path\to\your\projects" }
& $tid scan "C:\path\to\your\projects" --top 10
```

(Use your actual projects root.) **Pass:** completes without errors
or a hang; top dirs look like your real heavy folders
(`node_modules`, `target`, …); allocated ≥ apparent is normal,
allocated wildly larger (2×+) is a bug — report it. 📋 Paste the
timing + top-10 table. This also measures the per-file handle opens
for hardlink identity on real hardware — if it's slow, we narrow it.

## 5. Worktrees on a real repo

```powershell
cd C:\path\to\a\repo\you\use
& $tid worktrees
```

**Pass:** your main worktree is `KEEP-ACTIVE`; any extra worktrees get
verdicts whose reasons match reality (dirty ⇒ KEEP, merged+pushed+
clean ⇒ REMOVE candidate, ignored `.env` ⇒ NEEDS-DECISION). Nothing
is deleted — v0.1 has no delete code. 📋 Paste output (redact repo
names if you prefer, keep verdicts/reasons).

## 6. Docker Desktop: named pipe + context (the big one)

Start Docker Desktop, wait until it says running, then:

```powershell
docker context ls
docker system df
& $tid docker
```

**Pass:**
- `tidyard docker` connects (no "not reachable", no 120 s timeout)
  and its endpoint label matches your context — with the default
  Desktop setup expect `npipe:////./pipe/dockerDesktopLinuxEngine`
  (read from `~/.docker/config.json` context) or
  `npipe:////./pipe/docker_engine`.
- Per-type totals/reclaimable match `docker system df` (small
  rounding differences OK; missing types or 10× differences are bugs).
- Named volumes are `NEEDS-DECISION`, never in reclaimable totals.
📋 Paste all three outputs. If it hangs >2 minutes, Ctrl+C and report
that — the pipe timeout should have fired at 120 s; a longer hang is
itself a finding.

Also try, if you use WSL2-hosted projects:
`& $tid scan "\\wsl$\<distro>\home\<you>\projects"` — **Pass:** scans
without error; note the speed. Remember the vhdx caveat: reclaiming
inside WSL2/Docker doesn't shrink the host virtual disk.

## 7. Plan + report end-to-end

```powershell
& $tid config path
& $tid plan --discover
& $tid report
```

**Pass:** plan shows the "DRY RUN, nothing deleted" banner; on Windows
expect **zero or few REMOVE actions** — the process check is
deliberately Unknown on Windows (no supported API for another
process's cwd), so filesystem REMOVE verdicts downgrade to
NEEDS-DECISION with that reason shown, ideally naming agent/dev
processes detected running. That is the designed safe behaviour, not
a bug — but confirm the reason text reads clearly. Report shows the
scan you just recorded. 📋 Paste plan + report output.

## 8. GUI: build, launch, screenshot

```powershell
cd app
npm install
npx tauri icon src-tauri/icons/icon.svg
npm run tauri dev
```

First build compiles the Tauri shell (several minutes). **Pass:** the
Tidyard window opens (dark, rose accent), Dashboard loads, **Scan**
runs with progress and fills Dashboard/Items/Plan with numbers that
match `tidyard plan --discover` from step 7, free-space header shows
your drive's real free space, Settings shows your config, Doctor
panel matches step 2. 📋 **Screenshot of the Dashboard after a scan**
+ any console/build errors in full. This is the first time the shell
has ever compiled or launched — build errors here are expected
possibilities, not failures of the exercise.

## 9. Installer bundle

```powershell
npm run tauri build
```

**Pass:** produces an installer under
`app\src-tauri\target\release\bundle\` (MSI and/or NSIS `.exe`).
Install it, launch Tidyard from the Start menu, run one scan.
📋 Report installer filename/size, whether install + first run worked,
and any SmartScreen/WebView2 prompts you hit. (Unsigned installer ⇒
SmartScreen warning is expected in v0.1; note it, don't fight it.)

---

## Known caveats going in (not bugs if you see them)

- **No filesystem REMOVE on Windows yet** — process check Unknown by
  design (step 7). Docker/worktree verdicts are unaffected. Enabling
  REMOVE needs a completeness proof for process cwd — a safety-rule
  change, decided separately with evidence from this run.
- **Allocated size** = `GetCompressedFileSizeW` rounded up to cluster
  size; tiny MFT-resident files may differ from Explorer by a cluster.
- **Docker pipe timeout** leaks one blocked thread per wedged call
  (bounded, documented in code); CLI exits anyway.
- **Unsigned installer** ⇒ SmartScreen prompt.
- **vhdx**: deleting inside Docker/WSL2 doesn't shrink the host disk
  image; guided compaction is v0.2.

## What happens with your results

Each 📋 output gets checked against the pass criteria; discrepancies
become fixes (with tests) or documented explanations, then Phase 7
closes and Phase 8 (CI matrix incl. Windows + v0.1.0 release) starts.
Publishing the release still needs your explicit go.
