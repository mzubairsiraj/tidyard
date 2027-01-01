# Tidyard v0.2 Phase 1 — Quarantine engine: design note

Status: design written before implementation (2027-01-01), on branch
`feat/v0.2-phase-1-quarantine`. **Updated after the Phase 1 review
rejection**: the state machine below includes the review-fix phases
(`verified` / `deleting-source`, `restore-verified` /
`restore-deleting-payload`, persisted restore destination) and the
hardening for findings C1–C3, H1–H6, M1–M6, M9, M10. **Updated again
after the round-2 re-check rejection (N1–N5)**: manifest schema v2
with per-file SHA-256, hash-verified cleanup decisions in
`restore-deleting-payload`, `.`/`..` manifest-path rejection plus
canonical-parent guards in cleanup, `restore-deleting-payload`
persisted before any cleanup payload deletion, and one-level-at-a-
time `create_parent` that never creates inside a symlink-diverted
ancestor. **Updated after the round-3 approve-with-fixes review**:
backslash in a Unix-absolute `original_path` is a literal filename
character (a real `a\..\b` ancestor round-trips) while Windows-shaped
paths still split on both separators, and the intent manifest is
validated against the manifest rules before anything moves; a
recovery-aside record is cleared only when its parent is intact and
the aside was reported or is provably absent (diverted/missing
parent keeps the record plus a problem); a damaged-payload purge
reports actual inventoried bytes (or 0 when uninventoriable) in the
report and audit, never the manifest sizes. Implements Phase 1 of
`docs/v0.2-plan.md` (§§1–4) under the safety rules of §2 and
`docs/safety-model.md`. Engine only: no UI, no CLI clean command, no
executor wiring (Phase 2). Nothing here decides *what* may be cleaned —
the classifier/executor re-proof decides that; this engine only moves
an already-approved filesystem item reversibly, or refuses.

Decisions used (plan §10 defaults): **D1** retention 14 days,
configurable 1–90. **D2** quarantine root is the OS data dir +
`quarantine` (Windows `%LOCALAPPDATA%\tidyard\quarantine`, Linux XDG
data dir, macOS Application Support), via the existing
`history::data_dir()` logic, configurable override.

## 1. Shape

New module `crates/tidyard-core/src/quarantine.rs`, one public type:

```rust
QuarantineEngine::open(root, history_store, options) -> Result<Engine>
engine.quarantine_item(request)        -> Result<QuarantinedItem>
engine.quarantine_batch(requests)      -> BatchOutcome   // skips, never aborts
engine.list()                          -> ListOutcome    // items + problems
engine.restore(uid, restore_options)   -> Result<RestoredItem>
engine.purge(uid)                      -> Result<PurgedItem>   // explicit "delete now"
engine.purge_expired(now_unix)         -> PurgeOutcome  // only expired
engine.rebuild_db()                    -> Result<RebuildReport>
engine.cleanup_incomplete()            -> CleanupReport // also run by open()
engine.total_bytes()                   -> u64           // active apparent bytes
```

`QuarantineRequest` carries `path`, `item_id`, `category` key,
`verdict` label, optional `batch_id` — recorded in the manifest/audit
as the evidence snapshot the caller approved. The engine does not
re-classify (Phase 2 executor re-proves before calling).

`QuarantineOptions` is the test/config seam: `retention_days`,
`reclaim_enabled`, `now_unix` (injected clock; `None` = system time),
`force_cross_volume`, `available_bytes_override`, fault-injection
points (`AfterCopyBeforeDelete`, `AfterVerifiedBeforeDelete`,
`AfterPartialSourceDelete`, `AfterMoveBeforeActivate`,
`AfterRestoreIntentBeforeMove`, `DuringCleanupRestorePayloadDelete`) and an adversarial hook
(`AfterCopy` / `BeforeRename`) used only by tests to simulate
crashes, mid-copy mutation, and destination races. Production callers use
`QuarantineOptions::from_config(&Config)` + defaults.

## 2. Store layout and manifest

```
<root>/<batch_id>/<uid>/manifest.json
<root>/<batch_id>/<uid>/payload        <- the moved file/dir/link itself
```

- `batch_id`/`uid` are generated tokens (`[A-Za-z0-9_-]`, time +
  counter + pid; no new dependency). Caller-supplied batch ids are
  validated against the same alphabet. The payload name is fixed
  (`payload`) so original names (long, unicode, reserved) never affect
  the store layout; the original name lives in the manifest.
