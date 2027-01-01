# Tidyard v0.2 Phase 4 — Worktree removal via git: design note

Status: design written before implementation (2027-01-01), on branch
`feat/v0.2-phase-4-worktree-removal` from Phase 3 gate `6fdb600`.
Implements Phase 4 of `docs/v0.2-plan.md` under §2 safety rules and
the worktree verdict rules in `docs/safety-model.md` / Spike 3.
Local only; no push, no publish, no GitHub Actions.

## 1. What removal is, and is not

`git worktree remove <path>` deletes the extra checkout copy. It is
**not** quarantine: there is no put-back window for the copy, and
ignored regenerable directories inside it (`node_modules`,
`target`, `.venv`, …) are deleted for good and must be rebuilt or
re-downloaded. What makes it safe enough to offer is the proof set,
re-proved at execution: the tracked work is clean, merged into the
default branch, and fully pushed (as of the last fetch — Tidyard
never fetches), the branch itself is kept, and nothing of value
exists only in that copy. The copy can be recreated from the kept
branch at any time; the regenerable folders cannot, only rebuilt.

Quarantining a whole worktree instead was considered and rejected
(plan Phase 4): git's own bookkeeping would point at a moved tree
and restore semantics get murky. Removal + kept branch + pushed
commits is the clean story.

Consent is therefore a **distinct approval type**, like Docker's,
but the CLI flag differs — deliberately:

```rust
WorktreeApproval::approve_worktree_removal(item_ids)  // only constructor
```

Private fields, no `Default`, no conversion from `BatchApproval`
(filesystem quarantine consent) or `DockerApproval`. A filesystem
`--yes` can never authorise a worktree removal and vice versa,
because the batches never mix: each executor refuses the other
kinds' actions. On the CLI, `tidyard clean --worktrees` is dry-run
by default and `--yes` executes Safe items only; there is no
`--irreversible` requirement (passing it with `--worktrees` is
refused with an explanation), because unlike Docker deletion the
work itself survives online and on the kept branch. The
irreversible part — the regenerable ignored folders — is stated in
the `--worktrees` help text, the dry-run output, and every
would-remove/removed outcome's plain reason, so `--yes` is given
with that wording in front of the user. If Muhammad wants the
extra flag anyway, it is a one-line CLI change; the distinct
approval type is the load-bearing part.

## 2. Shape

New module `crates/tidyard-core/src/worktree_reclaim.rs`, reachable
only through the one core `Executor` plus a read-only preview:

```rust
preview_worktree_clean(actions, &config) -> WorktreeCleanReport
executor.execute_worktrees(actions, Option<&WorktreeApproval>)
    -> WorktreeCleanReport
```

- Input is plan actions with `action_kind == "git_worktree_remove"`
  and category `Worktree`. Anything else is `excluded`, never
  executed. Filesystem and Docker executors keep refusing worktree
  actions.
- Execution runs under the Phase 2 store lock (via `Executor`), so
  no two reclaim batches run at once, and the audit log is
  preflighted writable before the first removal. Dry-run preview
  takes no lock, opens no store, creates nothing, writes no audit
  rows; it only runs read-only git re-proof.
- Roots on the CLI are discovery roots (which repos to look in),
  not a path scope on the worktree itself: a linked worktree of an
  in-scope repo is the intended target even when it sits beside
  the repo, outside the root folder. Approval still binds to the
  previewed would-remove ids, re-discovered before execution
  (Phase 2 P2-7 pattern), and `--only <id>` restricts further.
  Filesystem clean's explicit-root path scope (P2-7) is unchanged.

## 3. Identity: canonical path, git's registration decides

- The action's `path_or_ref` must be absolute and its item id must
  be exactly `worktree:<path_or_ref>`. Plan verdict must be REMOVE
  (Safe); a Check-first / Keep action handed in is `excluded`.
- The path is canonicalised (Windows verbatim prefix stripped) and
  all identity/process/overlap checks run on the canonical path.
  Fresh git state is then read for that path (`git.rs` re-proof):
  the owning worktree from `git worktree list --porcelain` must
  canonicalise to the same path. An alias (symlinked ancestor,
  case/8.3 variant) whose canonical path is a different registered
  worktree than the action names is refused, never removed under
  a different identity; an alias that canonicalises to the very
  worktree git registered is that worktree, and the removal
  command uses **git's registered path**, never the raw action
  string.
