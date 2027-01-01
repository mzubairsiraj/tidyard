# Tidyard v0.2.0 — release notes (DRAFT, not published)

> Remove this header before publishing. Do not publish until the
> merged Windows validation pack (`docs/windows-validation.md`) has
> passed on the maintainer's machine and he gives the explicit go
> (`docs/release-checklist.md`). Claims below must match what that
> validation actually showed.

**Free up space, safely.** AI coding agents quietly fill your disk:
old build leftovers, extra copies of your project, downloaded
packages, local test runs. Tidyard checks all of it and tells you, in
plain words, what is **Safe to clean**, what to **Check first**, and
what is **In use — keep** — with the proof behind every verdict if
you want it. Then, only when you approve, it cleans.

This is Tidyard's first public release. (A read-only 0.1.0 candidate
was validated privately in Dec 2026 but never published; everything
in it ships here, plus safe cleaning.)

## What it does

- **Check my disk** — one plain answer: how much can be safely
  cleaned, grouped Safe / Check first / In use, with one-line reasons
  ("Not used in 2 months", "Contains a settings or passwords file",
  "Finished, and the work is saved online").
- **Clean with an undo window** — filesystem items move to *Cleaned
  items* (quarantine) for 14 days. Put anything back with one tap;
  after the window (or "Delete now") it is deleted for good, and
  Tidyard says so before you confirm.
- **Checked again at the last moment** — every item's proof is
  re-run immediately before cleaning. If an app started using it or
  new work appeared, that item is skipped and reported. There is no
  force mode, anywhere.
- **Docker + extra project copies** — dangling images, stopped
  containers, proven-anonymous volumes, unused build cache, and
  finished extra copies of your project (branch kept). These cannot
  be put back, so they are a separate, clearly-marked group you tick
  yourself — never bundled silently with reversible cleaning.
- **History** — everything Tidyard ever cleaned, skipped, put back or
  deleted for good, in plain words, exportable.
- **Scheduled checks + low-disk alerts** (opt-in): Tidyard checks on
  a schedule and tells you when space is low. It never cleans from a
  notification. Automatic cleaning is off unless you explicitly turn
  it on, and even then only Safe filesystem items into quarantine.
- **Tray icon, start-at-sign-in (opt-in), manual update check.**
  Tidyard never checks for updates in the background, never downloads
  or installs anything by itself.
- **Docker disk-file (vhdx) guidance** — why cleaning inside Docker
  may not shrink the file, and a guided compaction script you read
  and run yourself as administrator. Tidyard never compacts or
  elevates itself.
- **CLI** (`tidyard`) with the same powers, dry-run by default,
  `--json`, and exit codes for scripts (0 ok, 1 error, 2 alert).

## What Tidyard will never delete

- Named Docker volumes (your saved app data) — not offered, no code
  path exists.
- `.env` / passwords / key files, unpushed or unmerged work, dirty
  project copies.
- AI agent history/transcripts (contents are never even read —
  names and times only).
- Anything it is unsure about. Unknown is never "Safe to clean".

No account, no telemetry, nothing leaves your machine — except the
manual update check you run yourself, which asks GitHub Releases for
the latest version number.

## Known limitations

- Windows-first; binaries unsigned (SmartScreen will warn until code
  signing exists). Light theme only.
- On Windows, filesystem items often land in "Check first" rather
  than pre-ticked "Safe" (no supported API proves no app is using a
  folder); you can still tick them for quarantine cleaning.
- Quarantine is a short undo window on the same disk, not a backup.
  Same-volume cleaning frees space only at expiry/Delete now.
- Squash/rebase merges can look unmerged (Tidyard keeps, never
  false-safe); "pushed" is as of your last `git fetch`.
- Docker reclaimable numbers are estimates where layers are shared;
  measured space is reported where Docker provides it.

## Install

<!-- Fill at publish time: installer + CLI binaries + SHA-256. -->
From source: Rust stable (+ Node 20+ for the desktop app), then
`cargo build --release -p tidyard-cli` or `cd app && npm install &&
npm run tauri build`. Apache-2.0.
