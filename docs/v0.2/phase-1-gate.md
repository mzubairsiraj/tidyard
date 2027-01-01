# v0.2 Phase 1 gate — Quarantine engine

Branch: `feat/v0.2-phase-1-quarantine` (from main 746d9a5). Local only, not pushed.
Commits: 733daae design, 692cbf3 implementation, 15efaf1 + 8f3425c review fixes,
4d75632 round-2 fixes (N1–N5), 259c2df round-3 fixes.

## Review
Independent reviewer first REJECTED (C1–C3 critical recovery data-loss paths,
H1–H6 high). All fixed. Re-check found N1 critical + N2/N3 high in mirrored
restore paths; fixed. Final verdict approve-with-fixes (3 items); all fixed.
No one approved their own work.

## QA
Independent QA: GATE PASS. cargo test --workspace 153 passed; clippy -D warnings
clean; fmt clean; windows-gnu clippy clean; quarantine suite x3 no flakiness;
adversarial scratch scenario (symlinks/hardlinks/restore/expiry/kill switch) 35/35.

## Decisions applied
D1 retention 14 days default (config 1–90). D2 quarantine under OS data dir
(Windows %LOCALAPPDATA%\tidyard\quarantine). Kill switch reclaim_enabled +
TIDYARD_NO_CLEAN. Manifest schema v2 with per-file SHA-256; v1 readable.

## Unverified
Windows runtime (no-replace rename, junctions, locked files, cross-volume,
long paths, ACLs) — compile/clippy only. macOS renamex_np compile-unverified.
Single-writer assumption: store locking required before Phase 2 exposes access.
Damaged payload has no force-restore escape hatch (Phase 5 decision).
list() hashes payloads — Phase 2 UI must not call in hot loop.