- A missing path is `skipped` (already gone or moved). If git
  still lists it (prunable/stale entry), Tidyard says so and does
  not prune: `git worktree prune` is never run.
- Overlap guards, all `excluded`: the candidate contains the main
  worktree, contains any other registered worktree, or overlaps
  the Tidyard quarantine store in either direction (removing it
  must never delete the audit log / cleaned-items store).
- Duplicate actions (same id, or same canonical path under an
  alias id) are de-duplicated: the second is `skipped` as already
  covered, never double-removed or double-counted. Nested
  candidates are safe by the overlap guard: the outer one is
  refused while the inner registered worktree exists inside it;
  the inner may still be removed, and a rerun can then take the
  outer. Partial batches report exactly that.

## 4. Re-proof immediately before acting — twice

The scan verdict is never enough (plan §2). Each action is
re-proved fresh, and then re-proved **again** immediately before
the removal command runs, requiring the same identity (canonical
path, main-worktree path, branch, HEAD sha) and the same proof
set both times. The second proof is what catches an agent writing
into the worktree between approval and removal; a test seam
injects exactly that race. The proof set:

- **Git verdict REMOVE**, recomputed by the Spike 3 classifier:
  not main, not bare, not locked, not prunable, clean (no
  staged/unstaged/untracked), HEAD merged into the default branch,
  zero commits absent from remote-tracking branches, size
  measurable. Any weakening ⇒ skip-and-report with a plain reason,
  batch continues.
- **Ignored-file guard, absolute (review H1).** The ignored
  listing is per-file and streamed (`ls-files --others --ignored
  --exclude-standard -z`, **no `--directory`** — collapsed
  directory entries hid exactly what matters), with fail-closed
  performance caps (1M entries / 128MiB / 64KiB per entry; a
  listing cut short blocks REMOVE, remainder unproven, counts
  recorded). Each file is classified on its own path: only a
  file under a regenerable ancestor (`node_modules`, `target`,
  `.venv`, Python caches, `.next`, `dist`/`build` — never agent
  state, package/tool homes, or anything under a sensitive
  ancestor) is exempt, and a sensitive name (`.env`, `id_rsa`,
  keys, credentials), `.git`/`.gitmodules`, agent state, or an
  unexpanded directory entry (a nested repo, e.g.
  `dist/nested/`) **anywhere inside** a regenerable dir blocks
  as `excluded`: never offered, even individually approved,
  even if the plan said REMOVE. This guard is load-bearing
  because `git worktree remove` without `--force` refuses
  dirty/untracked trees but deletes ignored files silently.
- **Main / bare / detached are `excluded`.** The main worktree and
  a bare repo directory are never removal candidates. A detached
  HEAD has no branch to keep, so it is also never removed by
  Tidyard, even when merged+pushed — the "branch stays" promise
  must be literally true. The branch ref must exist before
  removal and point at the proven HEAD sha.
- **Locked / prunable are `skipped`** (temporary states a human
  can clear): locked worktrees are never unlocked or forced;
  prunable entries are never pruned.
- **Hidden index entries are `skipped`**: assume-unchanged /
  skip-worktree files look clean to `git status` but may hold
  local modifications removal would silently delete, so any
  lowercase/`S` `ls-files -v` tag refuses the copy.
- **Submodules are `skipped` (review L1)**: a `.gitmodules` in
  the candidate **or** gitlink entries (index mode `160000`,
  streamed `ls-files --stage`, fail-closed caps) mean nested
  checkouts whose ignored files the superproject's
  ignored-listing cannot prove regenerable. Tidyard leaves
  those copies alone; git's own submodule refusal wording at
  removal time is also a skip, not a failure.
