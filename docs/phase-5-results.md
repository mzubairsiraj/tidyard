# Phase 5 results — CLI v0.1 complete + hardening

Date: 2026-12-26 · Environment: Linux VM (4 vCPU, 8 GiB RAM, root user),
release build. Windows validation remains Phase 7.

## CLI completeness

Commands: `scan`, `plan`, `report`, `config show|path`, `docker`,
`worktrees`, **`doctor` (new)** — `--json` on every command now
(`config path --json` added), `--help` has examples + exit-code
documentation, `--version` present. `docs/cli-reference.md` generated
from actual `--help` output; README CLI section cross-checked.

**Doctor decision: included** (read-only, low-risk). Checks git
present+version, home, config validity, configured roots exist,
history data dir writable (probe file in Tidyard's own dir, removed
immediately), Docker reachable. Docker down / missing roots = warning
(exit 0); invalid config / unwritable data dir / missing git = failure
(exit 1). Verified live in this VM: git ✓, config ✓, roots !,
data dir ✓, docker ! (no daemon here).

## Hardening fixes found by fuzz-ish probing

| Input | Before | After |
|---|---|---|
| `--threads 99999` | hung >10s spawning walkers | clamped to 256, instant |
| `--top 999999999` | overflow risk in trim math | clamped to 10,000, saturating math |
| usage errors (bad flag/command) | exit 2 (collided with over-budget) | exit 1; 2 only for budget |
| `tidyard scan . \| head` | panic (EPIPE), exit 101 | SIGPIPE default restored, clean |
| scan nonexistent / broken-symlink root | `io error: …` without path | `cannot scan <path>: …`, exit 1 |
| config `min_age_days = 999999999`, `roots = [""]` | accepted silently | clear invalid-config error |
| config negative/unknown fields | already clear errors | unchanged, now test-covered |

Also verified: file-as-root, empty dir, unicode/space paths,
not-a-repo, corrupt history DB (Phase 4), Docker unreachable.
Unreadable-dir behaviour could not be exercised here (VM runs as
root, chmod 000 still readable); scanner counts permission errors
rather than failing (Spike 1 design, unchanged).

## History retention

`history_retention` config (default 100, valid 1..=10000). After each
insert, older scans are pruned in the same transaction; items/plans
follow via `ON DELETE CASCADE`. Tested: 5 scans at retention 2 ⇒
exactly the newest 2 remain, latest loads fully.

## Benchmark (200,000 files)

Synthetic yard: 100 projects × `node_modules` (20 pkgs × 100 files ×
512 B) = 200,000 files, 782 MiB allocated, on the VM disk (148 GiB
free; `/tmp` tmpfs is only 512 MiB, so the tree lived in the
workspace and was deleted afterwards). Median of 3, release build,
peak child RSS via `getrusage`:

| Command | Before fix | After fix | Peak RSS |
|---|---|---|---|
| `scan --discover --json` | 3.84 / 3.77 / 3.82 s | 2.87 (cold) / 0.73 / 0.69 s | 34 → 12 MiB |
| `plan --json` | 4.10 / 3.91 / 4.40 s | 0.71 / 0.70 / 0.70 s | 36 → 12 MiB |
| `du -sb` (apparent only) | 0.49–0.54 s | — | — |
| `scan <path>` (raw scanner) | 0.69–0.77 s | — | — |

Root cause: discovery scanned with `top_n = 10_000` while the
scanner trimmed its top-files list at a fixed 8,192 entries —
repeatedly sorting ~200k entries per thread for a list discovery
never displays. Fix: `ScanOptions.include_top_files` (discovery and
worktree sizing turn it off) + trim threshold scales with `top_n`.
Totals unchanged (100 node_modules items, apparent 102,400,000 B =
`du -sb` exactly, allocated 819,200,000 B). Discovery is now within
noise of the raw scanner; remaining gap vs `du` is category/verdict
accounting `du` doesn't do.

Caveats: single synthetic shape (many small files, warm cache after
first run), Linux only, 4 vCPU. A 500k-file tree was not attempted —
200k already exposed the hotspot; re-benchmark on Windows in Phase 7.

## Tests

74 pass (67 prior + 7 new: config validation, retention pruning,
CLI hardening ×5). Clippy `-D warnings` clean, fmt clean.
No new dependencies.

## Caveats carried forward

Windows paths/process check/allocated size (Phase 7), cargo-deny
execution (Phase 8), Docker contexts not read, squash-merge
false-KEEP. GUI is Phase 6.
