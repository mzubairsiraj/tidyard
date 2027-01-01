# v0.2 Phase 8 — Guided vhdx compaction: design note

Status: design written before implementation (2027-01-01), from
Phase 7 `16cc476`, on `feat/v0.2-phase-8-vhdx` (local only; nothing
pushed or published). Plan: `docs/v0.2-plan.md` §4 Phase 8.

## 1. The problem in plain words

Docker Desktop (WSL2 engine) and every WSL2 Linux distribution keep
their data in a virtual disk file (`.vhdx`) on the Windows drive.
Deleting things inside Docker/Linux frees space *inside* that file;
the file itself does not shrink, so Windows still shows the disk as
full. Shrinking ("compacting") the file is a separate, explicit,
administrator step. Tidyard explains and guides it; it never does
it silently, never on a schedule, and never bundled into a clean
batch.

## 2. The hard boundary: Tidyard never elevates, never compacts

The plan allowed "elevation requested explicitly for the compaction
step only". This phase takes the safer branch of that choice:

- **Tidyard never runs compaction itself** — not elevated, not
  unelevated, not "only if already admin". There is no code path in
  core/CLI/app-api/Tauri that spawns `Optimize-VHD`, `diskpart`,
  `wsl --shutdown`, or any elevation prompt (no `runas`, no UAC).
- **Tidyard never kills or stops Docker/WSL.** It verifies and
  reports; the human quits Docker Desktop and runs the shutdown.
- What Tidyard *does* do, on explicit request, is **write a
  PowerShell script file** (`.ps1`) containing the exact steps for
  the detected files, and tell the user to run it themselves from
  an administrator PowerShell. The script is plain text the user
  can read before running; generating it is audit-logged.
- The generated script re-checks everything at run time (it is not
  a blind transcript): it refuses unless the shell is already
  administrator (it never self-elevates), refuses while Docker
  Desktop processes are running (quit from the tray first — killing
  it could corrupt data), runs `wsl --shutdown` itself and waits
  for the WSL VM to stop, then compacts each file with
  `Optimize-VHD` when the Hyper-V module provides it (Pro/Enterprise
  editions) and falls back to `diskpart` (`select vdisk` /
  `attach vdisk readonly` / `compact vdisk` / `detach vdisk`,
  available on every edition), reporting before/after sizes per
  file. A failure on one file is reported plainly and does not stop
  the rest; the script never deletes anything.

Rationale: a script the user reads and runs as admin keeps the
privilege boundary where Windows puts it (the user's own admin
shell), makes every command inspectable before it runs, and keeps
Tidyard's normal paths unelevated forever. If Muhammad later wants
in-app elevation, that is a new safety decision, not a flag flip.

## 3. Detection (read-only)

Known locations, under `%LOCALAPPDATA%` (falling back to
`~/AppData/Local` when the env var is absent), bounded walks,
symlinks never followed, only regular files ending `.vhdx`
(case-insensitive):

| Where | What it is |
|---|---|
| `Docker\wsl\**\*.vhdx` (depth ≤ 3; covers current `disk\docker_data.vhdx` and legacy `data\ext4.vhdx` / `main\ext4.vhdx`) | Docker Desktop's disk |
| `Packages\<package>\LocalState\ext4.vhdx` | A WSL2 distribution (Store install); plain name derived from the package folder |
| `wsl\*.vhdx`, `wsl\<distro>\*.vhdx` | A WSL2 distribution (newer/imported installs) |

`--root <dir>` (repeatable, CLI) / explicit roots (core) replace the
known locations — for a Docker data folder moved to another drive,
and for fixture tests. Explicit roots are walked to depth ≤ 4 with
an entry cap. Each found file reports path, plain label
("Docker's disk file", "Ubuntu (Linux) disk file", …), size, and a
one-line plain explanation. Sizes are file sizes; how much
compaction would actually give back is **unknown until it runs**
(it only returns space already free inside the disk), and copy says
so — no invented reclaimable number.

On non-Windows with no explicit roots the report says plainly that
this only applies on Windows and finds nothing.

