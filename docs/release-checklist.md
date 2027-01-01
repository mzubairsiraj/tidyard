# Tidyard v0.2.0 release checklist

State at Phase 10 (2027-01-01): v0.2 Phases 1–10 built locally on
`feat/v0.2-phase-10-hardening` (from Phase 9 `165e81d`); version
0.2.0 consistent everywhere; local CI green (see
`docs/v0.2/phase-10-gate.md` for exact counts); draft release notes
ready. **Nothing has been tagged, published, pushed or reserved, and
no GitHub Actions run has been triggered (minutes exhausted).**
v0.1.0 was never published separately — 0.2.0 is the first release.

## Remaining steps, in order

### 1. Muhammad: merged Windows validation (his machine)

Run [`docs/windows-validation.md`](windows-validation.md) end to end
(Phase A native window/installer/re-measure + v0.2 Phases 1–9:
clean/restore, Docker, worktree, scheduler, tray, autostart, vhdx).
Paste back every 📋 output + screenshots. Any failure becomes a fix
with tests before publish — do not publish around a failed step.

### 2. Muhammad: decisions (one reply can cover all)

- **Explicit go to publish v0.2.0** (tag + GitHub Release).
- **Name reservation:** reserve/publish `tidyard` on crates.io?
  npm? domain? Each is separate; none happens without his say-so.
  (Dec 2026 searches found no exact-match software/crate/package —
  not a legal trademark clearance.)
- **Screenshots for README/release:** binary images cannot go
  through the snapshot push route; add desktop-app screenshots via
  the GitHub web UI (or approve an alternative route).
- **Workflow file:** `.github/workflows/ci.yml` (manual-only) exists
  locally but the integration lacks workflows permission; add via
  web UI if wanted. Never add push/PR triggers while Actions
  minutes are exhausted.

### 3. Muse (after 1 + 2): final gate + publish

```sh
# Final gate on a clean tree (Windows: .\scripts\ci-local.ps1)
./scripts/ci-local.sh
# Date the CHANGELOG 0.2.0 heading, commit, merge to main, then tag
git tag -a v0.2.0 -m "Tidyard v0.2.0 — free up space, safely"
git push origin main v0.2.0
# Build release artifacts
cargo build --release -p tidyard-cli
# Windows installer (on the Windows machine):
#   cd app; npm ci; npx tauri icon src-tauri/icons/icon.svg
#   npm run tauri build   # MSI + NSIS under src-tauri/target/release/bundle/
sha256sum target/release/tidyard*   # record in release notes
# GitHub Release from docs/release-notes-v0.2.0.md (remove DRAFT
# header; attach installer + CLI binaries + SHA-256 checksums;
# claims must match what Windows validation actually showed)
gh release create v0.2.0 <artifacts...> --title "Tidyard v0.2.0" --notes-file docs/release-notes-v0.2.0.md
# crates.io ONLY if Muhammad decided yes in step 2:
cargo publish -p tidyard-core --dry-run   # review, then real publish
cargo publish -p tidyard-cli --dry-run
```

### 4. Muhammad: announcement (his words)

Problem (AI agents fill your disk; you don't know what's safe) →
Tidyard (plain Safe/Check/Keep, proof per verdict, quarantine undo)
→ safety (never named volumes/.env/unpushed/agent history; unknown
is never safe) → screenshot + release/repo link → ask: try it,
report what it found.

## Already done (Phases 8–10)

- [x] Version 0.2.0 consistent: workspace `Cargo.toml`, crate
      path-dependency pins, `app/package.json` + lockfile,
      `app/src-tauri/Cargo.toml`, `app/src-tauri/tauri.conf.json`,
      demo data; `tidyard --version` → `tidyard 0.2.0`.
- [x] Local CI `scripts/ci-local.sh` / `.ps1` (fmt, clippy
      -D warnings, tests, windows-gnu cross-check, cargo-deny,
      frontend build) — counts in `docs/v0.2/phase-10-gate.md`.
- [x] cargo-deny license/advisory gate against `deny.toml`.
- [x] Security audit: every mutating/force path inventoried
      (Phase 10 gate) — no force mode, no named-volume path, no
      shell, no elevation, network = Docker daemon + manual update
      check only.
- [x] Fuzz/property hardening tests (corrupt manifest, clock skew,
      missing store/payload, version strings).
- [x] README v0.2 + honest known limitations, CHANGELOG 0.2.0,
      draft release notes, docs index, safety model v0.2 intro.
- [x] Merged Windows validation pack (Phase A + Phases 1–9).
- [x] `.github/workflows/ci.yml` authored manual-only
      (`workflow_dispatch`); not pushed (no workflows permission).

Notes: binaries/installer are unsigned (SmartScreen warning expected
until code signing exists). Do not claim Windows validation in notes
beyond what the validation run actually showed.
