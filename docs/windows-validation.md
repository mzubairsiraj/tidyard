# Windows validation pack v2 — merged Phase A + v0.2 Phases 1–9

For Muhammad's machine, before publishing v0.2.0. This merges the
deferred Phase A list (native window, installer, scan re-measure)
with every v0.2 phase's live-Windows steps, so you validate **once**.
Supersedes the v0.1 pack (its steps 1–7 already passed 2026-12-29;
still-valid checks are folded in below).

**How to use:** run steps in order in PowerShell, check each
**Pass:** line, paste back outputs marked 📋 (plus any failure in
full). "Step N failed with X" is a perfectly good result.

**Safety rules for this pack:**

- Fixture steps only touch `$HOME\tidyard-fixture` and throwaway
  Docker/git objects created by the step itself. Delete the fixture
  folder afterwards if you want.
- Every cleaning command is run **dry-run first**; only add `--yes`
  where the step says so, and only on fixture/throwaway items.
- Never run `clean --yes` without a root path during validation
  (that would offer real caches). Docker/worktree `--yes` steps use
  objects the step created for exactly this.
- vhdx compaction (step 12) is optional-but-listed: it needs you to
  quit Docker/WSL and run a script as administrator yourself. Skip
  it explicitly rather than silently if you don't want to.

Roughly 60–90 minutes, most of it compiles. Prerequisites: Git,
Rust (MSVC), VS Build Tools 2022 (Desktop C++), Node 20+, WebView2,
Docker Desktop started for steps 6/8.

```powershell
git --version; rustc --version; cargo --version; node --version; npm --version; docker --version
```

**Pass:** all six print versions. 📋

---

## 1. Get the code, run tests (Phase A + all phases)

```powershell
cd $HOME
git clone https://github.com/mzubairsiraj/tidyard.git
cd tidyard
# If validating the local v0.2 branch bundle instead, check it out here.
cargo test --workspace
.\scripts\ci-local.ps1
```

**Pass:** every suite `ok`, 0 failed; local CI summary PASS (note any
SKIP). 📋 final `test result:` lines + CI summary.

## 2. Build CLI, version, doctor

```powershell
cargo build --release -p tidyard-cli
$tid = ".\target\release\tidyard.exe"
& $tid --version
& $tid doctor
& $tid config path
```

**Pass:** `tidyard 0.2.0`; doctor `ok`/`warn`, no `fail` (Docker warn
OK if Desktop not started); config under `%APPDATA%\tidyard`. 📋

## 3. Scan fixture: allocated size + hardlink (Phase A re-measure)

```powershell
$fix = "$HOME\tidyard-fixture"
New-Item -ItemType Directory -Force "$fix\proj\node_modules\pkg" | Out-Null
[IO.File]::WriteAllBytes("$fix\proj\node_modules\pkg\a.bin", (New-Object byte[] 100000))
[IO.File]::WriteAllBytes("$fix\proj\node_modules\pkg\b.bin", (New-Object byte[] 12345))
New-Item -ItemType HardLink -Path "$fix\proj\node_modules\pkg\a-link.bin" -Target "$fix\proj\node_modules\pkg\a.bin" | Out-Null
& $tid scan $fix
Measure-Command { & $tid scan "C:\path\to\your\projects" }
```

**Pass:** apparent ≈ Explorer Size; allocated ≈ Size on disk with the
100 KB hardlinked file counted **once**; real-projects scan finishes
well under 80 s with sane totals. 📋 scan output + timing + Explorer
numbers.

## 4. Plan + check (read-only)

```powershell
& $tid plan $fix
& $tid check $fix
& $tid report
```

**Pass:** plan shows dry-run wording, deletes nothing; on Windows
filesystem items may be Check-first (process check Unknown by
design) with that reason shown plainly; check exits 0/2, cleans
nothing; report shows the recorded scan. 📋

## 5. Clean → quarantine → put back (Phases 1–2, fixture only)

Make the fixture old enough to be offered, then dry-run, clean,
list, restore, and confirm bytes return:

```powershell
(Get-Item "$fix\proj\node_modules").LastWriteTime = (Get-Date).AddDays(-60)
Get-ChildItem -Recurse $fix | ForEach-Object { $_.LastWriteTime = (Get-Date).AddDays(-60) }
& $tid clean $fix
```

**Pass:** dry-run lists what WOULD be cleaned and moves nothing
(fixture still there). 📋 Then, only if the dry-run lists the fixture
`node_modules`:

```powershell
& $tid clean $fix --yes
& $tid quarantine list
& $tid history
```

**Pass:** fixture `node_modules` gone from `$fix`, listed in
quarantine with a put-back-by date ~14 days out, history shows the
clean. Note: same-volume quarantine frees no space yet — wording
must say so, not promise instant GB. 📋 Copy the UID from the list:

```powershell
& $tid quarantine restore <UID>
Test-Path "$fix\proj\node_modules\pkg\a.bin"
```

**Pass:** `True`, file size 100000, quarantine list no longer shows
it, history shows the put-back. 📋

Locked-file check (Phase 7): open a fixture file in an editor (or
hold it open), re-run `clean $fix --yes` — **Pass:** item skipped
with a plain "an app is using this" reason, batch continues, nothing
force-closed. Close it, re-run — cleans. Then restore again. 📋

Kill switch: `$env:TIDYARD_NO_CLEAN=1; & $tid clean $fix --yes` —
**Pass:** plain refusal, nothing moved. `Remove-Item Env:TIDYARD_NO_CLEAN`. 📋

