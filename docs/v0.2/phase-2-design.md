# Tidyard v0.2 Phase 2 — Filesystem reclaim via quarantine: design note

Status: design written before implementation (2027-01-01), on branch
`feat/v0.2-phase-2-filesystem-reclaim` from Phase 1 gate `c458175`.
Implements Phase 2 of `docs/v0.2-plan.md` under §2 safety rules, the
Phase 1 quarantine engine (`docs/v0.2/phase-1-design.md`), and the
round-3 plain-language layer (`app/src/plain.ts`: "Safe to clean /
Check first / In use — keep"). Local only; no push.

Decisions applied for this phase (coordinator instruction, stricter
than the plan's §10 proposals where they differ):

- **D5** `allow_check_first_quarantine` config flag, **default OFF**.
  Check-first items are never cleaned by default and never by the CLI
  batch (`tidyard clean --yes` executes approved Safe items only).
  When the flag is ON, the executor API may quarantine a Check-first
  filesystem item only if it was **individually** approved (not merely
  in a batch) and re-proof shows the *only* blocker is the unknown
  process check (the Windows case D5 exists for): re-classifying with
  a passing process signal must yield REMOVE, and every hard guard
  below must pass. Any other Check-first reason (unknown age, owner
  needs-decision, …) still skips. This is the narrowest reading of
  D5; widening it is a safety-rule change needing Muhammad's approval.
- **D6** Agent history/state and the shared pnpm store are
  **excluded, never offered** in this phase — not in a Safe batch, not
  individually ticked, not via a hand-built plan action. The executor
  refuses them by category and by path shape regardless of verdict,
  approval, or flags. (Plan §10 proposed individually-tickable pnpm;
  coordinator instruction for Phase 2 is exclusion. Revisit only by
  explicit decision.)

## 1. Shape

New module `crates/tidyard-core/src/executor.rs` — the only code path
that turns a plan into filesystem mutation. GUI (Phase 5) and CLI are
thin shells over it; no policy in either.

```rust
preview_clean(actions, &options) -> CleanReport        // dry-run, no store access
Executor::open(root, store, config, options) -> Result<Executor, ExecutorError>
executor.execute(actions, Option<&BatchApproval>) -> CleanReport
executor.engine_mut() -> &mut QuarantineEngine         // list/restore/purge under lock
```

- Input is approved **plan actions** (`plan::PlanAction`). Only
  `quarantine_move` actions in eligible filesystem categories are
  executable; Docker and worktree actions are reported
  skipped/excluded here (Phases 3–4 own them), never executed.
- **Batch approval is required to mutate.** `execute(actions, None)`
  is dry-run only: full re-proof, plain would-clean / would-skip
  report, nothing moved. `BatchApproval` has private fields and is
  constructed only via `approve_batch(ids)` /
  `approve_individually(ids)` (the latter also batch-approves), so
  approval is always an explicit act in code. Actions not in the
  approval set are skipped (`not-approved`) and audit-logged.
- `preview_clean` is the same re-proof with no engine, no lock, no
  audit, and no store creation — CLI dry-run mutates nothing at all,
  not even Tidyard's own quarantine root or history DB.
- Ancestor dedup (planner rule, re-applied defensively): duplicate
  paths and descendants of an approved ancestor action are
  skipped-covered before execution, so nothing is double-moved or
  double-counted. If the ancestor then fails re-proof, the descendant
  stays skipped for this batch (conservative; rerun to reconsider).

## 2. Re-proof immediately before acting

The scan verdict is never enough (plan §2). For each approved action,
in plan order, immediately before quarantining it, the executor
recomputes fresh classification signals and re-runs the existing
classifier (`classifier::classify_items`) on a freshly built item:

1. **Identity/category shape.** Action kind must be
   `quarantine_move`; category must be an eligible filesystem
   category (regenerable build dirs, package caches, local-CI cache);
   item id must be `fs:<path>` for exactly that path; path absolute;
   the directory's name/shape must still match the category
   (e.g. `node_modules`, `target`, `.venv`, `__pycache__`, `.next`,
   `dist|build|out`; package caches only in known cache shapes —
   `.npm`, `npm-cache`, `.cache/uv`, `uv/cache`, `.cache/yarn`,
   `.yarn/cache`, `.cache/ms-playwright`, `ms-playwright`,
   `.cargo/registry`). Whole `.cargo`, `.rustup`, `.cache`, `.yarn`
   are refused: they hold toolchains/settings, not just cache.
   Category `agent_state`, `git`, `worktree`, `other`, and all Docker
   categories are excluded. Any `.claude`/`.codex`/`.cursor`/
   `.copilot`/`.aider` path component (agent history, D6), any
   `.pnpm-store` component or `pnpm/store` path (D6), and any `.git`
   component exclude the item outright.
2. **Existence/shape.** The path must still exist as a real directory
   (not a symlink/junction — moving a link would not reclaim the
   proven bytes; not a file). A fresh scan measures apparent/allocated
   bytes; any scan error ⇒ unknown ⇒ skip.
3. **Sensitive/ignored guard.** The tree is walked by name only
   (contents never read, symlinks never followed). Any sensitive name
   inside (`.env*`, `*.pem|key|p12|pfx`, `*credentials*`, `id_rsa*`,
   `id_ed25519*`, `.npmrc`, `.netrc` — same list as the git ignored
   guard) ⇒ skip, never offered. Walk errors ⇒ unknown ⇒ skip.
4. **Owner worktree state, fresh.** If the item is inside a git
   worktree, the owner's verdict is recomputed at action time
   (`git::owner_worktree_state`: worktree list + dirty + ignored +
   merged + pushed proofs for that one worktree, no size scan, no
   fetch). A worktree turned dirty/unpushed/ignored-`.env` since the
   scan therefore downgrades its build dirs and they skip. Git state
   that cannot be determined (bare repo, corrupt `.git`, git missing)
   ⇒ unknown ⇒ skip. No enclosing repo ⇒ owner `None`, as in the
   classifier today.
5. **Process check, fresh.** A new process-cwd snapshot is taken per
   item (`process::process_cwds`); a cwd inside the item ⇒
   KEEP-ACTIVE ⇒ skip. Unavailable check (Windows) ⇒ unknown ⇒
   Check-first ⇒ skip, unless the narrow D5 rule above applies.
6. **Age, fresh.** Last-used is the item directory's current mtime —
   the same signal discovery/classifier use today, recomputed now.
   An item touched since the scan is recent ⇒ KEEP-ACTIVE ⇒ skip.
   (Newest-file-mtime inside the tree remains evidence-only pending
   D7; this phase does not change that safety rule.)
7. **Verdict gate.** Fresh verdict must be REMOVE ("Safe to clean"),
   or the narrow D5 Check-first case. NEEDS-DECISION / KEEP-ACTIVE /
   unknown anything ⇒ skip-and-report with a plain reason; the batch
   continues (partial failure is normal, plan §2).

Only then is the item quarantined via the Phase 1 engine
(`quarantine_item`, one batch id for the whole approved batch), which
re-validates path safety, inventories + hashes, and moves reversibly.
An engine refusal/failure (locked file, insufficient space, …) skips
that item with its plain reason; the rest proceed.

## 3. Approval, kill switch, audit, honest bytes

- **Kill switch** (`reclaim_enabled = false` or `TIDYARD_NO_CLEAN`)
  is honoured by preview (reported as would-skip), by `execute`
  (every approved action refused + audit-logged, nothing moved), and
  by the engine for restore/purge. `quarantine list` stays available.
- **Audit every action/skip.** Approved execution writes one audit row
  per action: quarantined items via the engine's `quarantine` row
  enriched with the executor's re-proof evidence snapshot (fresh
  verdict, evidence, apparent/allocated, batch id, approval kind);
  skips/exclusions/not-approved/covered/kill-switch refusals via
  `clean` rows with plain reason + evidence. Dry-run through an open
  executor writes `clean` rows marked dry-run; standalone
  `preview_clean` (CLI dry-run) writes nothing. Lock contention at
  open writes no audit row (the store is single-writer; the holder
  owns it) — the refusal is reported to the caller instead.
- **Reclaimable honesty.** Reports carry apparent bytes, allocated
  bytes, and reclaimable estimate (= allocated, labelled estimate;
  hardlink-shared files may free less) as separate numbers, before
  (fresh scan) and after (quarantine inventory). Quarantining frees
  **0 bytes now** on the same volume — space is freed for good only
  at purge/expiry — and the report/CLI say so plainly
  (`freed_now_bytes = 0`, put-back-by date per item). Cross-volume
  items are flagged; their source volume is freed but the quarantine
  volume gains the copy.

## 4. Store locking (Phase 1 gate requirement)

Phase 1 assumed a single writer; Phase 2 exposes the store, so
`Executor::open` serialises access with a lock file
`<quarantine-root>/.tidyard-lock` acquired **before** the engine opens
(so startup cleanup/recovery is also serialised), held for the
executor's lifetime, released on drop only if the token still matches.

- Create-exclusive (`create_new`); content is `pid`, random-ish token
  (pid + time + counter), start time, hostname. A symlinked lock file
  is never followed or removed — contention/refusal.
- **Stale detection:** an existing lock whose pid is provably dead
  (Unix `kill(pid, 0)` → ESRCH; Windows pid absent from the process
  snapshot) is stale and is broken by atomic rename-aside +
  create-exclusive retry, then audit-logged (`store-lock` recovered)
  and surfaced on the executor/CLI. A lock with a live pid is never
  broken, however old (pid reuse after a crash can therefore leave a
  lock that needs manual removal; the contention message says so and
  names the file). An unparseable lock is stale only once its mtime
  is older than `lock_stale_after_secs` (default 3600; test seam).
- The engine's manifest scan ignores exactly this lock file (regular
  file only); a symlink with that name remains a reported problem.
