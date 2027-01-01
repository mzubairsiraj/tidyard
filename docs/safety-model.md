# Tidyard safety model — what "safe to reclaim" means

Tidyard's whole promise: **it only ever cleans what it can prove
safe, it proves it again immediately before acting, and filesystem
cleaning is reversible for a put-back window (default 14 days).**
Scanning is read-only; cleaning is dry-run by default; there is no
force mode anywhere. In plain words:

- **Will clean (only with your approval):** proven-safe build
  leftovers and caches into quarantine (put-back-able); separately
  ticked, clearly-labelled irreversible Docker objects (dangling
  images, stopped containers, proven-anonymous volumes, unused
  unshared build cache) and finished extra project copies (branch
  kept).
- **Will never delete:** named Docker volumes, `.env`/password/key
  files, unpushed/unmerged/dirty work, AI agent history, the shared
  pnpm store in a batch, and anything whose proof is unknown or
  weakened at execution time (skipped and reported instead).

Every item gets one of three verdicts, always with reasons and
evidence you can inspect:

- **REMOVE** ("Safe to clean") — every required proof passed. Puts
  the item in the dry-run plan (`tidyard plan`) and, with your
  approval, in a clean batch that re-proves it before acting.
- **NEEDS-DECISION** — a human must decide. Something is unknown, or the
  item has value a size number can't judge (agent transcripts, named
  Docker volumes, ignored `.env` files).
- **KEEP-ACTIVE** — in use, too recent, dirty, unpushed, or otherwise
  risky to touch.

**Unknown is never safe.** If a check fails, can't run, or returns
"don't know", the verdict can never be REMOVE.

## Rules by category

| Item | REMOVE only when… | Otherwise |
|---|---|---|
| Git worktree | Not the main worktree, not locked/bare, working tree clean (no staged/unstaged/untracked), branch merged into the default branch **and** fully pushed (zero commits missing from remote-tracking branches), no ignored files except regenerable build dirs, size measured, every check succeeded | Dirty or unpushed+unmerged ⇒ KEEP-ACTIVE. Merged-but-unpushed, pushed-but-unmerged, ignored files (`.env`, keys — flagged by name, contents never read), no remote, or any failed check ⇒ NEEDS-DECISION |
| `node_modules`, `target`, `.venv`, `.next`, `dist`/`build`, Python caches | Owning *linked* worktree is itself REMOVE (proven clean+merged+pushed), **or** the owning *main* worktree is proven clean with no ignored files of value and the dir is older than `min_age_days` (default 30) with no process inside, **or** no owner and older than `min_age_days` with no process inside | Dirty owner ⇒ KEEP-ACTIVE (an agent may be mid-build). Owner with ignored files of value, or NEEDS-DECISION/unknown owner ⇒ NEEDS-DECISION. Recent (main/no owner) ⇒ KEEP-ACTIVE. Unknown age/process ⇒ NEEDS-DECISION. The main worktree itself is never a candidate |
| Package caches (npm/pnpm/uv/cargo/Playwright) | Older than `min_age_days`, no process inside | Recent ⇒ KEEP-ACTIVE. Unknown age ⇒ NEEDS-DECISION. Size never overrides safety |
| Local CI (`act`) cache/artifacts | Older than `min_age_days`, no process inside | Recent ⇒ KEEP-ACTIVE. Unknown ⇒ NEEDS-DECISION |
| Agent state / transcripts (Claude, Codex, Cursor, …) | **Never in v0.1**, regardless of age | Always NEEDS-DECISION (KEEP-ACTIVE if a process is inside). Old + large is flagged for manual review |
| Docker image | Dangling (no tag **and** no `RepoDigests` reference) and container count proven 0, unique bytes counted (shared layers excluded) | In use ⇒ KEEP-ACTIVE. Tagged- or digest-referenced-but-unused, or container usage unknown ⇒ NEEDS-DECISION |
| Docker container | Stopped | Running ⇒ KEEP-ACTIVE |
| Docker volume | Proven anonymous (`com.docker.volume.anonymous` label **and** lowercase 64-hex name) **and** ref count proven 0 only | **Named/unlabelled volumes are never auto-remove candidates** — a stopped database looks exactly like free space until you delete it; hand-named hex and pre-23 unlabelled volumes look anonymous by shape alone. NEEDS-DECISION always |
| Docker build cache | `InUse` proven false **and** `Shared` proven false per the daemon (Shared = also referenced by image layers; prune frees nothing while they exist — matches `docker system df` reclaimable); pruned one approved record per id-filtered call, never `all` | In use ⇒ KEEP-ACTIVE. Unused but Shared, or either field unreported ⇒ NEEDS-DECISION, never planned as reclaim |
| `.git` directory | Never directly | KEEP-ACTIVE — removal happens via the worktree action |
| Everything else (project files) | Never | NEEDS-DECISION |

