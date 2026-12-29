# Phase C results — validation findings fixes (2026-12-29)

Findings from Muhammad's Windows validation run, fixed in order.
Local verification: `cargo test --workspace` 84 tests pass (80 + 4
new), clippy `-D warnings` clean on Linux and
`x86_64-pc-windows-gnu`, `cargo fmt` clean, frontend untouched.
Nothing here has run on Windows yet — re-measure commands at the end.

## 1. Windows scan performance (721k files, 80–89 s)

### Analysis
Per non-empty file, the Windows path paid:
- `GetCompressedFileSizeW` for allocated size (opens the file),
- `cluster_size()`: two String allocations + a global Mutex lock
  (serializing the parallel walker threads),
- `CreateFileW` + `GetFileInformationByHandle` + `CloseHandle` for
  hardlink identity,
- `wide_path()` twice, each round-tripping through a lossy String
  conversion + `format!`,
- `Category::for_path` collecting path components into a Vec,
- a `PathBuf` allocation + long-path hash for the parent-dir map,
- the shared hardlink-set Mutex for every hardlinked file.

### Changes (totals unchanged by construction)
- **Allocated size is arithmetic for ordinary files.** Explorer
  "Size on disk" = stored bytes rounded up to cluster size; for
  uncompressed, non-sparse files stored == apparent, and
  `GetCompressedFileSizeW` returns the file size — so
  `ceil(apparent / cluster) * cluster` is the identical result with
  no syscall. The query still runs for compressed / sparse /
  offline / cloud-recall attributes, where stored can differ.
  Attribute bits come from metadata the walker already fetched.
  Fixture math pinned by unit test (100_000 → 102_400,
  12_345 → 16_384, 10 → 4_096 on 4 KiB clusters — the exact
  validation fixture numbers).
- **Cluster size via thread-local drive-letter cache** — no
  allocation, no cross-thread mutex on the hot path. UNC shapes keep
  the old global-cache path.
- **`wide_path` built directly in UTF-16** — no String round-trip.
- **Category lookup** iterates components with a peekable iterator
  instead of collecting a Vec per file (all OSes).
- **Parent-dir aggregate cache** per walker thread: siblings are
  visited consecutively, so most files skip the PathBuf alloc + hash.
- **Per-thread hardlink seen-set**: repeats skip the shared mutex.
- Hardlink identity still opens every non-empty file. That is the
  remaining per-file syscall trio, kept deliberately: link count is
  only available from an opened handle, and skipping identity for
  "unlikely" files would silently inflate allocated bytes for pnpm
  stores (the exact case validation proved correct: apparent
  15.3 GiB vs allocated 7.7 GiB). Narrowing by category was rejected
  for the same reason — totals must stay honest everywhere.

### Expected effect + re-measure
Two of three per-file file-opens and all per-file allocations/mutex
locks on the allocated path are gone; identity opens remain. Expect
a large improvement, but the honest number comes from Muhammad's
machine (antivirus and NTFS behaviour dominate and cannot be
simulated in the Linux VM):

```powershell
cd D:\Projects\tidyard
git pull
cargo build --release -p tidyard-cli
Measure-Command { .\target\release\tidyard.exe scan "D:\Projects" }
.\target\release\tidyard.exe scan "D:\Projects" --top 10
```

Pass: same totals as validation (721,434 files, apparent 15.3 GiB,
allocated 7.7 GiB — allowing for files changed since), wall time
well under the previous 80–89 s, target < 30 s. If it is still slow,
the next lever is identity-open batching/parallelism, measured
against that number — not guessed.

## 2. Docker build-cache reclaimable (13.2 GiB vs df 10.82 GB)

Semantics: a build-cache record with `Shared: true` is also
referenced by image layers; `docker builder prune` does not free
its bytes while those images exist, and `docker system df`
excludes it from reclaimable. Tidyard counted every unused record.

Fix: reclaimable = unused **and** not shared, in type totals and
therefore in plan estimates. Shared-unused records are labelled
`NEEDS-DECISION` with the reason stated, never planned as reclaim;
total size accounting is unchanged. A caveat line explains the
definition. Fixture test updated: 1.2 GB shared-unused + 0.3 GB
unshared-unused now yields reclaimable 0.3 GB (was 1.5 GB), with
verdict assertions for both shapes. On Muhammad's machine the plan
estimate should now land near df's 10.82 GB (≈10.1 GiB) instead of
13.2 GiB, subject to top-50-per-type mapping.

## 3. vhdx note stretched spaces

The discovery note literal contained runs of spaces from source
wrapping, printed verbatim in plan output. Fixed to single spaces;
regression test asserts no double spaces in the Windows vhdx note.

## 4. Agent-active detection

Design + spike in `docs/agent-active-detection.md`. Shipped:
scanner records `newest_file_mtime_unix`; worktree inspection adds
a `recent-activity` evidence check and a reason line when the
newest file is < 60 minutes old. **Evidence only — no verdict
changes** (that is a safety-rule change needing Muhammad's
approval). Process-cwd (Unix done, Windows unsupported) and
agent session-file signals are designed there, not implemented.