- All quarantine CLI commands (list/restore/purge-expired) go through
  the executor lock too: one writer/reader at a time, plain
  contention message, exit 1. Dry-run `clean` takes no lock (no store
  access).

## 5. CLI (plain output, dry-run default)

```
tidyard clean [roots...] [--config f] [--only <item-id>]... [--yes] [--json] [--top n]
tidyard quarantine list [--config f] [--json]
tidyard quarantine restore <uid> [--keep-both] [--create-parent] [--config f] [--json]
tidyard quarantine purge-expired [--config f] [--json]
```

- `clean` discovers like `plan` (filesystem only; Docker/worktree
  actions are counted and plainly noted as not cleaned by this
  command), builds the plan, and **dry-runs by default**: Safe items
  that would be cleaned, items that would be skipped and why,
  never-cleaned exclusions (agent history, pnpm store), Check-first
  count, apparent/allocated/reclaimable-estimate totals, and the
  exact `--yes` rerun hint. Nothing is moved, no store is created.
- `--yes` is the batch approval: it approves the Safe filesystem
  actions (after `--only` filtering) and executes through the
  executor, which re-proves each one again. Check-first items are
  never approved by `--yes`, even with D5 enabled. `--only` naming an
  item that is not a Safe action refuses the batch before anything
  moves (approval must be unambiguous).
