# Tidyard

**Tidy your dev yard.**

Safe storage management for agentic coding: Docker images and build cache,
local CI (`act`) artifacts, agent worktrees, `node_modules`, Rust `target/`
dirs and package caches fill developer disks — Tidyard accounts for all of
it per category/project/agent and (in later versions) reclaims only what it
can *prove* is safe. No blind `prune --volumes`, no deleting unpushed work.

> **Status: v0.1.0 release candidate — Windows validation pending.** Scan, Docker accounting and
> Git worktree classification feed one item list; every item is
> classified REMOVE / NEEDS-DECISION / KEEP-ACTIVE with reasons and
> evidence, `tidyard plan` shows the ordered dry-run reclaim plan, and
> scan/plan snapshots persist to a local SQLite history DB so
> `tidyard report` can diff against the previous scan. The Tauri +
> React desktop GUI (dashboard, virtualized items table with proof
> panel, plan, settings) shows the same numbers as the CLI — parity is
> test-proven. Windows code paths (allocated size, hardlink dedup,
> Docker named pipe + contexts, GUI free-space) are implemented and
> cross-compiled but have never run on Windows — validation on a real
> Windows machine is still pending, steps in
> [`docs/windows-validation.md`](docs/windows-validation.md). Phase 8
> (local CI, license gate, release preparation) is done; publishing
> waits for that validation plus the maintainer's explicit go — see
> [`docs/release-checklist.md`](docs/release-checklist.md). No release
> is published yet; build from source below.
> Everything is read-only re your data — Tidyard deletes nothing. See
> [`docs/implementation-plan.md`](docs/implementation-plan.md),
> [`docs/safety-model.md`](docs/safety-model.md),
> [`docs/phase-7-prep-results.md`](docs/phase-7-prep-results.md) and
> [`docs/cli-reference.md`](docs/cli-reference.md).

## Architecture

One Rust core, two thin faces — no safety logic in the frontend, ever.

```
crates/
  tidyard-core/   # engine library: parallel scan, accounting, categories
  tidyard-cli/    # clap binary: `tidyard`
  tidyard-app-api/# GUI command layer over core (tested headlessly)
app/              # Tauri 2 GUI shell + React/TypeScript frontend
docs/             # spike results and design notes
```

Stack: Rust core + Tauri 2 (React + TypeScript in the OS webview) + clap CLI.
Windows-first, cross-platform architecture. Apache-2.0, permissive
dependencies only (license gate: `deny.toml`, executed by cargo-deny in local CI).

## Build & run

Requires a stable Rust toolchain (https://rustup.rs).

```sh
cargo build --release -p tidyard-cli
./target/release/tidyard scan ~/projects          # human-readable report
./target/release/tidyard scan ~/projects --json   # machine-readable
./target/release/tidyard scan . --top 10          # top 10 dirs/files
./target/release/tidyard docker                   # Docker usage, read-only
./target/release/tidyard docker --json            # …as JSON (honours DOCKER_HOST)
./target/release/tidyard worktrees ~/projects/repo # worktree safety verdicts
./target/release/tidyard worktrees . --json       # …as JSON (never fetches)
./target/release/tidyard scan --discover          # roots + known locations + Docker, classified
./target/release/tidyard plan                     # dry-run reclaim plan (deletes nothing)
./target/release/tidyard plan ~/projects --json   # plan as JSON
./target/release/tidyard report                   # latest scan + diff vs previous
./target/release/tidyard report --by project      # group by category|project|agent
./target/release/tidyard report --history         # list recorded scans
./target/release/tidyard config show              # effective config (TOML)
./target/release/tidyard config path              # config file location
./target/release/tidyard doctor                   # read-only environment diagnostics
# scan/plan record history by default (--no-history or history_enabled=false skips).
# Exit codes: 0 ok, 1 error, 2 reclaimable estimate over reclaimable_budget_bytes
# (config, optional; plan/report only — for CI/agent use).
# History keeps the newest history_retention scans (default 100).
cargo test --workspace                            # tests
cargo clippy --workspace --all-targets            # lints
```

GUI (needs Node 20+; real app also needs Tauri prerequisites):

```sh
cd app && npm install
npm run dev          # frontend in browser, labelled demo data
npm run tauri dev    # desktop app, live scans
```

## What the scanner reports

- Totals: files, dirs, symlinks, errors, apparent vs. allocated bytes.
  Allocated = on-disk blocks (Unix) / `GetCompressedFileSizeW` rounded to
  cluster size (Windows, matching Explorer "Size on disk"); hardlinked
  files counted once; symlinks are never followed.
- Per-category totals for known heavy dirs: `node_modules`, Rust `target`,
  `.git`, Python venvs/caches, `.next`, `dist`/`build`, agent state folders
  (`.claude`, `.codex`, `.cursor`, …), `act` cache, package caches.
  Categories are labels only — never a deletion verdict.
- Largest directories (subtree totals) and largest files.
- Permission errors are counted, never fatal. Scanning never modifies
  anything.

## Roadmap

1. ✅ Spike 1 — scan engine
2. ✅ Spike 2 — Docker read adapter (raw Engine API; socket + Windows named pipe — Windows run still to validate)
3. ✅ Spike 3 — Git safety classification (merged/pushed/dirty/ignored proof; REMOVE only when all proven)
4. ✅ Phase 2 — unified item model, discovery, config
5. ✅ Phase 3 — classifier for all categories + dry-run plan (property-tested: REMOVE requires full proof)
6. ✅ Phase 4 — SQLite history, diff, report, budget exit code
7. ✅ Phase 5 — CLI hardening, doctor, history retention, benchmark (200k files, 0.7s)
8. ✅ Phase 6 — GUI v0.1 (Tauri + React; CLI parity proven, shell launch pending Phase 7)
9. 🔄 Phase 7 — Windows code paths done + cross-compiled; validation on real Windows pending ([pack](docs/windows-validation.md))
10. ✅ Phase 8 (local edition) — local CI script, cargo-deny license gate, manual-only Actions workflow, release prep; publishing blocked on Phase 7 + maintainer go
11. v0.2 — quarantine/reclaim, byte budgets/policies, scheduling

## Known limitations (v0.1)

- **Windows verdicts are conservative:** no supported Windows API reads
  another process's working directory, so the running-process check is
  Unknown there and filesystem REMOVE downgrades to NEEDS-DECISION
  (evidence names running agent/dev processes). Nothing is ever
  false-safe; some safe items just need a human look.
- **Windows validation pending:** Windows paths, Docker Desktop named
  pipe and the GUI shell are cross-compiled, not yet run on a real
  Windows machine. No signed installer exists yet.
- Squash/rebase merges can look unmerged (false-KEEP, never
  false-REMOVE); remote state is as of your last `git fetch` —
  Tidyard never fetches.
- Docker accounting is top-N per type; shared layers make per-image
  reclaimable an estimate. WSL2/Docker vhdx files don't shrink when
  contents are deleted (high-water mark) — Tidyard says so in-app.
- Age is a last-modified/last-commit hint, biased toward KEEP.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Safety rules there are
non-negotiable. Run `./scripts/ci-local.sh` (or
`.\scripts\ci-local.ps1`) before a PR — GitHub Actions is manual-only
while minutes are exhausted.

## License

Apache-2.0 — see [LICENSE](LICENSE).
