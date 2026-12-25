# Phase 3 — Classifier for all categories + dry-run plan: results

Date: 2026-12-25 · Environment: Linux VM, rustc 1.101.0 stable.
Read-only throughout: no delete/prune/remove call exists; the plan's
command strings are display-only documentation of v0.2 intent.
Plain-language rules: [`safety-model.md`](safety-model.md).

## What was built

### Classifier (`crates/tidyard-core/src/classifier.rs`)
`classify_items(&mut [Item], &ClassifyContext { min_age_days, now_unix })`
— `now` injectable for tests. The policy is one pure `decide(Signals)`
function (category, process signal, owner-worktree verdict, age signal,
existing adapter verdict, named-volume flag), which is what the
property test randomizes.

- Worktree/Docker verdicts preserved, never weakened or upgraded;
  guards only (process-unknown downgrades filesystem/worktree REMOVE;
  named-volume REMOVE — even from a hypothetical adapter bug — is
  forced to NEEDS-DECISION with reclaimable cleared).
- Regenerable build dirs (`node_modules`, `target`, `.venv`, `.next`,
  `dist`/`build`, Python caches): REMOVE iff owner worktree is REMOVE,
  or old (`>= min_age_days`) + process-pass + no contradicting owner.
  Owner = longest enclosing worktree path. Owner KEEP ⇒ KEEP,
  owner NEEDS ⇒ NEEDS, recent ⇒ KEEP, unknown ⇒ NEEDS.
- Package caches + act cache: age policy (old+process-pass ⇒ REMOVE,
  recent ⇒ KEEP, unknown ⇒ NEEDS). Size orders the plan, never safety.
- Agent state: NEEDS-DECISION always in v0.1 (old + ≥100 MiB flagged
  in reasons). `.git` ⇒ KEEP-ACTIVE. Other ⇒ NEEDS-DECISION.
- Process-inside ⇒ KEEP-ACTIVE always; process-unknown ⇒ never REMOVE.
- Reclaimable set only on REMOVE (allocated bytes; Docker keeps its
  unique-byte estimate), always `reclaimable_is_estimate = true`.
- Every verdict carries reasons + evidence (`age`, `owner-worktree`,
  `process`, `classifier`, plus adapter evidence). Stale Phase-2
  placeholder text is replaced. Discovery now classifies before totals;
  explicit-path `scan` classifies its category items too (age unknown
  there, so honestly NEEDS/KEEP — discovery is the classified path).

### Planner (`crates/tidyard-core/src/plan.rs`)
`build_plan(&[Item], generated_at_unix) -> Plan` (serde JSON):
- Only REMOVE items become actions. Ordering: safest first
  (caches → build dirs → Docker build cache → Docker objects →
  worktrees last), largest estimated bytes first within a group.
- Ancestor dedup: a REMOVE worktree/filesystem action covers REMOVE
  items inside it (`covered_items`/`covered_est_bytes` reported), so
  estimated bytes are never double-counted.
- Each action: item ref, category, project/agent, verdict, reasons,
  `est_bytes` (estimate), `action_kind`
  (`quarantine_move` | `git_worktree_remove` | `docker_api`) and the
  exact command/API call that would run in v0.2 — quarantine move with
  manifest (never `rm -rf`), `git worktree remove "<path>"` (never
  `--force`), `DELETE /images|containers|volumes/…`, `POST /build/prune`.
- Totals: actions, estimated bytes, by-category, by-verdict (all items
  counted; allocated bytes leaf-only). Caveats embedded in the plan.

### CLI
- `tidyard plan [ROOT...] [--discover] [--config FILE] [--no-docker]
  [--json] [--top N]` — positional roots override config roots;
  discovery (roots + known locations + Docker) always runs. Human
  output: "DRY RUN, nothing deleted" banner, verdict totals, planned
  by category, ordered actions with reasons + "would run:" command.
  JSON: `{plan, roots_scanned, errors, notes}`.
- `scan`/`scan --discover` human output shows classified verdicts.

## Dependencies
None added. Property test uses a hand-rolled deterministic LCG.
(`tempfile` dev-dependency added to tidyard-cli tests — MIT OR
Apache-2.0, already in the tree.)

## Acceptance evidence
- **54 tests pass** (43 pre-existing + 11 new), clippy `-D warnings`
  clean, `cargo fmt --check` clean.
  - Classifier unit matrix per category (build dirs, owner governance,
    caches, agent/other/.git, named-volume guard).
  - **Property test:** 50,000 randomized signal combinations assert
    REMOVE implies full proof (no process fail/unknown for filesystem
    items, no agent/other/.git, no named volume, owner/age conditions
    per category, adapter verdicts never upgraded).
  - Planner unit tests: ordering, worktree coverage dedup, totals,
    Docker API actions, empty plan, JSON shape.
  - Fixture-yard end-to-end (`tests/plan.rs`, backdated mtimes):
    old node_modules/target/uv/act ⇒ REMOVE; active git project's
    node_modules ⇒ KEEP (owner main); old `.claude` ⇒ NEEDS; fresh
    npm cache ⇒ KEEP. Plan: exactly 4 actions, estimated bytes equal
    to the REMOVE items' reclaimable sum, caches ordered before build
    dirs, agent/active never planned.
  - CLI test (`tests/plan_cli.rs`): `plan --json` shape, human
    dry-run banner, fixture files asserted still present afterwards.
- Live: `tidyard plan . --no-docker` on the Tidyard repo itself —
  0 actions, target KEEP-ACTIVE (owner main worktree), honest totals,
  exit 0. "Would I trust this list?" — on a repo with uncommitted
  Phase-3 work, the correct plan is empty, and it is.

## Caveats
- Age = directory mtime / last-commit hint, not true last-use; a
  touched-but-unused cache looks recent (false KEEP, safe direction).
- Owner detection is path-based (enclosing worktree); a build dir whose
  project repo was not discovered relies on the age rule alone.
- Process check is cwd-based on Unix, Unknown on Windows until
  Phase 7 (⇒ no filesystem REMOVE on Windows yet — by design).
- Docker items are the report's top-N per type; plan totals inherit
  that truncation (noted in discovery output).
- Squash-merge / stale-remote / force-push caveats from Spike 3 stand;
  see `safety-model.md`. Cargo-deny still Phase 8 CI.
