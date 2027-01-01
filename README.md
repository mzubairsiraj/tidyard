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

> **Safety promise: Tidyard only cleans what it can prove safe.**
> Scanning is always read-only and cleaning is dry-run by default.
> Filesystem cleaning moves things to **Cleaned items** (quarantine)
> where you can put them back for 14 days — nothing is deleted for
> good until that window ends or you say "Delete now". Docker and
> extra-project-copy removal cannot be put back, so they sit in their
> own clearly-marked group and are never ticked for you. Anything
> Tidyard is unsure about is "Check first", never "Safe to clean".
> Named Docker volumes, `.env`/password files, unpushed work and AI
> agent history are never offered for cleaning at all.
>
> **Status: v0.2.0 release candidate, not published yet.** (v0.1.0 was
> never published separately; 0.2.0 is the first release.) The core
> was validated on a real Windows machine in Dec 2026; the v0.2
> cleaning features are proven by automated tests and mock/fixture
> runs, with one merged Windows validation pack still to run on the
> maintainer's machine before release — see
> [`docs/windows-validation.md`](docs/windows-validation.md) and
> [`docs/release-checklist.md`](docs/release-checklist.md). Until
> then, build from source below. Screenshots: the maintainer will add
> desktop-app screenshots at release time (binary images are not
> committed through the current push route).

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
  how much can be safely cleaned — a plain review-and-clean screen,
  Cleaned items with Put back, history, and settings. Plain-language
  first; a "Technical details" toggle reveals paths, exact sizes, and
  raw evidence. Light theme.
- **Cleaning, safely**: every item is checked again immediately
  before it is cleaned; if anything changed (an app started using
  it, work appeared), that item is skipped and reported, never
  forced. There is no force mode. A kill switch
  (`reclaim_enabled = false` / `TIDYARD_NO_CLEAN=1`) turns all
  cleaning off.
- **Command line** (`tidyard`): `scan`, `plan`, `clean`,
  `quarantine`, `check`, `schedule`, `history`, `docker`,
  `worktrees`, `vhdx`, `update-check`, `autostart`, `report`,
  `config`, `doctor` — `--json` where it makes sense, dry-run by
  default for anything that changes something. See
  [`docs/cli-reference.md`](docs/cli-reference.md).
- **History**: scans are recorded locally (SQLite) so you can see what
  grew since last time. Nothing leaves your machine — no account, no
  telemetry. The one exception is `tidyard update-check` (or the
  Settings button): only when you run it, it asks GitHub Releases for
  the latest published version. Tidyard never checks in the
  background and never downloads or installs updates by itself.
- **Tray icon**: while Tidyard runs it shows the last check and the
  scheduled-check state near the clock, with Open / Check my disk /
  Cleaned items / Quit. Closing the window still quits unless you
  opt into close-to-tray in Settings; starting at sign-in is a
  separate opt-in, off by default.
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
./target/release/tidyard clean           # dry-run: what WOULD be cleaned
./target/release/tidyard quarantine list # cleaned items you can put back
./target/release/tidyard check           # budgets + low-disk check (cleans nothing)
./target/release/tidyard schedule install # dry-run: show scheduled-check registration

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
- Exit codes: 0 ok, 1 error/partial failure, 2 alert — reclaimable
  estimate over the optional `reclaimable_budget_bytes` threshold
  and/or free space below the `free_space_floor_*` floor
  (plan/report/check — for CI/agent use). Scheduled checks
  (`tidyard check --scheduled`, registered with `tidyard schedule
  install --yes`) report and notify, and delete for good any
  cleaned items whose put-back window has ended — even when
  automatic cleaning is off (unless cleaning is turned off
  entirely), with a notification when they do. Cleaning new Safe
  filesystem items automatically is separate: explicitly enabled
  in config only (default off; into quarantine).
- Safety model: [`docs/safety-model.md`](docs/safety-model.md).
  Local CI (no GitHub Actions minutes needed):
  `./scripts/ci-local.sh` or `.\scripts\ci-local.ps1` — fmt, clippy
  `-D warnings`, tests, Windows-target check, cargo-deny license gate,
  frontend build.
- Apache-2.0, permissive dependencies only (gate: `deny.toml`).

## Known limitations (v0.2.0 release candidate)

- **Not published yet:** no installer download, no crates.io/npm
  package, unsigned binaries (SmartScreen will warn). Build from
  source until the maintainer publishes.
- **Windows live validation pending for v0.2:** cleaning, Docker
  reclaim, worktree removal, scheduler, tray, autostart and vhdx
  compaction are proven by tests/fixtures/mocks and cross-compiled
  for Windows, but the merged validation pack
  ([`docs/windows-validation.md`](docs/windows-validation.md)) has
  not yet been run end-to-end on a real Windows machine, and the
  native window + installer check is part of it. Treat live-Windows
  behaviour as unverified until then.
- **Windows verdicts are conservative:** no supported Windows API
  reads another process's working directory, so the running-process
  check is Unknown there and filesystem "Safe to clean" downgrades
  to "Check first" (you can still tick those items yourself for
  quarantine cleaning — the put-back window is the safety net; they
  are never pre-ticked). Nothing is ever false-safe.
- **Quarantine is an undo window, not a backup:** cleaned items wait
  on the same disk (default 14 days), then are deleted for good.
  Same-volume cleaning frees no space until expiry/Delete now;
  Tidyard says so plainly instead of promising instant gigabytes.
- **Docker/worktree removal is irreversible** and labelled so before
  you confirm; Docker space returned is measured where the daemon
  reports it, and the Docker/WSL2 virtual disk (vhdx) does not
  shrink until compacted (guided flow in Settings / `tidyard vhdx`;
  Tidyard never compacts or asks for administrator rights itself).
- **Automatic cleaning is off by default.** Scheduled checks only
  report and notify (plus deleting quarantined items whose put-back
  window already ended). Auto-clean, if you explicitly turn it on,
  moves only Safe filesystem items into quarantine — never Docker,
  worktrees or Check-first items.
- **Light theme only**; no dark mode yet. No signed auto-update —
  update check is manual and only tells you a release exists.
- Squash/rebase merges can look unmerged (false-keep, never
  false-safe); remote state is as of your last `git fetch` —
  Tidyard never fetches. Docker accounting is top-N per type and
  shared layers make reclaimable an estimate. Age is a
  last-modified/last-commit hint, biased toward keeping.

## Roadmap

1. ✅ Scan engine, Docker accounting, Git worktree safety (spikes)
2. ✅ Unified item model, discovery, config
3. ✅ Classifier for all categories + dry-run plan (property-tested)
4. ✅ SQLite history, diff/report, budget exit code
5. ✅ CLI hardening, doctor, benchmark
6. ✅ Desktop GUI with CLI parity; plain-language UI round 3 accepted
7. ✅ Windows validation of the v0.1 core on a real machine (Dec 2026)
8. ✅ v0.2 safe cleaning: quarantine/put-back, filesystem + Docker +
   worktree reclaim with re-proof, approval UX, budgets/scheduled
   checks/alerts, agent-active signals, guided vhdx compaction,
   tray + manual update check, hardening (this release candidate)
9. 🔄 Merged Windows validation pack on the maintainer's machine,
   then publish v0.2.0 on his explicit go

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Safety rules there are
non-negotiable. Run the local CI script before a PR — GitHub Actions
is manual-only while minutes are exhausted.

Design note: the interface was redesigned following the
[unslop](https://github.com/heydamir/unslop) method by Damir
Sokolovsky (CC BY 4.0); see `docs/ui-redesign.md`.

## License

Apache-2.0 — see [LICENSE](LICENSE).