- `manifest.json` (schema **v2**) is the **source of truth**. Fields:
  schema version, uid, batch id, item id, category, verdict,
  `original_path`, `moved_at_unix`, `expires_at_unix`, status
  (`incomplete` | `verified` | `deleting-source` | `active` |
  `restoring` | `restore-verified` | `restore-deleting-payload` |
  `purging`), `restore_destination` (exact destination of an
  in-progress restore, persisted before moving, keep-both name
  included), `recovery_aside_path` (planned partial-restore aside
  name, persisted before the rename),
  `apparent_bytes`, `allocated_bytes`, `file_count`, `dir_count`,
  `symlink_count`, `hardlink_files` (files with link count > 1),
  `hardlinks_broken` (cross-volume copy could not preserve a link to
  outside the tree), `cross_volume` (how it was moved), and `entries`:
  every node in the tree as `{rel_path, kind, size, link_target?,
  hardlink_count?, sha256?}` with `rel_path = "."` for the payload
  root. Every **file** entry carries the SHA-256 (lowercase hex) of
  its content at quarantine time (N5), recorded before the intent
  manifest is written; a file that cannot be read, or changes size
  while hashing, refuses the quarantine with the source intact.
  Schema v1 manifests (no stored hashes) are still read for backward
  compatibility: their content is **unverified**, never assumed
  identical — `list()` flags them `unverified`, restore proceeds
  with `content_verified = false` plus a warning, and cleanup
  hash-compares both copies directly when both are complete.
  Manifest writes are write-temp-then-rename in the same directory.
- The DB `quarantine` table mirrors manifests (existing v1 table;
  schema migration **v2** adds a `uid` column + unique index, and an
  audit `detail_json` column — the v1 columns alone cannot key a row
  to a manifest or hold an evidence snapshot; migration tested from a
  hand-built v1 DB). DB disagreement is resolved in favour of disk:
  `rebuild_db()` deletes non-terminal rows and re-inserts them from
  manifests; terminal rows (`restored`/`purged`) are history and kept.
  Losing the DB entirely therefore loses only history, never undo.
- Payload location is **derived** from the manifest's own directory,
  never read from manifest content. A tampered manifest cannot point
  purge/restore at an arbitrary path.
- `list()` verifies every active payload's shape and stored hashes
  and flags `payload_status` as `verified` / `unverified` (legacy
  v1) / `damaged` (shape or content mismatch, also a problem entry;
  the item stays listed and purgeable, restore refuses it). A
  missing payload is a problem and not listed as undoable.

## 3. Quarantine flow

1. **Kill switch first.** `reclaim_enabled = false` in config or
   `TIDYARD_NO_CLEAN` set (any value except an explicit
   `0`/`false`/`no` — including empty or non-UTF-8, fail-safe, M9) ⇒
   every mutating entry point (quarantine, restore, purge, expiry
   purge, **and `rebuild_db`**, which mutates the DB) refuses with a
   plain message and an audit row. `list`/measure stay available
   (read-only). Default: enabled (plan §3).
2. **Validate the source** (refuse = skip with reason, audit row):
   - must exist (`symlink_metadata`; a dangling symlink is a valid
     item — the link itself is quarantined);
   - absolute path; parent canonicalised, final component *not*
     resolved (quarantining a symlink moves the link, never target);
   - not a filesystem/drive root, not the home directory itself, not
     the quarantine root, not inside it, not an ancestor of it, not
     the history DB or an ancestor of it;
   - not a system location: Unix `/`, `/etc`, `/usr`, `/bin`, `/sbin`,
     `/lib`, `/lib32`, `/lib64`, `/libx32`, `/boot`, `/dev`, `/proc`,
     `/sys`, `/root`, `/private/etc`, `/private/var` (except
     `/private/var/folders`, macOS temp), `/var/lib`, `/var/db`
     (exact or under), plus exact `/var`, `/opt`, `/home`, `/Users`,
     `/private`; not the home directory **or any ancestor of it**
     (M5). Windows shapes are parsed string-wise on every OS so
     manifests validate identically everywhere (H4): drive root,
     `C:\Windows`, `\Program Files`, `\Program Files (x86)`,
     `\ProgramData`, `\System Volume Information`, `\$Recycle.Bin`,
     `\Recovery` (exact or under, case-insensitive), including via
     UNC (`\\server\share\Windows\...`) and extended-length
     (`\\?\C:\Windows\...`) prefixes; device/volume-GUID paths
     (`\\.\...`, `\\?\Volume{...}\...`) are refused outright
     because they cannot be proven non-system. Reclaimable items
     never live there; when in doubt, refuse;
   - every ancestor of the canonicalised parent and the final name
     are valid UTF-8 (the manifest stores the path as text; a
     non-UTF-8 ancestor would be mangled and restore would target
     the wrong folder — M6), and every name in the tree is
     representable on every OS (no drive/ADS colon, reserved device
     name, or trailing dot/space — H4);
   - kind is file, directory, or symlink/junction. Anything else
     (fifo, socket, device) is refused — it cannot be copied/verified
     honestly.
