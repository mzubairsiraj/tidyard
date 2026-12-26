# Phase 8 results — CI + release preparation (local edition)

Date: 2026-12-26. Muhammad's GitHub Actions minutes are exhausted, so
Phase 8 ran **locally** instead of in Actions. Windows validation
(Phase 7, `docs/windows-validation.md`) is still pending — timing
unknown — and nothing was tagged, published or reserved.

## Local CI (`scripts/ci-local.sh`, run in the Linux VM)

`RESULT: PASS (7 passed, 0 skipped)`:

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo test --workspace` | PASS — 80 tests |
| `cargo clippy --target x86_64-pc-windows-gnu -- -D warnings` | PASS |
| `cargo check --target x86_64-pc-windows-gnu` | PASS |
| `cargo deny check` | PASS (see below) |
| Frontend `npm ci && npm run build` (strict TS + Vite) | PASS |

`scripts/ci-local.ps1` is the PowerShell equivalent for Muhammad's
Windows machine (same checks minus the windows-gnu cross-check, which
is meaningless natively; optional checks SKIP loudly when their
toolchain is absent — a skip is never reported as a pass).

## cargo-deny license gate — executed for the first time

Installed cargo-deny 0.22.3 (`cargo install cargo-deny --locked`) and
ran it against `deny.toml`. Two honest fixes were needed:

1. Config schema drift: `advisories.vulnerability` was removed in
   cargo-deny ≥0.16 (vulnerabilities are always denied) and
   `unmaintained` now takes a scope enum (`"all"`).
2. Bans failed on wildcard path dependencies: `tidyard-core` path deps
   in `tidyard-cli`/`tidyard-app-api` now carry `version = "0.1.0"`
   (also required for any future crates.io publish).

Final: **advisories ok, bans ok, licenses ok, sources ok** (exit 0).
Warnings only: 6 allow-listed licenses not currently encountered
(policy list kept for future deps) and duplicate `windows-sys`/
`windows-link` versions via transitive deps (warn-level by policy).

## GitHub Actions workflow — authored, manual-only

`.github/workflows/ci.yml`: fmt/clippy/test matrix
(windows/macos/ubuntu), cargo-deny action, frontend build. Trigger is
`workflow_dispatch` **only**, with a comment explaining why — no push
or PR trigger, so no minutes burn. YAML syntax validated locally.
Re-enable push/PR triggers only when Actions minutes return. Note:
the macOS/Windows matrix legs have therefore never run; the
windows-gnu cross-check + Muhammad's validation are the Windows proof
until then.

## Version state

0.1.0 already consistent everywhere — no bump needed: workspace
`Cargo.toml`, `app/package.json`, `app/src-tauri/Cargo.toml`,
`app/src-tauri/tauri.conf.json`. `tidyard --version` → `tidyard 0.1.0`.
CHANGELOG 0.1.0 section is dated "Unreleased (pending Windows
validation)".

## Release artifact proof (local builds, binaries not committed)

| Artifact | Size | SHA-256 |
|---|---|---|
| `target/release/tidyard` (Linux x86-64) | 7,003,904 B | `d1d632c15ff70bd733ead7204b4a408bf5f5d303808cedcd187701cbd2066422` |
| `target/x86_64-pc-windows-gnu/release/tidyard.exe` (PE32+ x86-64) | 7,899,587 B | `fa1191b34443d8f2efb7d008dff0e55f47da3113e6c8b1ac646b95c9b4099474` |

Unsigned; no MSI/NSIS installer until the Windows machine builds one
(SmartScreen warning expected). The windows-gnu `.exe` is a
cross-compile proof, not a shipped artifact — the release build
should be MSVC on Muhammad's machine.

## Also done

README final pass (status, known limitations incl. Windows
NEEDS-DECISION + validation pending, contributing pointer; stale
allocated-size TODO corrected), `CONTRIBUTING.md` with the safety
ground rules, issue templates (bug/feature), and
`docs/release-checklist.md` with the exact publish sequence.

## Still blocked on Muhammad

1. Windows validation run (`docs/windows-validation.md`) + GUI
   screenshot for the README.
2. Explicit go to publish v0.1.0 (tag + GitHub Release).
3. crates.io (and npm/domain) name-reservation decision.
