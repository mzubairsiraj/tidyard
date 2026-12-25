# Tidyard — Implementation Plan: Start → First MVP (v0.1)

Status: **Approved by Muhammad 2026-12-25 — autonomous execution, push to GitHub at every phase gate**
Companion: `MVP-ARCHITECTURE.md` (product/architecture decisions, all confirmed)
Repo: `github.com/mzubairsiraj/tidyard` · Local: `~/workspace/tidyard`

How this document works: Muhammad approved this plan on 2026-12-25.
Claude executes it **autonomously, phase by phase**, pushing to GitHub at
every phase gate and reporting with checkable evidence (tests, numbers,
commits). Work only stops for the explicit checkpoints listed in §10.

---

## 1. Definition of the first MVP (v0.1 — "See it, classify it, plan it")

Tidyard v0.1 is done when a developer on Windows can install it, point it at
their dev folders, and within one scan see:

1. **Where the disk went** — totals by category (worktrees, node_modules,
   target, caches, agent state, Docker, act), by project, with apparent vs
   allocated vs estimated-reclaimable bytes shown separately.
2. **What is safe to reclaim** — every item classified
   `REMOVE` / `NEEDS-DECISION` / `KEEP-ACTIVE` with human-readable reasons
   and evidence (merged, pushed, dirty, ignored `.env`, in use, too recent…).
3. **A dry-run reclaim plan** — ordered actions, estimated bytes freed, exact
   commands/API calls that *would* run. **No deletion in v0.1, by design.**

Delivered as: Windows desktop app (Tauri 2 + React/TypeScript) + `tidyard`
CLI sharing one Rust core, Apache-2.0, published on GitHub with a release
build. Deletion/quarantine/policies/scheduling are v0.2 (§9), deliberately
after trust is earned.

### Non-negotiables (apply to every phase)

- Read-only until v0.2: no delete/prune/remove code paths in v0.1.
- Unknown = unsafe: any failed/unknown check ⇒ `NEEDS-DECISION`, never REMOVE.
- Named Docker volumes, `.env`/ignored files, unpushed work: never
  auto-remove candidates, at any version.
- No safety/policy logic in the frontend; GUI and CLI are thin shells.
- Permissive dependencies only (MIT/Apache-2.0/BSD/Unlicense), verified.
- Local-only: no telemetry, no account, paths/transcripts never leave machine.
- Honest numbers: apparent / allocated / reclaimable-estimate always separate.

---

## 2. Where we are today (2026-12-25)

| Phase | Status | Evidence |
|---|---|---|
| Research (problem + libraries) | ✅ Done | Two research pages + reports |
| Decisions (name/stack/OS/license/repo/frontend) | ✅ Done | MVP-ARCHITECTURE.md §9 |
| GitHub repo reserved | ✅ Done | github.com/mzubairsiraj/tidyard, public, Apache-2.0 |
| Spike 1: scan engine | ✅ Done, pushed (`3b0b518`) | 52,808-file tree ~0.2s, totals exact vs du/find, 7 tests |
| Spike 2: Docker read-only accounting | ✅ Done locally (`2adf879`), **not pushed** | 15 tests, mock-daemon E2E; no live Docker in VM |
| Spike 3: Git worktree safety classifier | 🔄 In progress | Temp-repo scenario tests; read-only git CLI checks |

Known gaps carried forward: Windows allocated-size stubbed to apparent;
Windows Docker named-pipe untested; Docker contexts not read; cargo-deny
configured but never executed; GUI is skeleton only.

---

## 3. Phase plan (each phase = one autonomous work unit)

Every phase follows the same loop (§8): implement → tests → clippy/fmt →
docs update → local commit → gate report to Muhammad. A phase is not
"done" until its acceptance criteria are demonstrated, not just coded.

### Phase 1 — Finish Spike 3: worktree classifier *(in progress)*

- `tidyard worktrees [path] [--json]`: discover worktrees, per-worktree
  evidence (dirty/untracked, ignored + sensitive files by name only, merged,
  pushed, locked, size via Spike-1 scanner, age), verdict + reasons.
- **Acceptance:** scenario tests pass (merged+clean+pushed ⇒ REMOVE; dirty ⇒
  KEEP; unpushed ⇒ not REMOVE; ignored `.env` ⇒ NEEDS-DECISION; main
  worktree never REMOVE; detached/no-remote handled); live run on Tidyard
  repo itself is sane; limitations documented (no fetch ⇒ remote state may
  be stale; squash-merge looks unmerged ⇒ false-KEEP, never false-REMOVE).

### Phase 2 — Unify: item model, discovery, config

The spikes are three separate reports; v0.1 needs one model.

- Core `Item` model: id, category, path/ref, project, agent hint,
  apparent/allocated/reclaimable bytes, verdict, reasons[], evidence[],
  last-used. Scan/Docker/worktree outputs map into Items.