- Result output is plain first ("Cleaned 3 things … moved to Cleaned
  items; you can put them back until <date>. Space is freed for good
  after that, or with Delete now."), skipped items with plain
  reasons, technical detail (paths, verdicts, uids) on the same lines
  for CLI users. Exit 1 on lock contention, kill switch with `--yes`,
  or any hard failure; re-proof skips are normal and exit 0.
- `quarantine list` shows uid, plain kind, original path,
  apparent/allocated, cleaned date, put-back-by date, payload status,
  and store problems. `restore` puts one item back (never overwrites;
  `--keep-both` / `--create-parent` map to Phase 1 options).
  `purge-expired` permanently deletes only expired items and reports
  apparent/allocated bytes actually purged, failures, and problems.

## 6. Config

```toml
allow_check_first_quarantine = false  # D5, default OFF (see above)
```

Plus existing `reclaim_enabled`, `quarantine_retention_days`,
`quarantine_dir`, env `TIDYARD_NO_CLEAN`, `TIDYARD_QUARANTINE_DIR`,
`TIDYARD_DATA_DIR`.

## 7. Tests

Core integration (`crates/tidyard-core/tests/executor.rs`) + CLI
integration (`crates/tidyard-cli/tests/clean_cli.rs`), fixture yards
only, backdated mtimes, injected clock/process snapshot where noted:

- fixture yard end-to-end: discover → plan → dry-run deletes/moves
  nothing and creates no store → approved execute quarantines only
  Safe items (Check-first, In-use, agent history, pnpm store, recent
  cache untouched) → restore via engine/CLI returns bytes.
- no approval (`None`) ⇒ dry-run only; approval subset ⇒ only those
  items, rest not-approved skips; duplicate/ancestor actions covered.
- re-proof catches change between scan and clean: item dir touched
  recent; owner worktree turned dirty (real git fixture, merged+
  pushed linked worktree) and owner gained ignored `.env`;
  process cwd inside item (real spawned process on Unix, injected
  snapshot elsewhere); `.env` appearing inside the item.
- agent history + pnpm store never offered: excluded in preview,
  refused even hand-approved with REMOVE verdict and D5 on.
- D5: Check-first (unknown process) skipped by default and under
  batch approval; quarantined only with flag ON + individual approval
  + process-unknown as sole blocker; other Check-first reasons still
  skip with flag ON.
- kill switch: config flag and env refuse execute/restore/purge,
  audit rows written, list still works.
- lock contention: second executor/CLI refused plainly; stale lock
  (dead pid) broken + audit-logged; live-pid and fresh corrupt locks
  never broken; lock released on drop.
- partial failure: one item vanishing/locked between approval and
  execution skips, batch continues.
- audit completeness: one row per action/skip/exclusion with verdict
  + evidence detail; quarantine rows carry re-proof snapshot.
- byte honesty: apparent vs allocated vs reclaimable estimate kept
  separate; `freed_now_bytes = 0`; totals match quarantined items.
- CLI: dry-run deletes nothing (asserted), `--yes` cleans only Safe,
  `quarantine list|restore|purge-expired` plain output + restore
  round-trip, `--only` guard, JSON shape.

Gates: `cargo test --workspace`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo fmt --check`, windows-gnu
clippy/check. No push, no publish, no Actions. Windows runtime
(process-unknown D5 path, lock pid check, locked files) remains
compile/clippy-verified only until Muhammad's validation.

## Review fixes (P1–P3)

Applied after the Phase 2 review; each item has tests (adversarial
tests for every P1).

- **P1-1 Canonical identity.** Re-proof canonicalises the action path
  first; identity, category shape, D6 exclusion, owner, process,
  scope and dedup are all judged on the canonical path, and the item
  id must be `fs:<canonical-path>` (the Windows verbatim form of the
  same path is accepted). An alias id (symlinked ancestor, case
  variant, trailing-dot, 8.3 short name) is rejected as an identity
  mismatch — it never moves the canonical target and never covers
  the canonical action in dedup. Case/trailing-dot/8.3 handling is
  best-effort: OS canonicalisation resolves what the filesystem
  resolves, and component matching additionally normalises case and
  trailing dots/spaces; a short-name alias that canonicalises to a
  different string is rejected rather than trusted.
- **P1-2 Store lock.** The authoritative lock is an OS advisory lock
  held on an open FD (`flock` on Unix, `LockFileEx` on Windows),
  with the pid/token/hostname record kept for diagnosis and stale
  judgement. The lock file is never unlinked while held (unlinking
  would let a contender lock a fresh inode); on clean release the
  record is truncated while still locked, so a leftover record means
  a crash or an older Tidyard. Record judgement after acquiring the
  OS lock: empty = normal; dead pid on this host = recovered stale
  lock (reported + audit-logged); **live pid on this host with no OS
  lock held = refuse** (PID reuse after a crash, or an older Tidyard
  still running — manual removal is safer than silent takeover);
  unknown pid liveness = refuse while fresh, recover only past the
  stale threshold; foreign-host record = pid never trusted locally,
  OS lock is authority, record recovered and reported; fresh corrupt
  record = refuse, old corrupt record = recovered. If OS locking is
  unsupported, the fallback is the token protocol (exclusive create,
  or atomic rename-aside of a provably stale/empty record) with token
  revalidation before every mutation. Token/identity is revalidated
  before batch execution, before each quarantine mutation, and in
  list/restore/purge-expired. A Windows process-snapshot failure is
  Unknown, never "no processes" / never "pid dead".
- **P1-3 TOCTOU pre-move re-proof.** The engine invokes a pre-move
  callback immediately before the same-volume rename, before the
  cross-volume copy (including the EXDEV fallback), and immediately
  before cross-volume source deletion. The callback re-checks the
  kill switch, the inventory's relative entries for
  sensitive/excluded names, canonical path, dev+inode identity, and
  then the full re-proof (sensitive walk, owner, process, age,
  classifier), verifying canonical path and identity again after.
  Refusal is a clean rollback: source deletion has not started at
  any invocation point.
- **P1-4 Sensitive contents.** The walk flags nested `.git`,
  `.claude`, `.codex`, `.cursor`, `.pnpm-store`, `pnpm-store` (and
  other agent-state dirs) anywhere inside an item, plus expanded
  secret names: `*.env`, `id_ecdsa`, `id_dsa`, `*.ppk`, `*.kdbx`,
  `*.tfstate`, `.ssh`, `.gnupg`, `.aws`, `.kube` (in addition to the
  Phase 1 list). Names only; contents are never read.
- **P2-5 Partial process snapshot.** If any process's cwd cannot be
  inspected, the snapshot is partial: a proven cwd-inside still
  blocks, but "no process inside" cannot be proven, so the process
  signal is Unknown and REMOVE downgrades to Check-first. Product
  consequence: on systems with unreadable (e.g. root/system)
  processes, batch `clean --yes` may clean nothing and items show as
  Check-first; individual D5 approval remains available when the
  unknown process check is the sole blocker. Processes that provably
  exited mid-scan, or kernel threads with no exe/cwd, do not make
  the snapshot partial.
- **P2-6 Narrow wrapper, config-bound options.** The executor no
  longer exposes the engine; it exposes only `list_quarantine`,
  `restore`, `purge_expired` (executor clock — callers cannot supply
  a future "now"), `root`, `startup_cleanup`, `broke_stale_lock`,
  `audit_warning`, `list_audit`, `options`. `ExecutorOptions` /
  `QuarantineOptions` fields are private; production options come
  from `Config`, and `Executor::open` re-binds age/D5/kill-switch
  from the supplied config so options built from a permissive config
  cannot widen a strict one. Test seams (injected clock/snapshot,
  pre-move hook, forced cross-volume, fault injection) exist only
  under the `test-seams` Cargo feature, enabled solely by
  tidyard-core's own dev-dependency, with a compile error if enabled
  without debug assertions. The debug-only
  `TIDYARD_TEST_PROCESS_SNAPSHOT` env seam is likewise compiled out
  of release builds.
- **P2-7 Scope + approval binding.** See CLI paragraph above.
- **P2-8 Owner rule.** See owner gate above; git env/fsmonitor
  hardening included.
- **P2-9 Audit preflight.** See audit paragraph above; startup
  cleanup is surfaced in CLI text and JSON, and the stale-lock audit
  write result is checked (`audit_warning`).
- **P3.** D5 age-masking fix (above); act-cache shapes require the
  `act` component under a cache root or `.cache/act` adjacency;
  extra agent-state exclusions (`.continue`, `.windsurf`, `.gemini`,
  `.codeium`, `.github-copilot`, plus known locations); kill-switch
  env rechecked at restore/purge move time, not only at entry;
  preview dedup is on the canonical path.

## Review fixes round 2 (H1, M1–M4)

Applied after the round-2 review; each item has tests.

- **H1 Windows store lock.** Windows byte-range locks are
  mandatory for other handles, so the old whole-file
  `LockFileEx` made the pid/token record unreadable via a second
  handle — lock revalidation and the contender's holder message
  would both fail on Windows. The lock is now a single sentinel
  byte at offset 1 GiB (`winapi::LOCK_SENTINEL_OFFSET`), far
  outside the record; locking beyond EOF does not extend the
  file, and record reads are capped at 8 KiB so the record can
  never overlap the sentinel. `StoreLock::validate` reads
  identity + record via the *held* handle (path identity must
  equal held identity; record token read through the held
  handle), falling back to a path read only where no file
  identity exists. `open_lock_file` on Windows opens with
  `FILE_FLAG_OPEN_REPARSE_POINT` and refuses a reparse-point
  (symlink/junction) handle by attribute check, so a link
  swapped in after the stat is refused, never followed.
  **Not runtime-validated on Windows yet** — compile/clippy
  (windows-gnu) only in the VM. Muhammad's validation steps are
  below.
- **M1 Exclusions.** `.github-copilot` and `github.copilot-chat`
  (VS Code Copilot Chat globalStorage) are agent-state excluded
  in the executor, category detection, discovery known
  locations (per-OS VS Code paths) and nested-inside checks.
  Sensitive ancestors `.ssh`/`.gnupg`/`.aws`/`.kube` exclude
  anything inside them, whatever regenerable shape it wears.
- **M2 Lock revalidation at move/delete time.** The executor
  installs a crate-private mutation guard (its store-lock
  `validate`) into the engine before open. The engine invokes
  it immediately before a restore rename/copy/payload-deletion,
  before purge deletion (twice: before persisting `purging`
  and again right before the delete, reverting to active on
  failure), and before startup cleanup deletes anything. The
  quarantine pre-move callback also revalidates the lock
  itself. Entry-only validation was not enough: a lock replaced
  during inventory/measuring now stops the mutation.
- **M3 Engine gating.** `QuarantineEngine` (and
  request/options/batch/rebuild/fault/hook types) are
  crate-private in production; the `quarantine` module and
  those re-exports exist only under the `test-seams` feature
  for this crate's own integration tests. CLI and app-api use
  only the `Executor` wrapper (list/restore/purge-expired/
  execute); the public quarantine surface is just the report
  types, restore options, error type and default root.
- **M4 Ignored exemption.** Git ignored-directory exemption is
  only for regenerable categories (node_modules, target, venv,
  python cache, .next, build output). Agent state, `.cargo`,
  `.cache`, `.pnpm-store`, `.npm`, `.yarn`, `.rustup`, `.act`
  and `.git` ignored dirs block worktree REMOVE, as does a
  regenerable name under a sensitive/agent/tool-home ancestor.
- **Small.** The verbatim item-id empty fallback is gone:
  `"fs:"` matches nothing, and a verbatim form stripping to a
  different path does not match. TOCTOU wording is honest: the
  pre-move callback *narrows* the re-proof→rename race, it does
  not close it; quarantine reversibility + manifest hash
  verification are the backstop.

### Windows runtime validation steps (H1, Muhammad's machine)

Cannot run in the VM (no Windows); do these before trusting
the Windows lock. Use a throwaway fixture yard and a scratch
`TIDYARD_QUARANTINE_DIR` / config so the real store is untouched.

1. Build: `cargo test --workspace` (or the built `tidyard.exe`).
   Clean a fixture item: `tidyard clean <fixture> --yes`.
   Check `<quarantine>\.tidyard-lock` exists, is a few hundred
   bytes (the 1 GiB sentinel lock must not extend it), and
   after the command exits its record is empty (clean drop).
2. Contention + readable record: start a long clean (large
   fixture) in terminal A; while it runs, in terminal B run
   `tidyard quarantine list`. Expect the plain contention
   message naming the holder pid/host (record readable under
   the sentinel lock), exit 1 — not a lock-violation/read
   error. Also `Get-Content <quarantine>\.tidyard-lock` in B
   while A holds it: the pid/token record must print.
3. Restore/purge under contention: while A holds the lock,
   `tidyard quarantine restore <uid>` and
   `tidyard quarantine purge-expired` in B refuse plainly;
   after A exits both work.
4. Crash recovery: start a clean, kill the process mid-run
   (Task Manager), rerun `tidyard quarantine list`. Expect
   stale-lock recovery reported (dead pid), not a hang or a
   live-lock refusal.
5. Symlink/junction refusal: with no Tidyard running, replace
   `.tidyard-lock` with a symlink to a scratch file
   (`mklink .tidyard-lock <scratch>`; needs Developer Mode or
   admin) and separately with a junction
   (`mklink /J .tidyard-lock <scratch-dir>`). Each time
   `tidyard quarantine list` must refuse ("not a regular
   file" / could-not-open), and the link target must be
   untouched. Remove the link afterwards; list works again.
6. Lock replacement mid-run: during a long clean, rename
   `.tidyard-lock` aside and write a replacement record.
   Expect the batch to stop moving items with the
   lock-lost/replaced message, already-quarantined items
   intact and restorable after removing the replacement and
   renaming the original back.
