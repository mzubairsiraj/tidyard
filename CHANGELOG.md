# Changelog

All notable changes to Tidyard. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions start at the
first public release (v0.1.0, Phase 8).

## 0.1.0 — Unreleased (pending Windows validation)

Release candidate prepared 2026-12-26 (Phase 8, local edition).
Not tagged or published: Windows validation
(`docs/windows-validation.md`) and the maintainer's explicit go come
first — see `docs/release-checklist.md`.

### Added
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