3. **Inventory** the tree without following symlinks (sorted
   `read_dir` recursion). Any unreadable entry ⇒ whole item skipped
   (unknown is never moved). Record entries, apparent bytes (file
   lengths), allocated bytes (Unix `blocks*512`; Windows stored size
   rounded to cluster, as in `scan.rs`; hardlinked files counted once
   per `(device, inode)` / `(volume, file index)`), counts, link
   targets, hardlink counts, and the SHA-256 of every file (N5;
   unreadable or size-changing file ⇒ refuse before moving).
4. **Validate, then write the intent manifest** with status
   `incomplete` *before* touching the source, so a crash always
   leaves an explanation. The constructed manifest must first pass
   the same validation every later read applies (§7); if it would
   not, refuse with the source intact instead of moving the item
   and stranding it behind a "corrupt" manifest.
5. **Move:**
   - *Same volume* (Unix: same `dev()`; Windows: same volume serial
     via `winapi::file_identity`; unknown ⇒ treated as cross-volume):
     atomic **no-replace rename** (H1) — Linux
     `renameat2(RENAME_NOREPLACE)`, macOS `renamex_np(RENAME_EXCL)`,
     Windows `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`. A
     destination that appears after the existence check is never
     overwritten; the rename fails as a conflict. Platforms/kernels
     without the primitive refuse rather than fall back to a racy
     check-then-rename. If rename fails with a sharing/locked error
     (Windows `ERROR_SHARING_VIOLATION` 32 / `ERROR_LOCK_VIOLATION`
     33; also `PermissionDenied` on Windows) ⇒ skip whole item,
     report "an app is using this right now", remove the intent
     manifest, audit. Never force handles, never delete-on-reboot.
     Other rename errors: `CrossesDevices` falls through to the copy
     path; anything else skips the item. Raw OS error 17 is
     `ERROR_NOT_SAME_DEVICE` **only on Windows** — on Unix it is
     `EEXIST` from the no-replace rename and routes to conflict,
     never to the copy path.
   - *Cross volume:* free-space pre-check first (available bytes on
     the quarantine volume — Unix `statvfs` via `libc`, already a
     workspace dependency; Windows `GetDiskFreeSpaceExW` via
     `winapi::disk_space`; unknown free space ⇒ refuse, unknown is
     never safe). Required = apparent bytes + margin (1 MiB or 1%,
     whichever larger). Insufficient ⇒ refuse before copying anything.
     Then copy → verify → delete source, in that order:
     copy recreates dirs, files (streamed, SHA-256 of source bytes
     computed while copying — hand-rolled, known-vector tested, no
     new dependency), symlinks as links (never followed; Windows
     reparse points recreated as symlinks, which may need privilege —
     failure skips the item with source intact), hardlinks *within*
     the tree re-linked to the first copy; links to outside the tree
     become independent copies and `hardlinks_broken` is recorded.
     Verify: re-inventory the copy (entries, kinds, sizes, link
     targets must match the manifest) and re-hash every copied file
     against its source hash **and** the manifest's stored hash
     (catches a source that changed between quarantine-time hashing
     and the copy). Then, in order: persist status
     `verified` (copy proven, source deletion **not** started);
     re-inventory + re-hash the **source** and compare entries,
     sizes, link targets, mtimes, modes, hardlink counts and
     content hashes against what was copied — any change aborts
     with both copies kept and nothing deleted (H5, the copy is
     kept as an active item); persist status `deleting-source`;
     only then delete the source tree (links deleted as links).
     If source deletion itself fails (e.g. locked), the copy is
     rolled back **only** when the source is proven still complete
     and content-identical to it; a partial source means the copy
     is the only complete version and is kept (C1). Any failure
     before source deletion: source intact, copy left under its
     persisted phase for cleanup (§6), item reported skipped.
