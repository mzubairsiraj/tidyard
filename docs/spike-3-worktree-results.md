# Spike 3 — Git worktree safety checks + classifier results

Date: 2026-12-25 · Environment: Linux VM, git 2.43.0, rustc 1.101.0 stable.
**Read-only:** the code shells out to the real `git` CLI and only runs read
commands (`worktree list`, `status`, `ls-files`, `merge-base
--is-ancestor`, `rev-list`, `log`, `remote`, `stash list`), always with
`--no-optional-locks` so `git status` does not even refresh the index.
No `fetch` (it mutates refs), no `worktree remove/prune`, `branch -D`,
`clean`, `reset`, or `checkout` anywhere. Ignored-file *contents* are
never read — names only.

## What was built

- `crates/tidyard-core/src/git.rs` — discovery, per-worktree checks,
  classifier, `WorktreesReport` (serde/JSON-ready for the GUI).
- CLI: `tidyard worktrees [path] [--json]` (path defaults to cwd, any
  path inside any worktree works). Clear errors for non-repo paths and
  missing git.
- No new dependencies.

### Per-worktree evidence

Branch or detached HEAD, HEAD sha/subject/last-commit age, dirty counts
(staged/unstaged/untracked via `status --porcelain=v1 -z`, rename-safe),
ignored entries via `ls-files --others --ignored --exclude-standard
--directory` split into regenerable build/dependency dirs (`node_modules/`,
`target/`, … — collapsed, do not block) vs other ignored files (block;
sensitive-looking names `.env*`, `*.pem`, `*.key`, `*credentials*`,
`id_rsa*`, … flagged by name only), merged-into-default via
`merge-base --is-ancestor`, upstream + ahead/behind, commits not on any
remote-tracking branch (`rev-list HEAD --not --remotes`), repo-wide stash
count, and size via the Spike 1 scanner (apparent/allocated + category
breakdown, so `node_modules`/`target` share is visible). Every verdict
carries human-readable reasons plus a structured `checks` list
(pass/fail/unknown + detail) — the proof panel the GUI will render.

Default branch detection, in order: `origin` HEAD symref (ancestry
checked against `refs/remotes/origin/<branch>`), else local `main`, else
`master`, else the main worktree's branch. The report records which.

### Classifier rules (as implemented)

| Verdict | Rule |
|---|---|
| `REMOVE` | **All** proven: not main worktree, not bare, not locked, clean, HEAD merged into default branch, **and** zero commits absent from remote-tracking branches (fully pushed), no ignored files other than build/dependency dirs, size measured, every check succeeded |
| `KEEP-ACTIVE` | Main worktree, bare, locked, dirty (any staged/unstaged/untracked), or commits neither merged nor pushed — including detached HEAD with unique commits, which removal could orphan |
| `NEEDS-DECISION` | Everything else: merged-but-unpushed (merge may exist only in an unpushed local default), pushed-but-unmerged (open PR?), ignored files present, no remote (pushed state unknowable — never treated as pushed), stale/prunable entry, or any failed/unknown check |

Merged-only and pushed-only are deliberately **not** sufficient for
`REMOVE`; both proofs are required (MVP §3.3). Unknown is never `REMOVE`.
Reclaimable bytes in totals = allocated bytes of `REMOVE` worktrees only.

## Tests

`cargo test --workspace`: **27 tests pass** (15 pre-existing + 4 new unit
tests for porcelain/status/ignored parsing and the classifier matrix +
8 integration tests in `tests/worktrees.rs` building real temp repos
with a local bare `origin`). `cargo clippy --workspace --all-targets --
-D warnings`: clean. `cargo fmt` applied.

Integration scenarios, all passing:

| Scenario | Verdict |
|---|---|
| (a) Merged + clean + pushed linked worktree (with `node_modules/`) | `REMOVE`, reclaimable = its allocated bytes |
| (b) Same, then unstaged edit + untracked file | `KEEP-ACTIVE`, dirty counts 0/1/1 |
| (c) Unpushed + unmerged commits | `KEEP-ACTIVE`; after push, still unmerged → `NEEDS-DECISION` |
| (d) Ignored `.env` present (otherwise REMOVE-ready) | `NEEDS-DECISION`, `.env` flagged sensitive, `node_modules/` listed as regenerable |
| (e) Main worktree, merged+pushed+clean | `KEEP-ACTIVE` (never REMOVE) |
| (f) Detached HEAD with a unique commit | `KEEP-ACTIVE` (orphan risk) |
| (g) No-remote repo, merged + clean | `NEEDS-DECISION`, unpushed = unknown |
| — | Stash count reported repo-wide; non-repo path is a clear error; JSON shape asserted |

## Live check

`tidyard worktrees .` on this repo (single worktree, mid-Spike-3):

```
Tidyard worktrees — /home/hatch/workspace/tidyard
  default branch: main (local branch 'main' exists) · remotes: origin · stash entries: 0 (repo-wide)
  [KEEP-ACTIVE] main   659.3 MiB  age 0d  (main)
      rust target 658.8 MiB · .git 300.0 KiB · other 216.0 KiB
      - main worktree — never a removal candidate
      - dirty: 0 staged, 2 unstaged, 2 untracked
      - merged into the default branch locally, but 2 commit(s) are not on any remote-tracking branch
```

Correct on every count: the Spike 3 work in progress is the dirt, and
the 2 unpushed commits are the local scaffold + Spike 2 commits (the
pushed scaffold was a snapshot commit with a different SHA). Default
branch fell back to local `main` because this checkout has no
`refs/remotes/origin/HEAD` (never cloned/fetched) — detection source is
reported honestly. `tidyard worktrees /tmp` exits 1 with
`error: not a git repository: /tmp`.

## Limitations

- **No fetch, by design:** pushed/merged state reflects local
  remote-tracking refs as of the last fetch. A branch merged on GitHub
  five minutes ago looks unmerged until the user fetches. Stale state
  can only cause false-KEEP/NEEDS, never false-REMOVE — except the
  mirror case: commits pushed then force-pushed away remotely still
  look pushed locally. Re-check immediately before any future deletion
  (MVP §3.3) and consider an explicit, consented fetch in v0.2.
- **Squash/rebase merges look unmerged** to ancestry checks — a known
  false-KEEP. Detecting squash merges (patch-id comparison, e.g.
  `git cherry`) is future work; it must only ever upgrade
  NEEDS→REMOVE with proof, so it is safe to add later.
- **No running-process / agent-session detection yet:** a `REMOVE`
  verdict does not prove no agent is actively using the worktree.
  Process-cwd checks are a v0.1 item (MVP §3.2 enrich step).
- **Age is last-commit age**, not last-use; newest-file-mtime sampling
  was skipped (the scanner does not track mtimes yet).
- **Windows paths** (`C:\…`, spaces, long paths) go through `PathBuf`
  and porcelain output, which should be fine, but nothing here has run
  on Windows yet — Muhammad's machine is the real test, as with
  Spikes 1–2. Non-UTF8 paths are lossy-converted in git output parsing.
- Submodules, sparse-checkout, and `core.worktree`/separate-git-dir
  setups are untested.
- cargo-deny still not executed (config only, as in Spikes 1–2).

## Commands for Muhammad

```sh
cargo build --release -p tidyard-cli
./target/release/tidyard worktrees ~/projects/some-repo
./target/release/tidyard worktrees . --json
cargo test --workspace
```