## 4. Preflight checks (verify, never fix by force)

Each check is `ok` / `warning` / `blocker` with plain wording:

- **Docker Desktop running** (process-name snapshot, positive-only):
  warning at generation, hard refusal inside the script (see the
  blocker paragraph below). "Quit Docker Desktop from its tray
  icon first — Tidyard will not close it for you." Docker CLI
  (`docker.exe`) alone is also a warning (it does not hold the
  disk).
- **WSL running** (`vmmem`/`vmmemWSL`/`wslhost.exe`/`wsl.exe`):
  warning. Save work in Linux first; the script runs
  `wsl --shutdown` and waits. `wslservice.exe` alone is not flagged
  (it idles on Windows 11 even with no distribution running).
- **Process snapshot unavailable** (non-Windows, or the Windows
  snapshot failed): warning "could not check" — unknown is never
  reported as "nothing is running". The script re-checks at run
  time, so this never becomes a false pass.
- **Free space on the file's drive**: warning when under 1 GiB free
  or unknown. Never a blocker — a nearly-full disk is exactly when
  compaction is wanted, and compaction works in place; the warning
  says to free a little space first if it fails.
- **Backup warning** (always shown): compaction rewrites the disk
  file; if anything matters in Docker/Linux and is not backed up
  or pushed, back it up first. Warning, acknowledged via the
  consent flags below.
- **Clean inside first** (always shown): compaction only returns
  space already free inside the disk; run Tidyard's Docker clean /
  delete inside Linux first, or the file may barely shrink.

Warnings do not refuse script generation, because the script
re-verifies every one of them as a hard refusal at run time and
the human may generate now and run after quitting Docker
(generate → quit → run as admin). Docker-running in particular is
a **warning at generation, hard refusal in the script**. The only
generation blockers are: no vhdx files found,
kill switch on (`reclaim_enabled = false` / `TIDYARD_NO_CLEAN=1`),
missing consent flags, unsafe path (see §5), script file already
exists (never overwrite), and audit log unavailable (no unaudited
script). This is the one deliberate softening vs. a strict
preflight gate, and it is safe because the script is inert text
until the user runs it as admin, where every check is hard.

## 5. Command/script generation and escaping

- Paths embedded in the script are PowerShell **single-quoted
  literals** with `'` doubled (`''`) — the only escape PowerShell
  single-quoted strings have; `$`, backtick, `;`, spaces and
  Unicode are inert inside them.
- A path containing `"` or any control character (incl. newline)
  is refused for script generation: `"` cannot appear in a real
  Windows path and would break the `diskpart` `file="…"` line the
  script generates; control characters have no business in a
  script. The report still lists the file; only generation
  refuses, with a plain reason.
- The diskpart fallback writes its command file from within the
  script to a temp file and deletes it after; the vhdx path reaches
  diskpart only through that generated line, never through shell
  interpolation.
- `--only <path>` restricts generation to one detected file; a
  path that was not detected is refused (Tidyard only scripts
  files it found and sized).
- Script default location: Tidyard's data dir,
  `vhdx-compact-<unix>.ps1`; `--script-out` overrides. Existing
  file ⇒ refuse, never overwrite.

## 6. CLI

- `tidyard vhdx [--json] [--root <dir>…]` — read-only report:
  files, sizes, plain explanation, preflight checklist, exact
  steps. Writes nothing, runs nothing.
- `tidyard vhdx compact [--dry-run] [--yes --admin-understood]
  [--only <path>] [--script-out <path>] [--root <dir>…] [--json]`
  - Default and `--dry-run`: shows the exact steps and commands
    that the script would contain; writes nothing, runs nothing.
  - `--yes` without `--admin-understood`, or vice versa: refused
    (both are required; each alone means consent is incomplete).
    `--dry-run` together with either: refused as contradictory.
  - Both flags: writes the script file, audit-logs it, prints the
    exact admin steps to run it. Still runs nothing itself and
    never elevates.
- Exit codes: 0 ok (including "no vhdx found" report), 1 refusal /
  error, consistent with the rest of the CLI.