6. **Verify + activate:** payload shape **and stored hashes** must
   match the manifest (rename path included). Mismatch ⇒ manifest
   stays in its persisted phase, error reported, nothing deleted
   (recovery promotes a shape-complete payload and `list()` flags
   it `damaged`).
   Match ⇒ manifest status `active`, DB row inserted, audit row
   (`quarantine`, verdict, bytes labelled apparent, result ok).
   DB-mirror or audit failure **after** the move is a warning on
   the returned item, never a reported operation failure — the
   manifest is truth (M2).

Original deletion happens **only** as step 5's post-verify source
delete on the cross-volume path. There is no other delete of user
data in this phase; permanent deletion is purge (§5) only.

## 4. Restore flow

- Look up by uid from manifests (not DB). Validate manifest (§7).
- Destination = manifest `original_path`, re-validated with the same
  path-safety rules as a source (a tampered manifest cannot restore
  into a system dir, the quarantine store, home root, …).
- If the original parent now resolves elsewhere (symlink swapped
  in since quarantine; stored parent was canonical), refuse.
- Payload content is verified against the stored hashes before
  moving (N5): a damaged payload is refused and kept quarantined
  (purge still works), never restored and finalised as the
  original. Legacy v1 payloads restore unverified with a warning.
  The restored tree is verified the same way before the manifest
  is removed.
- Destination exists (including as a dangling symlink) ⇒ refuse,
  never overwrite (no-replace rename, H1). 
  `RestoreOptions.on_conflict = RenameKeepBoth`
  instead restores to `<name>.tidyard-restored-<uid-short>` (then
  `-2`, `-3`, …) — the GUI "keep both" choice (Phase 5); default is
  refuse. Parent missing ⇒ refuse unless
  `create_parent = true`, which recreates the parent chain — but
  only after payload existence and destination conflict have been
  checked. The chain is created **one level at a time**: every
  existing ancestor must canonicalise to exactly its recorded
  prefix before anything is created below it, and each created
  level is re-checked, so a symlink-diverted ancestor is refused
  *before* any directory is created inside its target (N4; the old
  `create_dir_all`-then-check created them first). A parent that
  cannot be canonicalised is refused, not waved through (M5).
- Manifest status set to `restoring` **with the exact chosen
  destination persisted** (`restore_destination`, keep-both name
  included) before moving (C3; crash semantics in §6). Move back:
  no-replace rename if same volume, else the same phased
  copy-verify-delete as quarantine, mirrored as
  `restore-verified` → `restore-deleting-payload` (free-space
  pre-check on the destination volume; the payload is the "source"
  and is deleted only after a verified copy, and never rolled back
  once payload deletion may have started). A payload that changes
  during the copy aborts keeping both copies. Locked
  destination-side errors skip with plain reason; payload and
  `active` status restored on failure. `RestoredItem` reports
  `hardlinks_broken` (broken at quarantine or at restore) and any
  post-move DB/audit warnings (M2/M10).
- Success: manifest directory removed, DB row status `restored`,
  audit row. Restore is byte-identical: rename preserves everything;
  copy path preserves contents, structure, empty dirs, symlink
  targets, permissions (`fs::copy` + dir perms applied after
  children). Not preserved on cross-volume copy, documented honestly:
  mtimes, ownership, xattrs/ACLs, sparse/compressed layout, and
  hardlinks to outside the tree (recorded in the manifest).

## 5. Purge and expiry

- `purge(uid)`: explicit "delete now" for one active item. Status →
  `purging`, delete payload tree (symlinks deleted as links, never
  followed — on Unix via `openat(O_NOFOLLOW)`/`unlinkat` directory
  fds, so a dir swapped for a symlink mid-delete cannot redirect
  deletion; read-only entries inside the tree get one retry after
  clearing the read-only bit / adding owner-write. A symlink target
  is **never** chmodded and a parent outside the tree is never
  chmodded — H3), remove manifest dir, DB status
  `purged`, audit with bytes labelled apparent (plus allocated in
  the detail). Report includes `may_free_zero_bytes` **only** when
  no solely-owned allocated bytes exist (every allocated byte still
  has hardlinks outside the tree, or the tree is empty); a mixed
  tree frees real bytes and says so (M10). A **missing payload**
  reports honestly (N5): `payload_missing = true`, apparent and
  allocated bytes 0, `may_free_zero_bytes = true`, a warning, and
  audit bytes 0 — never the manifest's recorded sizes as if freed;
  the manifest record is still removed. A **damaged payload**
  (shape/content mismatch or unreadable) purges with a warning and
  `payload_damaged = true`, reporting the **actual inventoried**
  apparent/allocated bytes in the report and audit — a
  shrunk/grown/partial payload never claims the manifest's
  recorded sizes as freed — or 0/0 with `may_free_zero_bytes = true`
  when the damaged payload cannot be inventoried at all (unknown
  is never claimed as freed). Finishing an interrupted purge in
  cleanup audits the same measured count. A leftover
  recovery-aside record is reported as a warning before the
  manifest is removed. Post-delete DB/audit failures are warnings, not
  failures (M2). Audit byte counts saturate at `i64::MAX` instead
  of wrapping negative for tampered huge sizes.