- Discovery: configured roots + known locations per OS (agent folders:
  Claude/Codex/Cursor; package caches: npm/pnpm/uv/cargo; Playwright;
  act cache; Docker via Spike 2). Windows paths first-class
  (`%USERPROFILE%`, `%LOCALAPPDATA%`, WSL2/Docker Desktop locations noted).
- Config: TOML at OS config dir (`tidyard config show|path`), roots,
  category toggles, minimum-age policy, versioned schema, sane defaults
  with zero config required.
- Stay-on-device scan option; process check (cwd inside item ⇒ KEEP-ACTIVE)
  via `sysinfo` or OS APIs — verify license/size before adding.
- **Acceptance:** one `tidyard scan` over a fixture "dev yard" (multiple
  fake projects + agent folders + caches) produces a single Item list with
  correct category totals; config round-trips; defaults work with no config.

### Phase 3 — Classifier for all categories + dry-run plan

- Extend Spike-3 rules to every category: caches (age/size policy),
  node_modules/target (owner project state: if project worktree is
  KEEP-ACTIVE, its build dirs inherit caution), agent state/transcripts
  (age-based, NEEDS-DECISION default), Docker items (Spike-2 labels),
  act artifacts.
- Planner: from classified Items, build ordered dry-run plan: actions
  (exact command/API call that would run in v0.2), estimated bytes,
  grouped by safety. `tidyard plan [--json]`.
- Property test: classifier never returns REMOVE when any KEEP signal or
  unknown check is present (fuzz/randomized signal combinations).
- **Acceptance:** fixture yard plan matches expected verdicts/actions/bytes;
  property test passes; plan output reviewed for "would I trust this list?"

### Phase 4 — History (SQLite) + report command

- `rusqlite` (bundled) schema from architecture doc: scans, items, plans
  (audit/quarantine tables created, used in v0.2). Scan snapshot persisted;
  diff vs previous scan ("grew 12 GB since yesterday, mostly worktrees").
- `tidyard report [--by category|project|agent] [--json]`, exit codes
  (0 ok, 1 error, 2 reclaimable-over-budget for CI/agent use).
- **Acceptance:** two scans of a changing fixture show correct diff;
  DB migration from empty works; report numbers identical to scan JSON.

### Phase 5 — CLI v0.1 complete + hardening

- Commands final: `scan`, `docker`, `worktrees`, `report`, `plan`,
  `config show|path`, `--json` everywhere, `--help` quality pass.
- Error UX: Docker unreachable, not-a-repo, permission errors, missing
  roots — clear messages, correct exit codes, no panics (fuzz-ish inputs).
- Performance pass on a large synthetic tree (≥500k files if VM allows):
  record time/memory; fix pathological cases (per-dir path maps).
- **Acceptance:** CLI checklist in docs all green; benchmark recorded;
  `cargo test` + clippy `-D warnings` + fmt clean.

### Phase 6 — GUI v0.1 (Tauri 2 + React/TypeScript)

- Real Tauri app in `app/`: src-tauri commands wrapping tidyard-core
  (capability-scoped IPC, named commands only), React+TS+Vite frontend.
- Screens: Dashboard (free space, totals, growth, category bars),
  Items (TanStack virtualized table, filter/sort/search, verdict badges),
  Item detail (evidence/proof panel), Plan (dry-run actions + estimate),
  Settings (roots, toggles, min-age). Rose accent `#F43F5E` (Muhammad's
  preference), dark-first design.
- Long scans run off UI thread with progress events; cancel support.
- **Acceptance:** GUI numbers identical to CLI for the same fixture scan;
  app builds and launches on Linux VM (WebView) — Windows build in Phase 7;
  screenshot evidence in gate report.

### Phase 7 — Windows validation *(checkpoint: needs Muhammad's machine)*

The product is Windows-first; this phase cannot be faked from the VM.

- Implement Windows allocated size (`GetCompressedFileSizeW`) + file-id
  hardlink dedup; verify against Explorer/`dir` on NTFS fixture.
- Docker Desktop named-pipe live test: `tidyard docker` vs
  `docker system df -v` on Muhammad's machine; fix discrepancies.
