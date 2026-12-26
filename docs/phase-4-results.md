# Phase 4 — History (SQLite) + report command: results

Date: 2026-12-25 · Environment: Linux VM, rustc 1.101.0 stable.
Read-only re user data: the only file written is Tidyard's own
history DB. No deletion anywhere.

## What was built

### History store (`crates/tidyard-core/src/history.rs`)
- `rusqlite` 0.44 with **bundled** SQLite (no system SQLite needed on
  Windows). Licenses verified via `cargo metadata`: rusqlite MIT,
  libsqlite3-sys MIT, bundled SQLite itself public domain; whole tree
  permissive (foldhash Zlib, r-efi triple-licensed incl. MIT/Apache).
- DB path: `$TIDYARD_DATA_DIR/history.db`, else OS data dir
  (Windows `%LOCALAPPDATA%\tidyard\`, macOS
  `~/Library/Application Support/tidyard/`, Linux
  `$XDG_DATA_HOME/tidyard/` or `~/.local/share/tidyard/`), hand-rolled
  like config paths. Parent dirs created on open.
- Schema v1 (`PRAGMA user_version`, migration from empty, newer-schema
  DB = clear error), WAL mode, foreign keys on:
  `scans(id, started_at, finished_at, host, roots_json, totals_json)`,
  `items(id, scan_id, item_key, category, category_label, path_or_ref,
  project, agent, apparent_bytes, allocated_bytes, reclaimable_bytes,
  verdict, reasons_json, evidence_json, last_used_at,
  counts_toward_totals)`,
  `plans(id, scan_id, created_at, actions_json, est_bytes)`, plus
  `audit` and `quarantine` created empty for v0.2.
- Snapshot recording is one transaction (scan + items + optional plan).
  Totals are leaf-only (containers excluded, no double-counting).

### Recording + diff
- `tidyard scan` (discovery and explicit path) and `tidyard plan`
  persist a snapshot by default. `--no-history` skips per run;
  `history_enabled = false` in config skips always.
- Corrupt/unwritable DB: scan/plan still succeed with
  `warning: history not recorded: …` on stderr. `report` fails with a
  clear error instead (history is its input).
- Pure `diff_snapshots(prev, curr)`: totals/reclaimable deltas,
  per-category deltas, new/gone items (full counts+bytes, lists capped
  at 10), top movers by |allocated delta|. Item identity = stable item
  id; container items excluded throughout.

### CLI `tidyard report`
- `report [--by category|project|agent] [--json] [--history]
  [--config FILE] [--top N]`: latest scan totals grouped as requested
  (unknown project/agent group under `(unknown)`, never dropped) +
  diff vs previous scan. `--history` lists recorded scans.
- No history yet ⇒ clear message, exit 0.
- **Exit codes:** 0 ok · 1 error · **2 reclaimable-over-budget** —
  only when `reclaimable_budget_bytes` is configured *and* the
  reclaimable estimate strictly exceeds it. Applied to `plan`
  (plan estimate) and `report` (latest snapshot estimate); documented
  in `--help`, README, and config comments. Unset budget = never 2.

## Acceptance evidence
- **67 tests pass** (54 pre-existing + 13 new), clippy `-D warnings`
  clean, `cargo fmt --check` clean.
  - Core: migration from empty (incl. parent-dir creation), insert +
    reopen + read round-trip (items/verdicts/reasons/evidence intact),
    two-scan changing-fixture diff (grown/new/gone/reclaimable exact),
    report JSON shape + numbers identical to recorded totals,
    empty-history message, corrupt-DB clear error, diff/group/budget
    unit tests incl. container exclusion.
  - CLI (real binary, temp home + `TIDYARD_DATA_DIR`): report-before-
    scan message; scan → grow fixture → plan → report diff shows
    growth; `--by project`; `--history` listing; budget=1 ⇒ plan and
    report both exit 2 with OVER BUDGET line; `--no-history` and
    `history_enabled = false` record nothing; corrupt DB ⇒ scan
    exit 0 with warning, report exit 1. Fixture files asserted present.
- Live smoke (temp fixture): scan 8.0 KiB → grow → plan 28.0 KiB →
  report "allocated +20.0 KiB · reclaimable est. +20.0 KiB", category
  change + top mover correct; budget exit codes verified manually too.

## Caveats
- Diff identity is the item id: renaming/moving a project shows as
  gone+new, not a move. Honest, documented.
- Explicit-path scans and discovery scans share one history; roots are
  recorded per scan and shown in `--history`, but diffing unlike scans
  can look dramatic. Report always names both scan ids/roots context.
- Docker items remain top-N truncated (inherited); history inherits it.
- No retention/pruning of old scans yet (DB grows per scan; items are
  small rows — revisit if it ever matters, Phase 5 hardening candidate).
- Windows data-dir layout + bundled-SQLite build untested until
  Phase 7. Cargo-deny still Phase 8 CI.