- `purge_expired(now)`: purges **only** `active` items with
  `expires_at_unix <= now`; unexpired and incomplete items are never
  touched. Per-item failures are collected, not fatal; each purge and
  each failure is audit-logged, and store problems seen while
  scanning (corrupt/unreadable/duplicate manifests) are returned in
  the outcome, never silently skipped (M3). Retention comes from config
  (`quarantine_retention_days`, default 14, validated 1–90) and is
  baked into each manifest at quarantine time, so changing config
  never retroactively expires existing items.
- Purge/expiry are mutating entry points: kill switch refuses them
  too (a disabled reclaim must not silently delete the undo copies).

## 6. Fault cases and recovery (`cleanup_incomplete`, run by `open`)

Core rules (review C1/C2/H6, round 2 N1–N3): **existence is not
identity, and shape is not identity either** — when both copies
exist, recovery hash-compares content (against the manifest's
stored hashes, or copy-vs-copy for legacy v1); a
differing/recreated copy means both copies are preserved. Once
`deleting-source` is persisted the verified payload is
authoritative and recovery **never deletes it**; in
`restore-deleting-payload` the payload is deleted only when the
destination is *proven* to hold the original content (stored-hash
verified, or legacy payload-complete-and-hash-identical, or legacy
payload already gone) — a same-shape recreated destination keeps
both copies (N1). Cleanup persists `restore-deleting-payload`
**before** deleting any payload, including from the
`restoring`/`restore-verified` identical-copies branch, so a crash
mid-cleanup-delete recovers in the payload-deletion branch instead
of renaming the verified destination aside and reactivating a
partial payload; a partial payload beside a hash-verified complete
destination is likewise finalised, never renamed aside (N3).
Before cleanup renames a destination aside, drops an intent, or
deletes a payload/finalises based on the recorded original or
destination, that path's parent must still canonicalise to exactly
the stored parent; a symlinked/diverted parent keeps everything
and reports a problem (N2). A failed verify is never finalised as
success. Every cleanup failure (delete, manifest write, DB mirror,
audit) is surfaced in `CleanupReport.problems`, never swallowed
(M3); aside locations are also returned structured in
`CleanupReport.recovery_aside_paths`, including an aside left by an
earlier cleanup that crashed before reporting it. An aside record
is cleared only when its parent still canonicalises to the
recorded parent **and** the aside was reported there or is
provably absent there; a diverted (symlink-swapped) or missing
parent proves nothing — the partial copy may still sit in the real
folder, hidden behind the diversion — so the record is kept on
the item (active/promoted/reverted) with a problem, and
drop-intent/finalise/delete-payload refuse until it can be
reported or proven absent. Explicit purge and successful restore
report the recorded location (unconfirmed when the parent is
diverted/missing) as a warning before the manifest is removed.