## 6. Docker read-only (Phase A)

```powershell
docker context ls
docker system df
& $tid docker
```

**Pass:** connects via named pipe (endpoint label matches context),
totals match `docker system df` (rounding OK), named volumes are
Check-first and never in reclaimable. 📋 all three outputs.

## 7. Worktree classification (read-only)

```powershell
cd C:\path\to\a\repo\you\use
& $tid worktrees
```

**Pass:** main worktree KEEP; verdicts/reasons match reality
(dirty ⇒ keep, `.env` ⇒ check-first). Nothing deleted. 📋

## 8. Docker reclaim (Phase 3, throwaway objects only)

```powershell
docker volume create tidyard-validation-named
docker volume create
docker run --name tidyard-validation-stopped hello-world
& $tid clean --docker
```

**Pass:** dry-run lists only proven-safe throwaway items (stopped
container, anonymous volume if unreferenced); the **named** volume
`tidyard-validation-named` is never listed as cleanable. 📋 Only
then:

```powershell
& $tid clean --docker --yes --irreversible
docker volume ls
docker ps -a
```

**Pass:** throwaway stopped container/anonymous volume gone; named
volume still present; wording before confirming said these cannot
be put back. Clean up yourself: `docker volume rm tidyard-validation-named`. 📋

## 9. Worktree removal (Phase 4, throwaway repo only)

```powershell
$repo = "$fix\repo"; New-Item -ItemType Directory -Force $repo | Out-Null
cd $repo; git init -b main; git config user.email t@t.t; git config user.name t
"hi" | Out-File a.txt; git add .; git commit -m init
git worktree add "$fix\repo-wt" -b feature
cd "$fix\repo-wt"; "x" | Out-File b.txt; git add .; git commit -m feat
cd $repo; git merge feature --no-edit
git worktree list
& $tid clean $fix --worktrees
```

**Pass:** dry-run offers the extra copy only if merged+pushed proof
passes — with no remote it must say Check-first/not offered (that is
correct safe behaviour; note the wording). If you add a local bare
remote and push, re-run: offered, branch-kept wording shown. Only
then `--yes --irreversible`, and **Pass:** copy gone, `git branch`
still shows `feature`, main repo untouched. 📋

## 10. Scheduled check + alerts (Phase 6)

```powershell
& $tid schedule install
& $tid schedule status
& $tid schedule install --yes
& $tid schedule status
schtasks /query /tn "*tidyard*" /fo LIST
& $tid schedule uninstall --yes
& $tid schedule status
```

**Pass:** install dry-run changes nothing and shows exact
registration; after `--yes`, status + Task Scheduler agree (weekly
default); uninstall removes it; status says off. Wording discloses
that scheduled checks delete quarantined items whose put-back window
ended. Automatic cleaning stays off (check Settings/config). 📋

## 11. Desktop app: native window, tray, autostart, update (Phases 5, 9; Phase A)

```powershell
cd app
npm ci
npx tauri icon src-tauri/icons/icon.svg
npm run tauri dev
```

**Pass:** native window opens with real data (no demo banner),
plain-language home, Check my disk fills Safe/Check/Keep matching
CLI numbers, review-and-clean screen shows reversible/irreversible
split, Cleaned items + history screens work, tray icon appears with
last-check/scheduled lines and Open/Check/Cleaned/Quit, left-click
focuses. 📋 Screenshot after a check + any build errors in full.

Then in Settings: (a) close window → quits (default); turn on
close-to-tray, save, close → hides, tray Open brings it back, Quit
exits; relaunch while hidden → running window reappears (single
instance). (b) Turn tray icon off → icon gone, closing quits.
(c) Start-at-sign-in on + save → `& $tid autostart status` shows
registered; Task Manager → Startup apps lists Tidyard; toggle off →
removed. (d) Check for updates → plain "no release published yet"
(until v0.2.0 publishes); same via `& $tid update-check`, exit 0. 📋

## 12. vhdx guided compaction (Phase 8; optional, explicit)

```powershell
& $tid vhdx
& $tid vhdx compact
```

**Pass:** lists your real Docker/WSL disk files with sizes + plain
explanation; compact dry-run shows exact steps/script and writes
nothing. Only if you choose to go further: quit Docker Desktop/WSL,
`& $tid vhdx compact --yes --admin-understood`, read the generated
script, run it yourself in an administrator PowerShell, note
before/after sizes. Tidyard must never elevate or close Docker for
you. 📋 sizes before/after, or "skipped step 12" explicitly.

## 13. Installer (Phase A)

```powershell
cd app
npm run tauri build
```

**Pass:** MSI/NSIS under `src-tauri\target\release\bundle\`; install,
launch from Start menu, run one check; note SmartScreen/WebView2
behaviour (unsigned ⇒ SmartScreen warning expected). 📋 installer
filename/size + first-run result.

---

## Known caveats going in (not bugs)

- Filesystem Safe downgrades to Check-first on Windows (process
  check Unknown); ticking them yourself for quarantine is the
  designed route.
- Same-volume quarantine frees space only at expiry/Delete now.
- Docker/WSL vhdx does not shrink until compaction (step 12).
- Unsigned installer ⇒ SmartScreen prompt.
- Squash/rebase merges may look unmerged (keep, never false-safe).

## What happens with results

Each 📋 is checked against its Pass line; failures become fixes with
tests, then affected steps re-run. Publishing v0.2.0 still needs
Muhammad's explicit go after this pack passes
(`docs/release-checklist.md`).