## 7. UI

Settings gains a plain card, "Docker / Linux disk file": one
button checks (read-only), then lists each disk file with its size
and the plain explanation, the preflight checklist in plain words,
and — behind an explicit "I understand this needs an administrator
PowerShell and I will run it myself" tick — a button that prepares
the script and shows where it was saved plus the exact steps.
Nothing in the UI runs compaction or elevation. Demo mode shows
labelled demo data for the card. (Home card deferred: Home is
scan-shaped; Settings is where the plan's copy already points —
"see Settings".)

## 8. Audit

Script generation and consent/kill-switch/blocker refusals under
`--yes --admin-understood` are audit-logged (`vhdx-compact-script`,
plain title in History: "Prepared Docker/Linux disk compaction
steps — Tidyard did not run them"). Dry-runs and reports are
read-only and not logged, matching `tidyard plan`. If the audit
log cannot be opened/written, generation refuses — no unaudited
script.

## 9. Tests

- Detection fixtures: Docker current + legacy layouts, Store
  distro, `wsl\` distro, non-vhdx ignored, symlinked dir not
  followed, explicit-root walk, empty/missing roots, sorting.
- Process classification: Docker Desktop/backend blocker-set,
  docker CLI warning-only, WSL VM/host, idle `wslservice` ignored,
  case-insensitivity, unknown snapshot wording.
- Preflight: free-space warning threshold, always-on backup /
  clean-inside warnings, blocker vs warning matrix.
- Script generation: exact commands present (`wsl --shutdown`,
  `Optimize-VHD`, diskpart lines), admin refusal, Docker-running
  refusal, no self-elevation (`runas`/`Start-Process -Verb` absent),
  apostrophe/space/`$`/backtick/semicolon escaping, `"`/newline
  path refusal, `--only` undetected refusal.
- CLI: report human+JSON, dry-run writes nothing, single-flag
  refusals, both-flags writes script + audit row, overwrite
  refusal, kill-switch refusal.
- Frontend build strict; demo card data labelled.

## 10. Unverified until Muhammad's Windows run

Real detection paths/sizes on his machine, process names as
Toolhelp reports them, `Optimize-VHD` availability on his Windows
edition, the script end-to-end (admin check, shutdown wait,
compaction, before/after), and how much space actually returns.
Gate report will carry exact copy-paste validation steps; nothing
is claimed live until he runs them.

## 11. Review fixes (H1–H2, M1–M5, low)

Applied after the first gate, before any Windows run:

- **H1** Smart/curly quotes U+2018–U+201D are refused in any
  scripted path (PowerShell treats them as quote delimiters).
- **H2** The script is UTF-8 with BOM (Windows PowerShell 5.1
  otherwise reads it as ANSI); non-ASCII paths warn at preflight
  and the script plainly detects them and skips the diskpart
  fallback instead of mangling them over stdin.
- **M1** Diskpart commands go over stdin (no predictable temp
  file under an administrator shell), detach always runs as a
  separate diskpart invocation in a `finally`, and diskpart
  success is verified by the file actually shrinking.
- **M2** Detected and script paths are absolutised/canonicalised
  and disclosed (`found_via` when detection reached the file
  through a link/alias); reparse-point ancestors are refused at
  generation and re-checked inside the script per file.
- **M3** Prepared files are printed (CLI) / rendered (Settings);
  the admin tick resets on every check and every attempt; the
  Settings flow pins the shown file set and generation refuses
  if the set changed since the tick.
- **M4** `com.docker.service` is information only (never a
  blocker by itself); the script re-checks Docker/WSL before
  every file, not only once at the start.
- **M5** Audit detail records the exact files and the script
  SHA-256; the hash is printed/rendered for `Get-FileHash`
  verification; a partial/failed write is removed (or plainly
  reported if removal fails), and the written bytes are read
  back and hash-verified before success is claimed.
- **Low** Free-space unknown on any drive warns (never hidden
  behind another drive); top-level and `compact`-level `--root`
  flags merge; the printed run command is single-quoted.