| State found | Meaning | Action |
|---|---|---|
| `incomplete`/`verified`, payload missing, source exists | crash before copy/rename | drop intent manifest, audit `cleanup`. |
| `incomplete`/`verified`, both exist, content-identical (hash) | crash before source deletion | drop duplicate copy + manifest; source intact. |
| `incomplete`/`verified`, both exist, content differs, payload matches manifest | original recreated/changed after the move, or legacy partial source delete | **promote payload to `active`, leave original untouched**, report problem. Both preserved. |
| `incomplete`/`verified`, both exist, payload mismatched, source hash-verified (or legacy shape-whole with shape-partial copy) | partial/damaged copy | drop partial copy + manifest; source intact. |
| `incomplete`/`verified`, source missing, payload matches | crash after rename / after source delete, before activation | promote to `active`, DB row, audit `recover`. |
| `incomplete`/`verified`, neither matches / unreadable | unknown damage | keep everything, report problem, never delete. |
| `deleting-source`, payload matches (source present or not) | crash during/after source deletion | **promote payload to `active`; never delete it.** Source remains (if any) left in place + problem reported (they may include recreated files). |
| `deleting-source`, payload missing/mismatched | unknown damage | keep everything, report problem. |
| `restoring`/`restore-verified`, payload exists, persisted destination missing | crash before move (or destination already renamed aside by a crashed cleanup) | report any persisted aside location that exists in an intact parent (diverted/missing parent: keep the aside record + problem), revert to `active`, clear destination, audit. |
| `restoring`/`restore-verified`, payload missing, destination exists **and content-matches manifest** (stored hashes; legacy shape) | crash after move | finalise as restored. |
| `restoring`/`restore-verified`, payload missing, destination mismatches | verify failure / damage | keep manifest, report problem; **not** finalised. |
| `restoring`/`restore-verified`, both exist, content-identical (hash) and destination matches manifest hashes | crash after verified copy, before payload delete | persist `restore-deleting-payload`, then delete payload, finalise as restored (N3). Both copies damaged identically ⇒ keep both, problem. |
| `restoring`/`restore-verified`, both exist, content differs, destination hash-verified vs manifest | crash mid-cleanup payload delete (partial payload) or damaged payload | persist `restore-deleting-payload`, finish deleting payload, finalise; destination never renamed aside (N3). |
| `restoring`/`restore-verified`, both exist, content differs, payload whole, destination not verified | partial/different destination | persist aside name, rename destination aside (`<name>.tidyard-partial-<uid>`, no-replace), never delete it; revert to `active`; report aside location. |
| `restoring`/`restore-verified`, both exist, payload partial/damaged and destination unverified | unknown damage | keep both, report problem; never reactivate a partial payload as whole. |
| `restore-deleting-payload`, destination proven original content (stored-hash verified; legacy: payload gone, or payload complete + hash-identical to destination) | crash during/after payload deletion | finish deleting payload if present, finalise as restored. |
| `restore-deleting-payload`, destination recreated/different/unknown (incl. same-size different content, payload complete) | destination is not the verified copy (N1) | **keep both copies, payload NOT deleted**, report problem. |
| `restore-deleting-payload`, destination missing/mismatched, payload partial | unknown damage | keep everything, report problem. |
| `purging`, payload present | crash during purge | finish deleting payload, finalise as purged, audit actual apparent bytes (manifest sizes only when the payload verifies; damaged ⇒ inventoried bytes or 0). Report any aside location first. (User already asked for permanent deletion.) |
| `purging`, payload missing | crash after payload deletion | finalise as purged, audit **0 bytes** (nothing freed by cleanup). |
| `active`, payload missing | damage | report problem; item not listed as undoable. |
| `active`, leftover `recovery_aside_path`, parent intact | earlier cleanup crashed after renaming aside, before reporting | report aside location if it exists (problem + `recovery_aside_paths`), clear the record once (also when provably absent). |
| `active`/`restoring`, leftover `recovery_aside_path`, parent diverted or missing | aside may still be in the real folder, hidden behind the diversion | **keep the aside record**, report a problem naming the recorded location; report + clear on a later run once the folder is back. |
| corrupt/unparseable/duplicate-uid manifest, symlinked batch/item dir or `manifest.json`, unreadable store entry | tampering or disk damage | problem in `list()`/cleanup report; no action taken on it, ever, automatically. Duplicate uids: **none** of the copies may be acted on. |
| DB missing/corrupt rows vs manifests | DB loss | `rebuild_db()` from manifests; manifests win. Kill switch gates `rebuild_db` (it mutates the DB). |

Single-writer assumption: one engine process at a time per store;
cleanup at `open` assumes no other process is mid-move in the same
store. Phase 2 executor/app must serialise access (app single
instance / CLI-vs-GUI check) — no lock file in Phase 1.

Batch behaviour: `quarantine_batch` processes items independently —
one locked/refused/failed item is skipped with a plain reason, the
rest proceed; the outcome lists both. A batch never leaves a
half-moved directory without a manifest explaining it (§3 step 4).

## 7. Adversarial manifest handling

