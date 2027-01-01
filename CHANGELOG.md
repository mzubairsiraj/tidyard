# Changelog

All notable changes to Tidyard. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/). 0.2.0 is the first
public release; 0.1.0 was a release candidate that was never published
separately (its work ships inside 0.2.0).

## 0.2.0 — Unreleased (release candidate; pending Windows validation + publish go)

Safe cleaning release: quarantine with a 14-day put-back window,
filesystem/Docker/worktree reclaim with proof re-checked immediately
before acting, plain-language approval UX, budgets + scheduled checks
+ low-disk alerts (automatic cleaning off by default), agent-active
signals, guided vhdx compaction, tray + manual update check, and
Phase 10 hardening (version 0.2.0 everywhere, security audit of every
mutating path — no force mode anywhere — seeded fuzz tests for
corrupt manifests/clock skew/missing store, merged Windows validation
pack). Per-phase detail below; design/gate docs in `docs/v0.2/`.
Not tagged or published: merged Windows validation on the
maintainer's machine and his explicit go come first — see
`docs/release-checklist.md` and draft notes in
`docs/release-notes-v0.2.0.md`.

### Added
- Phase 9 tray / background presence + update decision (D8,
  plan's proposed defaults, flagged for review): minimal tray
  icon while Tidyard runs (last-check + scheduled-check status
  lines, Open / Check my disk / Cleaned items / Quit; left-click
  opens; never scans/cleans/polls on its own; status read is
  strictly read-only), close-to-tray opt-in default OFF (only
  effective while the tray icon is shown, so Tidyard is never
  stranded hidden), single-instance (relaunch focuses the
  running window; official `tauri-plugin-single-instance`,
  Apache-2.0 OR MIT), start-at-sign-in opt-in default OFF
  (per-user HKCU Run key / LaunchAgent / XDG autostart, never
  administrator; Settings toggle + `tidyard autostart
  status|on|off`, dry-run by default), and a manual-only update
  check (Settings button / `tidyard update-check [--json]`): one
  unauthenticated GitHub Releases API request via system curl
  (https only, no cookies/redirects, timeouts, size cap), plain
  up-to-date / update-available / no-release-yet answer, never
  background, never downloads or installs. Signed auto-update
  deferred until releases are signed. Review-hardened:
  close-to-tray gated on the tray actually being available,
  scheduled-check line honours registered-but-disabled,
  autostart files written atomically with symlinks refused
  (desktop `Exec` `%` escaped as `%%`), Settings save retries
  a mismatched registration, release-link charset pinned, curl
  `--globoff`/`--` with the System32 binary on Windows, and
  tray status reads SQLite strictly read-only (no
  create/migrate/WAL sidecars). Tray/close/single-instance
  and HKCU registration are Windows-validation items; the shell
  type-checks for windows-gnu headlessly. Design:
  `docs/v0.2/phase-9-design.md`.
- Phase 8 guided vhdx compaction: `tidyard vhdx` detects Docker
  Desktop / WSL2 disk files in the known Windows locations
  (current + legacy Docker layouts, Store distros, `wsl\` distros;
  `--root` for moved data folders), shows sizes with a plain
  explanation and preflight checks (Docker/WSL running, free
  space, clean-inside-first, backup). `tidyard vhdx compact` is a
  dry run by default showing the exact steps and script; with both
  `--yes` and `--admin-understood` it writes an audit-logged
  PowerShell script the user reads and runs themselves as
  administrator (`wsl --shutdown`, then `Optimize-VHD` or
  `diskpart compact vdisk`). Tidyard never compacts, never
  elevates, and never closes Docker/WSL. Settings card with the
  same flow; demo data labelled. Review-hardened: smart/curly
  quotes refused for scripting, UTF-8-BOM script, diskpart over
  stdin (no temp file) with separate always-detach and
  size-verified success, canonical disclosed paths with
  reparse-ancestor refusal at generation and in the script,
  prepared files + script SHA-256 printed/rendered and
  audit-logged, tick reset + file-set-change refusal,
  `com.docker.service` information-only with per-file
  Docker/WSL re-checks, partial-script cleanup. Live Windows
  compaction unverified until Muhammad runs it. Design:
  `docs/v0.2/phase-8-design.md`.
- Phase 7 agent-active signals: session-file activity for
  Claude/Codex/Cursor/Copilot/Aider from known locations
  (filenames/mtimes only, contents never read; matched to a
  project only where the folder name encodes it or Aider history
  sits in the project, otherwise a global note), per-item
  newest-file mtime, the D7 flag `recent_activity_blocks_remove`
  (default OFF = evidence only; on = recent activity < 60m
  downgrades Safe to clean to Check first in the classifier and
  at executor/worktree re-proof, never bypassed by D5), a
  Windows positive-only lock probe at execution (proven-open
  file skips the item; absence proves nothing; runtime
  unverified until Windows validation), Settings toggle and
  plain-language reasons/evidence. Design:
  `docs/v0.2/phase-7-design.md`.
- Phases 1–5: quarantine engine (manifests, restore byte-identical,
  expiry purge, DB rebuild from manifests), filesystem reclaim into
  quarantine with execution re-proof and kill switch, Docker reclaim
  via Engine API (id-filtered build-cache prune; DELETE dangling
  images/stopped containers/proven-anonymous volumes only; named
  volumes have no code path; never force), worktree removal via git
  (never --force, branch kept, ignored-file guard absolute), and the
  plain-language approval UX (Safe pre-ticked, Check-first unticked,
  irreversible Docker/worktree groups separately consented, Cleaned
  items + history screens). Designs/gates: `docs/v0.2/phase-1..5-*`.
- Phase 6 budgets/scheduled/low-disk: `tidyard check [--scheduled]`
  (scan + plan + history, reclaimable-threshold and free-space-floor
  evaluation, exit 0/1/2, plain notification that only opens
  review), `tidyard schedule install|uninstall|status` for Windows
  Task Scheduler / macOS launchd / Linux systemd user timer or cron
  (dry-run by default, `--yes` registers), scheduled expiry purge
  housekeeping with audit, and the D3 auto-clean policy — default
  OFF; when explicitly enabled, scheduled checks move only
  Safe-to-clean filesystem items into quarantine (never Docker,
  worktrees or Check-first) and notify after every run. Settings UI
  for floors/cadence/notifications/auto-clean; GUI schedule
  registration deferred to packaging (CLI registers for now).
  Windows/macOS scheduler + notification runtime unverified until
  OS validation. Design: `docs/v0.2/phase-6-design.md`.
- Phase 6 review fixes (H1–H2, M1–M4, L1–L3): control-character /
  schtasks-quote path refusal, systemd `$$` escaping, no embedded
  `--config` for a missing default config, missing-exe refusal,
  expiry-deletion disclosure everywhere the schedule is offered
  plus notify-on-purge, partial-failure exit 1 for discovery /
  history / purge problems, purge/auto-clean failure
  notifications, malformed-crontab refusal with no write,
  install/uninstall rollback with surfaced failures, honest
  status active parsing, absolute System32 programs, command
  timeouts, and exact auto-clean candidate counting.

## 0.1.0 — Never published separately (ships inside 0.2.0)

Release candidate prepared 2026-12-26 (Phase 8, local edition);
Windows core validation passed on the maintainer's machine
2026-12-29; plain-language UI round 3 accepted 2027-01-01.
Not tagged or published: Phase A (native window + installer check +
scan re-measure on Windows) and the maintainer's explicit go come
first — see `docs/release-checklist.md` and draft notes in
`docs/release-notes-v0.1.0.md`.

### Added
- UI round 3 (accepted 2027-01-01): plain-language redesign for
  non-technical AI-agent users — "Safe to clean / Check first /
  In use — keep", one big answer on the home screen, plain names and
  reasons, technical details behind a toggle (default off), GB in
  simple view. Rounds 1-2 (generic dashboard, plot map) were
  reviewed and rejected; see `docs/ui-redesign.md`.
- Phase C findings fixes: Windows scan performance (allocated size
  by arithmetic for ordinary files, fewer per-file opens/allocs),
  Docker build-cache reclaimable aligned with `docker system df`
  (shared records excluded, labelled Check first), agent-activity
  evidence on worktrees (evidence only, verdicts unchanged).
- Windows validation (2026-12-29): steps 1-7 passed on a real
  Windows machine — 68 tests, doctor, Docker Desktop pipe/context,
  allocated/hardlink math exact, real projects + worktrees + plan.
- Phase 8 (local edition): `scripts/ci-local.sh` / `.ps1` full local
  gate, cargo-deny license gate executed, manual-only GitHub Actions
  workflow (minutes exhausted), release checklist, CONTRIBUTING,
  issue templates.
- Phase 7 prep: Windows allocated size/hardlink dedup/free-space FFI
  (zero new deps), Docker context resolution + named-pipe timeout,
  Windows validation pack. Process check stays Unknown on Windows by
  design (no supported cwd API) — REMOVE downgrades, never false-safe.
- Phase 6: Tauri 2 + React/TypeScript GUI (dashboard, virtualized
  items with proof panel, dry-run plan, settings); GUI/CLI parity
  test-proven.
- Phase 5: `tidyard doctor` read-only diagnostics (git, Docker,
  config, history data dir, roots) with `--json`; `--json` on
  `config path`; help examples + exit-code documentation;
  `docs/cli-reference.md`; history retention
  (`history_retention`, default 100 scans).
- Phase 4: SQLite scan history, scan diffs, `tidyard report`
  (by category/project/agent), reclaimable-budget exit code 2.
- Phase 3: safety classifier for all categories (property-tested:
  REMOVE requires full proof), dry-run reclaim plan (`tidyard plan`),
  plain-language `docs/safety-model.md`.
- Phase 2: unified item model, discovery of configured roots + known
  agent/cache/act locations, TOML config, stay-on-device scanning,
  running-process check.
- Spike 3: Git worktree safety classification (`tidyard worktrees`) —
  REMOVE only when clean + merged + fully pushed + no ignored files
  of value; never fetches.
- Spike 2: Docker read-only accounting (`tidyard docker`) via the
  Engine API; named volumes never counted reclaimable.
- Spike 1: parallel scan engine with category accounting,
  apparent vs allocated bytes, hardlink dedup.

### Fixed
- Phase 5 hardening: absurd `--threads`/`--top` clamped instead of
  hanging/overflowing; usage errors exit 1 (2 reserved for
  over-budget); broken-pipe (`| head`) no longer panics; scan errors
  name the path; implausible config values rejected clearly;
  discovery no longer collects top-files it never displays
  (200k-file benchmark: 3.8s → 0.7s, peak RSS 34 → 12 MiB).

### Safety
- Everything to date is read-only re user data: no deletion, prune or
  removal code exists. Unknown is never REMOVE.