- WSL2 paths: scan a WSL2-hosted projects folder; document vhdx caveat
  in-app (reclaiming inside Docker/WSL2 doesn't shrink the virtual disk).
- Tauri Windows build (MSI/NSIS via bundler), WebView2 check, install +
  first-run test.
- **Acceptance:** checklist run on real Windows with results recorded;
  any number that differs from Windows/Docker's own tools is explained
  in docs or fixed. **Muhammad runs the provided commands / installer
  and shares output** — Muse prepares exact steps in advance.

### Phase 8 — CI, license gate, release v0.1.0

- GitHub Actions: fmt/clippy/test matrix (Windows/macOS/Linux),
  cargo-deny license gate actually executed, Docker fixture tests offline.
- README final: screenshots, install, CLI reference, safety model,
  roadmap (v0.2), contributing guide, issue templates.
- Reserve crates.io `tidyard` name if publishing core/CLI crates
  (decision at gate); npm name only if a JS package ever ships.
- Tag `v0.1.0`, GitHub Release with Windows installer + CLI binaries,
  release notes with honest limitations.
- **Acceptance:** CI green on all three OSes; release artifacts downloadable
  and installable; **publishing the release needs Muhammad's explicit go**
  (checkpoint, §10).

---

## 4. Architecture as it will exist at v0.1

```
crates/tidyard-core/   scanner · docker · git · discovery · classifier
                       planner · config · history (SQLite) · item model
crates/tidyard-cli/    clap binary `tidyard` (thin)
app/                   Tauri 2 shell (src-tauri) + React/TS frontend (thin)
docs/                  spike results, safety model, CLI reference
```

Rules: core has no GUI/CLI deps; adapters additive behind the Item model;
all future destructive ops go through one Executor interface (v0.2),
dry-run by default; frontend calls named core commands only.

## 5. Testing strategy (every phase)

- Fixture trees/repos with known bytes and states; snapshot assertions
  where output shape matters.
- Mock Docker daemon (exists) + recorded fixtures; live Docker only in
  Phase 7 (Muhammad's machine) and optionally CI service containers.
- Classifier property test (Phase 3) is a permanent gate.
- Benchmarks recorded per phase in docs; regressions explained, not hidden.
- `cargo test --workspace`, clippy `-D warnings`, `cargo fmt --check`
  must pass before any commit is reported as a phase gate.

## 6. Documentation deliverables

- Per-phase: `docs/spike-N-…` or phase note with results + caveats.
- `docs/safety-model.md`: classifier rules in plain language (user trust).
- README: what/why/install/CLI/safety/roadmap; screenshots at Phase 6+.
- CHANGELOG from v0.1.0.

## 7. Risks specific to this plan

| Risk | Mitigation in plan |
|---|---|
| Windows behaviour differs (allocated size, pipes, paths) | Phase 7 dedicated; nothing called "done" for Windows before it |
| Squash-merged branches look unmerged | False-KEEP only; documented; revisit with patch-id check in v0.2 |
| Remote state stale (no fetch in read-only mode) | Evidence labelled with last-fetch caveat; optional explicit fetch later |
| GUI scope creep delays MVP | 5 screens max; CLI is the reference implementation |
| Reclaimable estimates mislead | Always labelled estimate; per-category caveats in UI |
| Solo-maintainer bandwidth | Phase gates keep main always releasable; no half-merged features |

## 8. Autonomous execution workflow (after Muhammad approves)

For each phase, Muse will, without waiting for per-step approval:

1. **Implement** the phase scope in `~/workspace/tidyard`, following the
   non-negotiables (§1). New dependencies: permissive license verified via
   `cargo metadata` before adoption; heavy trees rejected with reasoning
   (as bollard was).
2. **Verify**: full test suite + clippy + fmt; fixture/live checks per
   phase acceptance; benchmark where relevant.
3. **Document**: phase results doc + README status update.
4. **Commit locally** with a clear message. **Push to GitHub at each phase
   gate** if Muhammad approves push-per-phase in §10; otherwise batch.
5. **Gate report** to Muhammad: what was built, evidence (test counts,
   numbers, screenshots), caveats/unverified items, commit hash, next
   phase. Short and scannable first, depth behind it.
6. Continue to the next phase automatically unless a checkpoint (§10)
   or a genuine blocker (missing access, ambiguous product decision,
   failing acceptance that needs a scope call) is hit.

Blockers are reported with options, not silently worked around. Scope
changes discovered mid-phase are proposed, not adopted unilaterally.

## 9. After MVP: v0.2 outline (not part of this approval)

Quarantine move/manifest/restore/purge · Docker prune via API (never named
volumes) · worktree removal via `git worktree remove` (never `--force`
default) · byte budgets + policies · OS-scheduler automation + low-disk
trigger + notifications · guided WSL2/Docker Desktop vhdx compaction ·
tray app. Each destructive feature gets its own proof spike + explicit
approval before it can execute.

## 10. Checkpoints — where Muse stops and asks Muhammad

1. **This plan's approval** (now): scope, phase order, autonomy rules.
2. **Push policy**: push at every phase gate, or batch pushes on request?
3. **Phase 7**: Muhammad runs Windows validation steps / installer.
4. **Phase 8**: explicit go before publishing v0.1.0 release and before
   reserving crates.io name.
5. Any **scope change**, new paid service, account creation, or
   destructive-feature work (v0.2) — always asked first.
6. Anything that would change safety rules (§1 non-negotiables).

Everything else — implementation details, dependency choices within the
license rule, test design, docs, commits — Muse decides autonomously
and reports at gates.

---

*Next action: Muhammad approves (or edits) this plan → Muse finishes
Phase 1 (Spike 3 report), pushes Spikes 2+3 if push-per-phase approved,
and proceeds through Phases 2–8 autonomously with gate reports.*