Manifests are data on disk and are validated before any use:
schema version known (1 or 2; v2 file entries must carry a
well-formed SHA-256, dir/symlink entries must not, v1 hashes are
optional-but-validated); uid/batch tokens well-formed and matching
the directory names they were found in; `original_path`,
`restore_destination`, and `recovery_aside_path` contain **no `.`
or `..` component** (N2 — stored paths are canonical-parent
absolute paths and never legitimately contain one). Separator
rules follow the path's shape: Windows-shaped paths (drive, UNC,
verbatim, rooted, `//` network-style) and relative paths split on
both `/` and `\`, so `C:\Users\..\evil` is rejected on any OS; a
single-slash Unix-absolute path splits on `/` only, because
backslash there is an ordinary filename character — a real Unix
ancestor literally named `a\..\b` is one component and must
round-trip, not strand the payload behind a "corrupt" manifest
(such a path is not absolute on Windows, so path safety refuses
it there). The intent manifest is validated against these same
rules before anything moves, so a source that cannot be recorded
safely is refused with the source intact; `original_path` absolute and passing §3 path safety;
`restore_destination` is either the
original path or its keep-both name beside it, and
`recovery_aside_path` a partial-aside name beside it (a tampered
manifest cannot redirect recovery); every entry `rel_path`
relative, no `..`, no absolute/prefix/drive/ADS-colon components
(`C:/x`, `C:x`, `a:b`, `//server/share` all rejected, H4), every
component a cross-OS-safe name, no duplicates, root entry present,
every non-root entry's parent a dir entry (no walking through a
symlink entry); sizes/counts consistent with entries (summed with
saturating arithmetic — huge tampered sizes cannot overflow);
status known; expiry after move time. Any violation ⇒ that item is
a reported problem and restore/purge/cleanup refuse to act on it.
Payload paths are always derived internally (§2), so `../` in a
manifest cannot redirect a delete; and cleanup's canonical-parent
guard (§6, N2) stops a symlinked parent from redirecting
rename-aside / drop-intent / delete-payload / finalise.

## 8. Config additions

```toml
reclaim_enabled = true            # kill switch (plan §3); default on
quarantine_retention_days = 14    # D1; validated 1..=90
# quarantine_dir = "..."          # D2 override; default data_dir/quarantine
```

Plus env: `TIDYARD_NO_CLEAN` (kill switch, wins over config; set to
anything except explicit `0`/`false`/`no` — empty/non-UTF-8 counts
as set, fail-safe) and
`TIDYARD_QUARANTINE_DIR` (root override, for tests/support; config
`quarantine_dir` wins over env, explicit engine root wins over both).
Existing configs keep working (all new fields defaulted).

## 9. Windows specifics (cfg(windows), runtime-unverified this phase)

- Locked files: sharing/lock violation raw OS errors 32/33 (and
  `PermissionDenied`) during rename/copy/delete ⇒ skip-and-report
  "an app is using this right now". Whole item skipped (plan default;
  no partial-tree quarantine). Never force-close handles, never
  schedule delete-on-reboot.
- No-replace rename via `winapi::move_file_no_replace`
  (`MoveFileExW`, flags 0: no replace, no copy fallback — a
  cross-volume failure returns `ERROR_NOT_SAME_DEVICE` and the
  verified copy path takes over). Manifest directory fsync is
  Unix-only (no std Windows equivalent; deferred, file fsync still
  applies). Delete-tree on Windows is path-based with symlink
  re-checks (the Unix fd-based `unlinkat` walk has no direct std
  equivalent; deferred).
- Volume identity via `winapi::file_identity` serial; free space via
  `winapi::disk_space` (available-to-caller). Long paths: payload
  paths are short by construction; source/destination paths go
  through `std::fs` (which handles `\\?\` where the caller provides
  it) — consistent with existing `winapi::wide_path` handling for
  the FFI calls. Junctions: `symlink_metadata` + `read_link` see the
  link; rename moves the junction itself; cross-volume recreation
  makes a symlink (documented semantic change, may need privilege).
- A `#[cfg(windows)]` locked-file test (open with no sharing, expect
  skip) is included for Muhammad's Windows validation; it cannot run
  in this Linux VM. Windows code is compile/clippy-checked against
  `x86_64-pc-windows-gnu` where the target is installed.

## 10. Tests (all tempdir-based; no real user paths)

Integration (`crates/tidyard-core/tests/quarantine.rs`) + unit tests
in-module (SHA-256 vectors, token/path validation, manifest
validation, config validation, v1→v2 migration):

- round-trip: nested tree (empty dirs, unicode names, empty file,
  binary content) quarantine → source gone, list shows it → restore
  → byte-identical tree (contents + structure compared recursively);
  single file; empty directory.
- cross-volume simulated (`force_cross_volume`): round-trip
  byte-identical; hardlink within tree stays linked; symlink inside
  tree restored as link to same target, target untouched.
- insufficient space (`available_bytes_override` tiny): refusal,
  source intact, no manifest/payload left active.