## Universal guards

- **Process inside:** if a running process's working directory is inside
  an item, it is KEEP-ACTIVE — an agent may be mid-session there.
- **Process check unavailable or partial:** filesystem items can
  never be REMOVE; they are downgraded to NEEDS-DECISION. A partial
  snapshot (some processes could not be inspected) can prove a
  process *is* inside, never that none is.
- **No fetch, ever, in read-only mode:** "pushed" means "present on
  remote-tracking branches as of your last fetch". Stale state makes
  Tidyard *more* conservative (false KEEP), with one exception:
  commits force-pushed away upstream can still look pushed locally.
  That is why v0.2 execution must re-check proof immediately before
  acting, and why squash/rebase merges (which look unmerged) only ever
  cause false KEEPs, never false REMOVEs.
- **Estimates are labelled estimates:** reclaimable bytes are allocated
  bytes (Docker: unique bytes). Hardlinks, shared layers, copy-on-write
  clones and VM virtual-disk high-water marks (WSL2/Docker Desktop
  `.vhdx` does not shrink when you delete inside it) mean actual freed
  space can differ.
- **Secrets:** `.env`/key files are flagged by name only. Contents are
  never read. Transcript contents are never read. Nothing leaves the
  machine; there is no telemetry.
- **Recent activity (Phase 7, D7):** newest file inside an item, or a
  matched agent session for its project (Claude/Cursor encoded
  session folders, Aider in-project history — names/mtimes only),
  changed < 60 minutes ago is shown as evidence. By default
  (`recent_activity_blocks_remove = false`) it changes no verdict.
  When the user turns it on, recent activity downgrades Safe to
  clean to Check first in classification and at execution re-proof.
  It never upgrades anything, and no recent activity never proves
  an item is inactive. Codex/Copilot session files do not name the
  project, so their activity is a global note only and never
  downgrades a specific item. On Windows, a positive-only lock
  probe at execution (a file proven open in another app) skips the
  item; finding no locked file proves nothing, and the Windows
  process check stays Unknown.

## The dry-run plan

`tidyard plan` lists REMOVE items as ordered actions — safest first
(caches → build dirs → Docker cache/objects → worktrees last), largest
first within each group — with the exact command or Docker Engine API
call that *would* run in v0.2. Filesystem actions are **quarantine
moves with a manifest and restore window, never `rm -rf`**. A REMOVE
worktree action covers its constituent directories, so estimated bytes
are never double-counted. NEEDS-DECISION and KEEP-ACTIVE items are
summarised but never planned.

## Execution rules (v0.2, implemented Phases 1–5)

Re-run every proof immediately before execution (weakened proof ⇒
skip + plain report, batch continues), quarantine before purge for
everything on the filesystem, audit-log every action including
skips, approval per batch with dry-run default, irreversible
(Docker/worktree) items separately consented, kill switch
(`reclaim_enabled = false` / `TIDYARD_NO_CLEAN=1`) refuses every
mutating entry point, and never `--force` a worktree removal, never
Docker `force`, never a named volume. Design/gate evidence:
`docs/v0.2/phase-1..5-*`; full mutating-path inventory:
`docs/v0.2/phase-10-gate.md`.

## Scheduled checks and automatic cleaning (v0.2 Phase 6, D3)

A scheduled check (`tidyard check --scheduled`, registered explicitly
with `tidyard schedule install --yes`) scans, records history, judges
the reclaimable threshold and free-space floor, deletes for good any
quarantined items whose put-back window already expired
(audit-logged), and notifies in plain words. The notification only
opens review — nothing is ever cleaned from a notification.

