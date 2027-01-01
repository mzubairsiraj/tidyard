# Tidyard

**Free up space, safely.**

Your disk is almost full. If you use AI coding agents — Claude, Codex,
Cursor, Copilot — they quietly fill it: old build leftovers, extra
copies of your project, downloaded packages, agent history, local test
runs. Tidyard checks all of it and tells you, in plain words:

- **Safe to clean** — old leftovers your apps can rebuild or re-download
- **Check first** — might matter to you; Tidyard will never touch these
  without you deciding
- **In use — keep** — an app is using these, or they hold work that is
  not saved anywhere else

Every item comes with a plain reason ("Not used in 2 months",
"Contains a settings or passwords file", "Finished, and the work is
saved online") and, if you want it, the full technical proof behind
the verdict.

> **Safety promise: Tidyard deletes nothing.** Version 0.1 is
> read-only — it looks, measures, and shows you a cleanup plan. It
> cannot delete, prune, or remove anything, and anything it is unsure
> about is labelled "Check first", never "Safe to clean".

> **Status: v0.1.0 release candidate, not published yet.** The core
> was validated on a real Windows machine in Dec 2026 (tests, Docker
> Desktop, real project folders, real agent worktrees). Still pending
> before release: the native desktop window + installer check on
> Windows and the maintainer's explicit go — see
> [`docs/release-checklist.md`](docs/release-checklist.md). Until then,
> build from source below. Screenshots: the maintainer will add
> desktop-app screenshots to this section at release time (binary
> images are not committed through the current push route).

## Who it is for

- **People who use AI agents** and keep running out of disk space,
  without needing to know what Docker cache or a Git worktree is.
  Plain words first; technical details behind a toggle.
- **Developers** who want exact accounting: Docker images/build cache/
  volumes, local CI (`act`) artifacts, agent worktrees, `node_modules`,
  Rust `target/` dirs, package caches — per category/project/agent,
  with evidence for every verdict and a dry-run reclaim plan.

## What it does

- **Desktop app** (Tauri + React): home screen with one big answer —
  how much can be safely cleaned — plus everything found, a cleanup
  plan, and settings. Plain-language first; a "Technical details"
  toggle reveals paths, exact sizes, and raw evidence. Light theme.
- **Command line** (`tidyard`): `scan`, `docker`, `worktrees`, `plan`,
  `report`, `config`, `doctor` — all with `--json`. See
  [`docs/cli-reference.md`](docs/cli-reference.md).
- **History**: scans are recorded locally (SQLite) so you can see what
  grew since last time. Nothing leaves your machine — no account, no
  telemetry.
- **Proof before verdicts**: an extra project copy is only "Safe to
  clean" when it is clean, merged, fully pushed, and holds no ignored
  files like `.env`. Named Docker volumes (saved app data) are never
  counted as reclaimable. Unknown is never safe.

## Install from source

Requires a stable Rust toolchain (https://rustup.rs). For the desktop
app also Node 20+ and the Tauri prerequisites for your OS.

```sh
git clone https://github.com/mzubairsiraj/tidyard.git
cd tidyard

# Command line
cargo build --release -p tidyard-cli
./target/release/tidyard doctor          # read-only health check
./target/release/tidyard plan --discover # dry-run plan (deletes nothing)

# Desktop app
cd app && npm install
npm run tauri dev    # desktop app, live scans of this machine
npm run dev          # browser preview with clearly-labelled demo data
```

On Windows, build in PowerShell the same way; the binary is
`.\target\release\tidyard.exe`. A signed installer does not exist yet
— that is part of the pending release step.

## For developers

One Rust core, two thin faces — no safety logic in the frontend, ever.

```
crates/
  tidyard-core/    # engine: parallel scan, Docker/Git adapters, classifier, plan, history
  tidyard-cli/     # clap binary: `tidyard`
  tidyard-app-api/ # GUI command layer over core (parity with CLI is test-proven)
app/               # Tauri 2 shell + React/TypeScript frontend
docs/              # safety model, CLI reference, phase results
```

- Stack: Rust core + Tauri 2 (React + TypeScript in the OS webview) +
  clap CLI. Windows-first, cross-platform architecture.
- Sizes: apparent vs allocated (on-disk) reported separately;
  hardlinked files counted once in allocated; symlinks never followed;
  permission errors counted, never fatal.
- Exit codes: 0 ok, 1 error, 2 reclaimable estimate over the optional
  `reclaimable_budget_bytes` config (plan/report — for CI/agent use).
- Safety model: [`docs/safety-model.md`](docs/safety-model.md).
  Local CI (no GitHub Actions minutes needed):
  `./scripts/ci-local.sh` or `.\scripts\ci-local.ps1` — fmt, clippy
  `-D warnings`, tests, Windows-target check, cargo-deny license gate,
  frontend build.
- Apache-2.0, permissive dependencies only (gate: `deny.toml`).

## Known limitations (v0.1)

- **Read-only by design:** Tidyard shows the cleanup plan; actual
  cleaning (with quarantine/restore) is v0.2, separately approved.
- **Windows verdicts are conservative:** no supported Windows API
  reads another process's working directory, so the running-process
  check is Unknown there and filesystem "Safe to clean" downgrades to
  "Check first". Nothing is ever false-safe; some safe items just
  need a human look.
- **Native installer unverified:** the desktop shell still needs its
  final window + installer check on Windows (Phase A); binaries are
  unsigned, so SmartScreen will warn until code signing exists.
- **Light theme only** in the desktop app; no dark mode yet.
- Squash/rebase merges can look unmerged (false-keep, never
  false-safe); remote state is as of your last `git fetch` — Tidyard
  never fetches.
- Docker accounting is top-N per type; shared layers make reclaimable
  an estimate. Deleting inside Docker/WSL2 does not shrink the host
  virtual disk (vhdx) — Tidyard says so in-app.
- Age is a last-modified/last-commit hint, biased toward keeping.

## Roadmap

1. ✅ Scan engine, Docker accounting, Git worktree safety (spikes)
2. ✅ Unified item model, discovery, config
3. ✅ Classifier for all categories + dry-run plan (property-tested)
4. ✅ SQLite history, diff/report, budget exit code
5. ✅ CLI hardening, doctor, benchmark
6. ✅ Desktop GUI with CLI parity
7. ✅ Windows validation of the core on a real machine (Dec 2026);
   native window + installer check remaining
8. ✅ Local CI, license gate, release preparation
9. 🔄 Plain-language UI for non-technical AI-agent users (accepted);
   release pending maintainer go
10. v0.2 — safe cleaning with quarantine/restore, budgets, scheduling

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Safety rules there are
non-negotiable. Run the local CI script before a PR — GitHub Actions
is manual-only while minutes are exhausted.

Design note: the interface was redesigned following the
[unslop](https://github.com/heydamir/unslop) method by Damir
Sokolovsky (CC BY 4.0); see `docs/ui-redesign.md`.

## License

Apache-2.0 — see [LICENSE](LICENSE).
