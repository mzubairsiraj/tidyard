# Tidyard v0.1.0 — release notes (DRAFT, not published)

Draft prepared in Phase D. Publish only after Phase A (native window
+ installer check on Windows) and Muhammad's explicit go. Delete this
header line when publishing.

## Your disk is almost full. Tidyard shows you what is safe to clean.

If you use AI coding agents, they fill your disk quietly: old build
leftovers, extra copies of your project, downloaded packages, agent
history, local test runs. Tidyard checks all of it and sorts it into
three plain groups:

- **Safe to clean** — old leftovers your apps can rebuild or
  re-download
- **Check first** — might matter to you; never touched without you
  deciding
- **In use — keep** — an app is using these, or they hold work that
  is not saved anywhere else

Every item has a plain reason, and a "Why is this safe?" view with
the full proof if you want it.

**Tidyard deletes nothing.** This first release only looks, measures,
and shows you a cleanup plan. Nothing is removed, ever, without a
future version asking your approval first. Anything Tidyard is unsure
about is labelled "Check first" — never "Safe to clean".

### Highlights

- Desktop app with a plain-language home screen: one big number for
  how much can be safely cleaned, guided groups, technical details
  behind a toggle.
- Command line for developers: `scan`, `docker`, `worktrees`, `plan`,
  `report`, `doctor`, all with `--json`.
- Exact accounting: Docker, local CI, project copies (worktrees),
  libraries, package stores, agent history — apparent vs on-disk
  sizes, hardlinks counted once.
- History: see what grew since your last check. Everything stays on
  your machine — no account, no telemetry.
- Validated on a real Windows machine with real projects, Docker
  Desktop, and agent worktrees before release.

### Known limitations

- Read-only: actual cleaning arrives in v0.2 with quarantine/restore.
- On Windows, some safe items show as "Check first" because Windows
  cannot prove no app is using a folder. Conservative by design.
- Binaries are unsigned; Windows SmartScreen may warn on first run.
- Light theme only.
- Deleting inside Docker/WSL2 does not shrink the host virtual disk;
  Tidyard explains this in-app.

### Downloads

- Windows installer (MSI/NSIS) + CLI binaries with SHA-256 checksums
  — to be attached at publish time.

Apache-2.0. Built by Muhammad Zubair. Interface redesigned following
the unslop method by Damir Sokolovsky (CC BY 4.0).
