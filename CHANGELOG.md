# Changelog

All notable changes to Tidyard. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions start at the
first public release (v0.1.0, Phase 8).

## 0.1.0 — Unreleased (pending Phase A + publish go)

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
