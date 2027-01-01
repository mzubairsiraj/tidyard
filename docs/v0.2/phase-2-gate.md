# v0.2 Phase 2 gate — Filesystem reclaim via quarantine

Branch `feat/v0.2-phase-2-filesystem-reclaim`. Commits f01b5fa design,
061ba55 implementation, a9d6f4f review fixes, e7a576d round-2 fixes. Local only.

Review: independent reviewer found 3 confirmed bypasses (symlinked-ancestor
D6/owner, lock stealing, TOCTOU, nested .git) + P2s; fixed. Re-check found
Windows lock high + M1-M4; fixed (sentinel-byte LockFileEx, exclusions, lock
revalidation at move time, engine API gated, ignored exemption narrowed).
QA: PASS, 193 tests, clippy/fmt/windows-gnu/release clean, CLI smoke
dry-run/--yes/list/restore byte-identical/kill switch.

Decisions: D5 allow_check_first_quarantine default OFF, CLI never approves
Check-first. D6 agent history + pnpm store never offered. Main-worktree build
dirs eligible only when owner clean + age/process pass.
Unverified: Windows runtime lock/reparse/process-unknown, native UI flow.