- **Process check**, fresh per proof: a process cwd inside the
  canonical path ⇒ `skipped`, fresh verdict KEEP-ACTIVE. A partial
  or unavailable snapshot (including Windows, where no supported
  cwd API exists) ⇒ `skipped`, fresh verdict NEEDS-DECISION —
  unknown is never safe, exactly as the classifier already
  downgrades scan-time REMOVE. Consequence, stated plainly:
  on Windows today, worktree removal previews as Check-first
  until Phase 7 signals land; nothing is removed on an unproven
  process check. **macOS is the same (review L3)**: the Unix
  process reader is `/proc`-based and macOS has no `/proc`, so
  the snapshot is Unknown and removal previews Check-first
  there too until a libproc reader with a completeness proof
  lands. Canonical identity still resolves macOS aliases
  (`/var` → `/private/var`, case-insensitive volumes).
- **Recent activity is evidence, not a verdict input** (D7 is
  Muhammad's unapproved safety-rule change): the fresh scan's
  newest-file mtime rides on the outcome and audit row, and
  activity within 60 minutes adds a plain warning — but does not
  by itself block removal. Writes that matter (tracked, untracked,
  ignored-of-value) block via the dirty/ignored proofs above;
  writes inside regenerable dirs are exactly what the consent
  wording covers.

Kill switch (`reclaim_enabled = false` or `TIDYARD_NO_CLEAN`)
refuses every action in preview (would-skip) and execute
(skipped + audit-logged, no git mutation), rechecked before each
action and again immediately before each removal, as are the
store lock and the audit trail (an audit write failure stops
further removals: irreversible actions do not proceed unlogged).

## 5. The removal itself

One mutating command shape exists, built in `git.rs` through the
same hardened invocation as every read (review H2):
`--no-pager`, `log.showSignature=false` (no gpg program),
`core.hooksPath` at a nonexistent directory, fsmonitor
disabled, stdin closed, `GIT_TERMINAL_PROMPT=0`, and inherited
`GIT_CONFIG_*` / `GIT_TRACE*` / `GIT_SSH*` / `GIT_ATTR_SOURCE` /
`GIT_EXEC_PATH` / `GIT_PAGER` / `GIT_EXTERNAL_DIFF` /
`GIT_ASKPASS` plus repository-location variables cleared, so
caller environment cannot inject config, pagers, diff drivers
or ssh/askpass programs:

```
git --no-pager --no-optional-locks -c core.fsmonitor=false \
    -c core.hooksPath=<nonexistent> -c log.showSignature=false \
    -C <main> worktree remove <registered-path>   # NEVER --force
```

Before `git status` — the one read that can invoke clean-filter
drivers — configured filter drivers are preflighted (raw local
config files first, before any git invocation in the repo, then
`git config --get-regexp` for all scopes/includes) and any
non-allowlisted driver refuses the status read: dirty state
stays unknown, the driver never runs. Only standard `git-lfs`
invocations (`clean`/`smudge -- %f`, `filter-process`) are
allowlisted. Tradeoff, stated plainly: a filter driver
configured anywhere in scope, even unused by this repo,
downgrades the copy to Check-first rather than risk executing
it; emptying `GIT_ATTR_SOURCE` was rejected (git refuses an
empty value, and it would hide legitimate LFS attributes).
Config/attributes changing between preflight and status is the
same residual-race shape as below: narrowed to one round trip,
re-preflighted on every re-proof, not closed.

No `--force` path exists in code, config, or CLI; no `worktree
prune`, `branch -D/-d`, `clean`, `reset`, or `checkout` is ever
run. Git is the backstop for the residual race (between the final
re-proof and the command, a write can still land): without
`--force` git itself refuses a dirty/untracked/locked/
submodule tree, and that refusal is reported `skipped`,
plainly. The race git does **not** close is an ignored file of
value created inside a regenerable dir in that same window —
the final re-proof narrows it to one command round trip, and
the design, the module docs and every report's notes say so
rather than claiming atomicity (review M2). The store-root
overlap guard compares canonical paths on both sides (review
M1): preview canonicalises the nearest existing ancestor of a
not-yet-created store root, so a symlinked ancestor cannot
hide an overlap; execution re-checks the real canonical root.

An **intent audit row** (`phase: intent`, status `removing`)
is written immediately before the removal command runs; if it
cannot be written, the removal does not run. After a
successful command, verify before claiming success: the
directory is gone, `git worktree list` no longer registers
the path, and the branch ref `refs/heads/<branch>` still exists
at the same sha. Any leg unverified — still registered, a
directory that remains (e.g. locked files on Windows), or a
branch that vanished/moved — **downgrades the outcome to
`failed`** (review M3): not counted as removed, bytes not
claimed, plain reason naming what to check. Other git failures
are `failed` with git's stderr in the reason; the batch continues.

Bytes are estimates (allocated bytes of the copy from the fresh
scan; hardlink-shared files may free less) and are labelled as
such everywhere, including audit (`bytes_freed` stays null).

## 6. Audit and plain language

Every outcome is audit-logged when executing through the open
executor (`action = "worktree-clean"`, target = item id),
including skips, exclusions, not-approved, failures, kill-switch
refusals, and whole-batch aborts (lock lost / audit unwritable —
recorded when the store allows, warned on the outcome when it
does not), with a JSON detail snapshot: batch id, status,
canonical + registered path, main-worktree path, branch, HEAD
sha, branch-kept verification, regenerable ignored dirs deleted,
newest-file mtime, plain reason, reasons, evidence (clean /
ignored / merged / pushed / process / recent-activity), plan +
fresh verdicts, estimated bytes (labelled estimate), and the
exact command that ran or would have run. Standalone preview
writes nothing.

Plain copy, everywhere it matters (help, dry-run, outcomes):
"The extra copy goes away. The work itself is saved online and
the branch stays. Build folders inside it (like node_modules)
are deleted for good and will need to be rebuilt. There is no
undo for the copy itself." Check-first and In-use worktrees are
counted and explained in CLI output, never offered; `--only`
naming a non-Safe id refuses the batch before anything runs.
Dry-run list truncation warns that unshown Safe copies would
also be removed by the rerun command.

## 7. Tests (real git fixtures)

`crates/tidyard-core/tests/worktree_reclaim.rs` — temp repos with
a local bare origin, mirroring Spike 3 fixtures. CLI tests in
`crates/tidyard-cli/tests/clean_worktrees_cli.rs` drive the real
binary (debug process-snapshot seam pinned complete).

- Happy path: merged+pushed+clean with `node_modules` ⇒ removed,
  directory gone, `git worktree list` no longer lists it, branch
  ref still exists at the same sha, audit row complete.
- Refusals, each leaving the copy untouched: dirty (staged /
  unstaged / untracked), unpushed, pushed-but-unmerged, ignored
  `.env`, ignored non-regenerable dir, locked, main worktree,
  bare, detached, prunable/missing, submodule (`.gitmodules`),
  process cwd inside, unknown/partial process snapshot,
  Check-first plan verdict, filesystem/Docker action handed to
  this executor, alias id naming a different worktree.
- Races: dirty / `.env` appearing between preview and execute,
  and between the first re-proof and the removal command
  (pre-remove test seam) ⇒ skipped/excluded, copy intact.
- Consent: `None` approval ⇒ dry-run, nothing removed; approval
  subset ⇒ rest not-approved; CLI dry-run default creates no
  store and removes nothing; `--yes` removes Safe only;
  `--irreversible` with `--worktrees` refused; `--docker
  --worktrees` refused; `--only` non-Safe refused.
- Kill switch (config + env) refuses execute, audit rows
  written; preview reports would-skip.
- Partial batch: one Safe + one dirty ⇒ Safe removed, dirty
  skipped-and-reported, totals honest.
- Audit completeness: one outcome row per outcome plus an
  intent row per removal, with branch/head/command/estimate
  labelling; duplicate action de-duplicated.
- Review-fix regressions: `.env`/`id_rsa` inside `node_modules`
  and a nested repo inside `dist` excluded (H1); filter-driver
  and gpg marker programs never executed, standard git-lfs
  config does not block (H2); store overlap through a symlinked
  ancestor in preview (M1); gitlink without `.gitmodules`
  skipped (L1); removal-downgrade matrix unit-tested (M3).

Gates: `cargo test --workspace`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo fmt --check`, windows-gnu
clippy/check. No push, no publish, no Actions. Live Windows
and macOS (process check Unknown ⇒ Check-first there today,
locked-file behaviour during removal) remain unverified until
Muhammad's validation; exact steps go in the gate report.
