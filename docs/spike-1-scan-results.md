# Spike 1 — Scan engine results

Date: 2026-12-25 · Environment: Linux VM (4 vCPU AMD EPYC, 7.8 GiB RAM),
rustc 1.101.0 stable, release build. **These are Linux numbers; Windows
validation (NTFS, WebView2 machine, real dev folders) is still required** —
Windows is the primary OS and its allocated-size path is currently a stub
(apparent size; TODO `GetCompressedFileSizeW`).

## What was built

- `tidyard-core`: parallel scanner on the `ignore` crate's `WalkParallel`
  (ripgrep's engine; gitignore/hidden filtering disabled — a storage
  scanner must see ignored build output). Per-thread aggregates merged once;
  categories are path-component labels (outermost known dir wins) and we
  descend into categorized dirs so totals stay exact.
- Accounting: apparent = Σ file lengths (each hardlink counted);
  allocated = Unix `blocks * 512` including directory blocks, hardlinked
  files counted once via `(device, inode)` dedup. Symlinks never followed
  and contribute no bytes. Errors counted, never fatal. Read-only: no
  deletion code exists.
- `tidyard` CLI (clap): `tidyard scan <path> [--json] [--top N] [--threads N]`.

## Synthetic benchmark

8 fake projects, each with `node_modules` (80 pkgs × 60 files), Rust
`target` (1,500 artifacts), `src` (300 files) and a 2 MB `.git` pack:
**52,808 files, 1,593 dirs**, on tmpfs (`/tmp`, 512 MiB cap — an earlier
larger generation filled it and was discarded; sizes were scaled down).

| Check | Tidyard | Reference | Match |
|---|---|---|---|
| File count | 52,808 | `find -type f \| wc -l` = 52,808 | exact |
| Apparent bytes | 112,175,720 | `find -printf %s` Σ = 112,175,720; `du -sb` same | exact |
| Allocated bytes | 258,015,232 | `du -s --block-size=1` = 258,015,232 | exact |
| Wall time (median of 5) | 0.199 s | `du -s` median 0.135 s | ~1.5× du |

Category split was as generated (node_modules 38,400 files / 150.0 MiB
allocated; target 12,000 / 71.4 MiB; .git 8 / 15.3 MiB; other 2,400 /
9.4 MiB). Tidyard is slower than `du` on tmpfs — it does category
classification, per-directory subtree rollup and top-N tracking that `du`
doesn't, and tmpfs metadata is nearly free, which flatters `du`. On a real
disk with cold cache, metadata latency dominates and parallelism should
matter more; that needs measuring on Windows/NTFS and a real SSD.

## Real-world sanity check: `~/workspace`

8,007 files, 3,449 dirs, 20 symlinks, 0 errors, ~0.09–0.17 s
(1.4 GiB apparent / 1.4 GiB allocated — mostly the Rust toolchain and this
project's own `target/`).

- File count exact vs `find` (8,007).
- Allocated: Tidyard 1,470,382,080 vs `du` 1,470,464,000 — difference
  81,920 B = 20 symlinks × 4 KiB blocks that `du` counts and Tidyard
  deliberately skips. Explained, acceptable.
- Apparent: Tidyard 1,455,613,616 vs `du -sb` 1,448,649,017 — `du`
  deduplicates hardlinks in apparent mode too and counts directory entry
  sizes; Tidyard counts each hardlink's length and excludes dir/symlink
  apparent sizes. Semantics differ by design; allocated (the number that
  matters for reclaim) matches modulo symlinks.

## Tests & lints

- `cargo test --workspace`: 7 tests pass (category precedence, humanize,
  totals/categories/top-N on a fixture tree, empty dir, bad paths,
  hardlink dedup, symlink non-following, JSON shape).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo fmt`: applied.
- Dependencies (direct): `ignore` 0.4.35 (Unlicense OR MIT), `serde`
  1.0.230 (MIT OR Apache-2.0), `clap` 4.6.10 (MIT OR Apache-2.0),
  `serde_json` 1.0.157 (MIT OR Apache-2.0), dev-only `tempfile` 3.27.0
  (MIT OR Apache-2.0). Full transitive tree checked via `cargo metadata`:
  every crate offers MIT/Apache-2.0/Unlicense/BSD-style terms (one,
  `r-efi`, is triple-licensed including MIT OR Apache-2.0; it is not in
  the Linux build). `deny.toml` is in place; cargo-deny itself is not
  installed here, so the gate has not been executed yet — run it in CI.

## Known gaps / TODO

- Windows allocated size + hardlink dedup: stubbed (apparent size, no
  dedup). Needs `GetCompressedFileSizeW` / file-id dedup and NTFS testing.
- No stay-on-filesystem option, no config file, no SQLite history yet
  (v0.1 items).
- Category detection is name-based only: a random folder named `target`
  or `build` will be labelled as such. Labels are not verdicts; the
  classifier spike adds proof (git state, process checks, …).
- Per-directory path maps keep every directory path in memory; fine at
  this scale, revisit for million-dir trees.
- GUI (`app/`) is a documented skeleton only — no Tauri scaffold yet.
