# Tidyard v0.1.0 release checklist

State at Phase 8 (local edition, 2026-12-26): everything preparable
locally is done. Publishing is blocked on the two maintainer gates
below — nothing here has been tagged, published or reserved.

## Blocked on Muhammad

1. **Windows validation** — run `docs/windows-validation.md` (9
   PowerShell steps) on the real Windows machine; paste outputs back;
   fix whatever surfaces; GUI screenshot for the README.
2. **Explicit go** to publish v0.1.0, and a decision on reserving the
   `tidyard` name on crates.io (and npm/domain if wanted). Name
   searches in Dec 2026 found no exact-match software/crate/package —
   that is not a legal trademark clearance.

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
- [x] CHANGELOG 0.1.0 section (marked Unreleased/pending validation).
- [x] README final pass, CONTRIBUTING.md, issue templates.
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

# 4. GitHub Release (notes: honest limitations from README +
#    Windows NEEDS-DECISION behaviour + vhdx caveat)
gh release create v0.1.0 <artifacts...> --title "Tidyard v0.1.0" --notes-file <notes.md>

# 5. crates.io (only if Muhammad decides to reserve/publish):
cargo publish -p tidyard-core --dry-run   # review, then real publish
cargo publish -p tidyard-cli --dry-run
```

Notes: binaries/installer are unsigned (SmartScreen warning expected
until code signing exists). Do not claim Windows validation in notes
beyond what the validation run actually showed.
