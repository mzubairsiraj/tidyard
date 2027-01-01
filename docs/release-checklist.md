# Tidyard v0.1.0 release checklist

State at Phase D prep (2027-01-01): UI round 3 accepted by
Muhammad; local CI 7/7 green (84 tests); README plain-language final;
release notes drafted. Publishing is blocked on the maintainer gates
below — nothing here has been tagged, published or reserved, and no
GitHub Actions run has been triggered (minutes exhausted).

## Blocked on Muhammad

1. **Phase A finish (his Windows machine):** `git pull`, then
   `cd app && npm run tauri dev` — native window with real data (no
   demo banner), screenshot after a scan; scan-speed re-measure
   (`Measure-Command { .\target\release\tidyard.exe scan "D:\Projects" }`,
   pass = same totals, well under 80s); `npm run tauri build`,
   install MSI/NSIS, first run from Start menu, note
   SmartScreen/WebView2 behaviour. Paste outputs/screenshot back.
2. **Explicit go** to publish v0.1.0, and a decision on reserving the
   `tidyard` name on crates.io (and npm/domain if wanted). Name
   searches in Dec 2026 found no exact-match software/crate/package —
   that is not a legal trademark clearance.
3. **Screenshots for README** — binary images cannot go through the
   snapshot push route; add desktop-app screenshots via the GitHub
   web UI (or approve an alternative route) at release time.
4. **Workflow file** — `.github/workflows/ci.yml` (manual-only)
   exists locally but the integration lacks workflows permission;
   add via web UI if wanted. Never add push/PR triggers while
   Actions minutes are exhausted.

## Already done (Phase 8)

- [x] Version 0.1.0 consistent: workspace `Cargo.toml`,
      `app/package.json`, `app/src-tauri/Cargo.toml`,
      `app/src-tauri/tauri.conf.json`.
- [x] Local CI: `scripts/ci-local.sh` + `scripts/ci-local.ps1`
      (fmt, clippy -D warnings, tests, windows-gnu cross-check,
      cargo-deny, frontend build) — see `docs/phase-8-results.md`.
- [x] cargo-deny license gate executed against `deny.toml`.
- [x] `.github/workflows/ci.yml` authored but **manual-only**
      (`workflow_dispatch`) — Actions minutes exhausted; do not add
      push/PR triggers until minutes return.
- [x] CHANGELOG 0.1.0 section (marked Unreleased/pending Phase A +
      publish go; includes UI round 3 + validation results).
- [x] README plain-language final, CONTRIBUTING.md, issue templates.
- [x] Draft release notes: `docs/release-notes-v0.1.0.md`.
- [x] Phase D local CI re-run 2027-01-01: 7 passed, 0 skipped
      (fmt, clippy, 84 tests, windows-gnu clippy+check, cargo-deny,
      frontend build); version 0.1.0 consistent everywhere incl.
      `tidyard --version`.
- [x] Local release-build proof + SHA-256 checksums
      (`docs/phase-8-results.md`); binaries are not committed.

## Publish steps (only after both gates above)

```sh
# 1. Final gate on a clean tree
./scripts/ci-local.sh            # Windows: .\scripts\ci-local.ps1

# 2. Date the CHANGELOG 0.1.0 heading, commit, then tag
git tag -a v0.1.0 -m "Tidyard v0.1.0 — see it, classify it, plan it (read-only)"
git push origin main v0.1.0

# 3. Build release artifacts
cargo build --release -p tidyard-cli
# Windows installer (on the Windows machine):
#   cd app; npm ci; npx tauri icon src-tauri/icons/icon.svg
#   npm run tauri build        # MSI + NSIS under src-tauri/target/release/bundle/
sha256sum target/release/tidyard*   # record in release notes

# 4. GitHub Release using docs/release-notes-v0.1.0.md
#    (remove its DRAFT header first; attach installer + CLI binaries
#    + SHA-256 checksums)
gh release create v0.1.0 <artifacts...> --title "Tidyard v0.1.0" --notes-file docs/release-notes-v0.1.0.md

# 5. Announcement draft outline (maintainer posts, his words):
#    - Problem: AI agents fill your disk; you don't know what's safe
#    - Tidyard: plain Safe/Check/Keep, proof for every verdict
#    - Safety: v0.1 deletes nothing; unknown is never safe
#    - Screenshot of home screen + link to release + repo
#    - Ask: try it, report what it found on your machine

# 6. crates.io (only if Muhammad decides to reserve/publish):
cargo publish -p tidyard-core --dry-run   # review, then real publish
cargo publish -p tidyard-cli --dry-run
```

Notes: binaries/installer are unsigned (SmartScreen warning expected
until code signing exists). Do not claim Windows validation in notes
beyond what the validation run actually showed.