Automatic cleaning is **off by default** (`auto_clean_enabled =
false`): a scheduled check then moves nothing new into quarantine.
Expiry housekeeping is separate and still applies: cleaned items
whose put-back window already ended are deleted for good (with a
notification), even with automatic cleaning off, unless the kill
switch is on. If the user
explicitly turns it on, a scheduled check — never a manual one —
moves only Safe-to-clean **filesystem** items into quarantine, each
re-proven immediately before it moves, with the usual put-back
window, a notification after every run, and full audit logging.
Docker items, worktrees, Check-first items, agent history and the
shared pnpm store have no auto-clean path. The kill switch
(`reclaim_enabled = false` / `TIDYARD_NO_CLEAN`) disables both
auto-clean and expiry purge.

- **Guided vhdx compaction (Phase 8):** Docker/WSL2 disk files do
  not shrink when you clean inside them. Tidyard detects them
  read-only, explains plainly, and runs preflight checks (Docker/
  WSL running — positive-only process names, unknown never
  reported as stopped; free space; clean-inside-first and backup
  warnings). Tidyard **never compacts, never elevates, and never
  closes Docker/WSL**. On explicit double consent
  (`tidyard vhdx compact --yes --admin-understood`, or the Settings
  tick + button; either alone refused; kill switch refuses) it
  writes a PowerShell script — audit-logged, never overwriting an
  existing file — that the user reads and runs themselves as
  administrator. The script (UTF-8 with BOM, so Windows
  PowerShell reads non-ASCII paths correctly; SHA-256 printed
  and audit-logged with the exact file set for `Get-FileHash`
  verification; a partial write is removed, never left to run)
  refuses unless the shell is already administrator (no
  self-elevation) and Docker Desktop is quit (never killed;
  `com.docker.service` alone is information only), runs
  `wsl --shutdown`, re-checks Docker/WSL and each path before
  every file, then compacts with `Optimize-VHD` or `diskpart
  compact vdisk` (commands over stdin — no temp file — with a
  separate always-run detach and success verified by the file
  actually shrinking; non-ASCII paths are detected plainly and
  skip the diskpart fallback rather than being mangled),
  reporting before/after sizes. Detected and script paths are
  absolutised/canonicalised and disclosed (found-through route
  shown when it differs); link/junction (reparse-point)
  ancestors are refused at generation and again inside the
  script. The Settings tick is reset by every check/attempt
  and generation refuses if the file set changed since the
  tick. Paths with quotes (including curly/smart quotes, which
  PowerShell treats as delimiters) or control characters are
  refused for scripting; apostrophes are escaped and the run
  command is single-quoted. How much space
  compaction returns is unknown until it runs and is never
  promised. Design: `docs/v0.2/phase-8-design.md`.
- **Tray, sign-in start, and update check (Phase 9, D8):** the
  tray icon is a status window, not a daemon — it shows the last
  recorded check and the scheduled-check state (unknown is
  reported as "could not tell", never as off), and offers Open /
  Check my disk / Cleaned items / Quit. It never scans, cleans,
  or polls on a timer, and reading its status mutates nothing
  (no executor open; the history DB is opened strictly
  read-only — never created, migrated, or WAL-switched — and a
  registered-but-disabled scheduled check is never shown as
  "on"). Closing the window
  quits Tidyard unless the user opted into close-to-tray
  (`close_to_tray`, default off), which itself only takes effect
  while the tray icon is shown (`show_tray_icon`, default on)
  *and actually available* — if tray creation/showing failed,
  closing quits instead of hiding —
  Tidyard can never be hidden with no way back; relaunching also
  focuses the running window (single instance). Starting at
  sign-in is opt-in (`start_at_login`, default off), per-user
  only (HKCU `Run` key / LaunchAgent / XDG autostart, never
  administrator), dry-run-first from the CLI, and only opens the
  window; registration files are written atomically and a
  symlinked registration path/directory is refused, never
  followed. Saving Settings re-applies the registration
  whenever it disagrees with config, so retrying after a failed
  apply really retries. The update check is manual only:
  Settings button or
  `tidyard update-check` makes one unauthenticated request to
  the GitHub Releases API (via system `curl` — the System32
  copy on Windows — https only, `--globoff`, no
  cookies, no redirects, timeouts, size cap; a release link is
  trusted only under the project's releases path with a plain
  path charset) and answers
  plainly. Tidyard **never checks for updates in the
  background, never downloads anything, and never installs or
  replaces itself**; the signed updater stays deferred until
  releases are signed. Design: `docs/v0.2/phase-9-design.md`.
