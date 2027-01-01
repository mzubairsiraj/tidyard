# v0.2 Phase 10 gate — Hardening + release preparation

Branch `feat/v0.2-phase-10-hardening` from Phase 9 `165e81d`, local
only. Commits: `9bbcc7e` design, `07c8c4b` impl, this gate.
**Nothing tagged, published, pushed or reserved** — publish remains
Muhammad's explicit go after Windows validation.

## Done

- **Version 0.2.0 everywhere:** workspace `Cargo.toml`, crate
  path-dependency pins (cli/app-api), `app/package.json` +
  `package-lock.json` (both fields), `app/src-tauri/Cargo.toml`,
  `tauri.conf.json`, demo `current_version`, `Cargo.lock`
  regenerated. Grep of the consistency set for `0.1.0` is clean;
  `tidyard --version` → `tidyard 0.2.0`; frontend builds as
  `tidyard-app@0.2.0`. Historical 0.1.0 references (phase docs,
  update-test fixtures) kept as history; CHANGELOG/README state
  plainly 0.1.0 was never published separately.
- **Full local CI PASS 7/7, 0 skipped:** fmt, clippy workspace
  all-targets `-D warnings`, `cargo test --workspace` **376 passed,
  0 failed** (+4 vs Phase 9's 372), windows-gnu clippy + check,
  **cargo deny check** (advisories/bans/licenses/sources ok),
  frontend `npm ci + build`; plain tests 13/13. Tauri shell not
  re-checked this phase (unchanged except version string; Phase 9
  windows-gnu shell check stands) — labelled, not claimed.
- **Fuzz/property gaps filled** (`crates/tidyard-core/tests/hardening.rs`,
  seeded xorshift, no new deps): 300-round manifest byte-mutation
  fuzz (flip/truncate/splice hostile fragments/delete spans — never
  panics, never acts on an invalid manifest, payload + bystander
  untouched, honest manifest recovers); clock-skew extremes
  (`purge_expired` at i64::MIN/-1/0/before-expiry purges nothing;
  tampered expires≤moved / future-moved / i64-extreme expiry are
  corrupt, never purged even at i64::MAX); missing payload/store are
  plain problems; 2000-string version fuzz (no panic, reflexive/
  antisymmetric, prerelease anchors) + CURRENT_VERSION pin.
  Pre-existing coverage (corrupt/tampered manifest, DB rebuild,
  classifier property) was audited first, not duplicated.
- **Small bug fixed:** stale `plan.rs` module doc claimed "no
  delete/prune/remove call anywhere in v0.1" — rewritten to v0.2
  reality (plan is dry-run; executor re-proves). No behaviour change.
- **Docs:** README v0.2 (safety promise, cleaning, honest known
  limitations, roadmap), CHANGELOG `0.2.0 — Unreleased` + Phases 1–5
  summary + 0.1.0 never-published label, `docs/release-notes-v0.2.0.md`
  DRAFT, `docs/release-checklist.md` rewritten for v0.2.0,
  `docs/README.md` index, safety-model v0.2 intro + execution rules.
  CLI reference unchanged (help bodies unchanged by version bump).
- **Merged Windows validation pack** (`docs/windows-validation.md`
  v2, 13 steps): Phase A (tests/CI, doctor, allocated+hardlink,
  re-measure, native window, installer) + Phases 1–9 (clean→
  quarantine→restore, locked-file skip, kill switch, Docker
  read-only + throwaway reclaim with named-volume survival,
  worktree classify + throwaway removal, scheduler round-trip,
  tray/close-to-tray/single-instance/autostart/update-check, vhdx
  dry-run + optional explicit compaction). Copy-paste PowerShell,
  dry-run-first, fixture/throwaway-only `--yes`, Pass criteria, 📋
  paste-backs, caveats section.

## Security audit (grep inventory, production code)

- **Filesystem deletion:** no `remove_dir_all` in production.
  Delete sites are exactly: quarantine delete-tree (purge path,
  symlink-safe, fd-relative on Unix) + its temp/manifest cleanup,
  executor aside-file cleanup, scheduled/autostart own-registration
  removal, vhdx partial-script cleanup, doctor probe file. Remaining
  grep hits are inside `#[cfg(test)]` modules.
- **Force:** no `--force`, Docker `force=`/`v=`, or prune-`all` in
  any constructed command/request (hits are comments and tests
  asserting absence). Docker mutating calls are exactly:
  id-filtered `POST /build/prune` (one record), `DELETE
  /images/{id}?noprune=1`, `DELETE /containers/{id}`, `DELETE
  /volumes/{name}` (proven-anonymous only; named volumes have no
  code path). Git sole mutating command: `git worktree remove
  <registered-path>` (no force, branch kept).
- **Process execution:** three `Command::new` choke points (git
  wrapper with hooks/fsmonitor/signing disabled, scheduled runner
  no-shell with System32 resolution on Windows, doctor `git
  --version`). No `sh -c` in production; Windows/macOS notifications use
  System32 powershell -NoProfile / osascript with escaped text.
- **Network:** user's Docker daemon endpoint + manual update-check
  curl only (https, System32 curl on Windows, no redirects/cookies,
  size cap). No telemetry, no background network.
- **Elevation:** none. vhdx script is user-read/user-run, refuses a
  non-admin shell, never self-elevates.
- **`unsafe`:** winapi FFI + bounded libc in quarantine/executor/
  scheduled/CLI (statvfs, rename, flock, signal).

No safety-rule changes, no new features, no dependency changes.

## Unverified / remaining (Muhammad's steps, in order)

1. Run merged Windows validation pack end to end, paste 📋 outputs
   + screenshots; failures → fixes with tests → re-run affected steps.
2. Decisions: explicit go to publish v0.2.0; crates.io/npm/domain
   reservation (each separate); README screenshots via web UI;
   manual-only workflow file via web UI if wanted.
3. Then Muse: final CI, date CHANGELOG, merge, tag v0.2.0, build
   artifacts + SHA-256, GitHub Release from draft notes (claims
   matched to validation), crates.io only if decided.
4. Announcement in Muhammad's words.

Known limitations are stated in README/release notes (unsigned,
Windows live validation pending, conservative Windows verdicts,
quarantine ≠ backup, light theme, no signed auto-update).