- restore destination exists: refusal, payload still quarantined;
  keep-both rename succeeds; parent missing: refusal, then
  `create_parent` succeeds.
- expiry: injected clock; only expired purged, unexpired untouched;
  explicit purge of unexpired works; purge report hardlink honesty.
- DB loss: delete DB file, reopen, `rebuild_db`, list + restore work.
- kill switch: config flag and env var refuse quarantine/restore/
  purge; list still works; audit rows written for refusals.
- symlink item itself: quarantining a symlink moves the link, target
  untouched; restore recreates link. Dangling symlink round-trip.
- partial failure: batch with one good + one missing/refused item ⇒
  good quarantined, bad skipped with reason, audit rows for both.
- fault injection: crash after copy before source-delete ⇒ reopen
  cleans partial, source intact; crash after rename before
  activation ⇒ reopen recovers to active, restore works.
- path safety refusals: quarantine root itself, inside it, ancestor
  of it, home root, `/etc`-style system path, relative path,
  nonexistent path.
- adversarial: manifest with `../` entry, tampered original_path into
  system dir, uid/dir mismatch, corrupt JSON ⇒ listed as problem,
  restore/purge refuse, nothing outside the store touched.
- audit completeness: every operation above (success, skip, refusal,
  purge, expiry, cleanup, recover) leaves an audit row; asserted via
  the history store.
- Windows-only (cfg): locked-file skip test for validation runs.
- Review-fix adversarial tests: partial source delete keeps the
  verified copy (C1); verified-phase identical duplicate rolls back
  (C1); recreated original after rename / after verified copy
  preserves both (C2); keep-both destination persisted and recovered
  after copy-crash and intent-crash (C3); raced destination is never
  overwritten (H1, hook); symlinked batch/item/manifest/tmp refused
  (H2); purge never chmods a symlink target (H3); drive/UNC/ADS
  manifest and system-path shapes rejected (H4, unit); source
  mutation mid-copy aborts keeping both (H5, hook); restoring
  both-exist different-content renamed aside + reverted, and
  verify-failure not finalised (H6); small-file free-space overhead
  (M1); DB/audit failure after mutation is a warning (M2, unit);
  duplicate uid + stray store entry + `purge_expired` problems
  surfaced (M3); `/private/var`, `/lib32`, home ancestors (M5, unit);
  non-UTF-8 ancestor refused (M6); `rebuild_db` kill-switch gated
  and empty/non-UTF-8 env disables (M9); mixed-hardlink
  `may_free_zero_bytes`, `RestoredItem.hardlinks_broken`, audit
  `bytes_kind` label (M10); manifest size overflow saturates.
- Round-2 adversarial tests (N1–N5): `restore-deleting-payload`
  with a same-size recreated destination preserves both copies,
  then finalises once the destination holds the original content
  again (N1, incl. legacy-v1 copy-vs-copy hash comparison);
  `..` in manifest `original_path`/`restore_destination` never
  acted on, and symlinked-parent cleanup keeps everything across
  delete-payload, rename-aside, and drop-intent (N2, unit +
  integration); crash mid-cleanup payload delete (fault point)
  persists the phase first and finalises next open without
  renaming the verified destination aside, plus crafted
  partial-payload/complete-destination finalise (N3);
  `create_parent` refuses a symlink-diverted ancestor without
  creating inside its target, then recreates the full chain once
  the symlink is gone (N4); schema-v2 hashes recorded, `list()`
  verified/damaged flags, damaged restore refused + purge warned,
  legacy v1 unverified list/restore, missing-payload purge reports
  zero bytes in report and audit (N5); aside location reported
  after a recovery crash; dot-component/schema/hash validation and
  audit-byte saturation (unit).
- Round-3 tests: Unix ancestor literally named `a\..\b`
  quarantines, lists, reopens, and restores byte-identically
  (not stranded), with Windows-shaped backslash traversal still
  rejected (unit); aside record kept + problem while the parent
  is diverted or missing for both `active` and `restoring`
  items, then reported + cleared once the folder is back, and
  cleared silently when provably absent in an intact parent;
  damaged-payload purge reports actual inventoried bytes in
  report + audit detail, uninventoriable damaged payload reports
  0, and cleanup finishing an interrupted purge of a damaged
  payload audits the actual count.

Gates: `cargo test --workspace`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo fmt --check`; windows-gnu
clippy/check if target installed. No push, no publish, no Actions
(this phase, per coordinator instruction).
