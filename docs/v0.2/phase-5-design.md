# v0.2 Phase 5 — Plain-language approval UX: design note

Status: implemented on `feat/v0.2-phase-5-approval-ux` (local only).
Plan: `docs/v0.2-plan.md` §4 Phase 5, decisions D4/D5/D6.
Audience: normal, non-technical people who use AI agents. Round-3
design language unchanged: plain words first, rose = safe to clean,
amber = check first, grey = keep, technical detail behind the toggle
(off by default), large targets, keyboard-operable native controls.

## 1. What the user sees

Nav: Home · Review & clean · Cleaned items · History · Everything
found · Settings.

### Review & clean (from Home's "See what can be cleaned")

One grouped list, safest first, with a sticky confirm footer:

1. **Safe to clean — can be put back** (filesystem quarantine moves).
   Pre-ticked. Untick anything.
2. **Check first** (unticked). Tickable **only** when all of these
   hold, decided in core (`check_first_offered`), never in the
   frontend: the D5 config flag `allow_check_first_quarantine` is on,
   the verdict is NEEDS-DECISION, the category is an eligible
   filesystem category, and the path is not D6-excluded (agent
   history / shared pnpm store are never offered, tickable or not).
   With D5 off (the default) Check-first rows are shown with no
   checkbox and the plain reason: Tidyard will not clean these.
   Docker and worktree Check-first items are **never** tickable in
   any configuration — D5 is a filesystem-quarantine rule only,
   because quarantine reversibility is its safety net.
3. **Extra project copies — no undo for the copy** (worktrees).
   Safe copies **unticked by default** in their own marked group
   (review fix: irreversible items are never pre-ticked, same
   rule as Docker), with their own separate confirm checkbox in
   the footer, enforced in app-api
   (`worktree_irreversible_confirmed`) and in the CLI
   (`clean --worktrees --yes --irreversible`; `--yes` alone is
   refused). Plain wording
   (`WORKTREE_CONSENT_NOTE`): the copy is deleted for good, there is
   no undo and no quarantine for it; the work is saved online, the
   branch stays, build folders inside must be rebuilt.
4. **Docker — these cannot be put back** (D4). Own marked group,
   own tick state, **unticked by default**: irreversible items are
   never pre-ticked alongside reversible ones. Ticking any Docker
   item reveals a separate explicit confirm checkbox in the footer
   ("I understand these Docker things cannot be put back — there is
   no undo") and the Clean button stays disabled until it is ticked.
   A confirm covers exactly the set ticked when it was given:
   adding any Docker (or extra-copy) tick afterwards clears that
   confirm, as does unticking the whole group.
5. **In use — keep**. Shown with one-line why, never tickable.

Home's headline splits the same way: reversible bytes/count
("can be put back for N days") vs Docker + extra copies
("cannot be put back", never ticked for you) — never one blended
promise.

Sticky footer (the big confirm, updates as ticks change):
"Clean N things · X GB" split honestly — "Y GB can be put back for
14 days" (filesystem) vs "Z GB cannot be put back" (Docker +
extra copies, each labelled). One primary button, equally visible
"Not now" back button. No countdown, no dark patterns. If cleaning
is turned off (kill switch) the footer says so and Clean is
disabled; the executor would refuse anyway.

### Cleaning progress + results

Progress screen names the current step in plain words ("Checking
everything again…", "Cleaning files you can put back…", "Removing
extra project copies…", "Deleting Docker things for good…") with a
Stop button. Cancellation is honoured **between groups** (the
executor batch APIs are synchronous; a group already running
finishes its per-item re-proof/skip logic rather than half-applying
an item). This limit is stated in the UI copy, not hidden.

After a clean (and after put-back / delete-now / a Settings
save) the old scan and its ticks are invalidated and the disk is
checked again, so Review never offers already-cleaned things or
ticks approved under old settings; Results keeps a plain-name
snapshot from before the invalidation.

Results screen: what was cleaned, honest bytes (quarantined =
allocated bytes that free for good at expiry/delete-now, **0 freed
right now**; Docker = estimate, plus daemon-measured
`SpaceReclaimed` when available, never summed together; worktrees =
estimate), every skipped thing with its plain reason, and shortcuts
to Cleaned items and History.

### Cleaned items

Quarantine contents in plain words: what (plain category name),
where it came from, when cleaned, size, and a put-back countdown
("Put back within 13 days" / "…within 5 hours" / "Expired — will be
deleted for good"). **Put back** per item; if something new is at
the original place, restore refuses (never overwrites) and the UI
offers the explicit choice "Keep both — put it back beside the new
one" vs cancel, showing the actual beside-it location
(`<original>.tidyard-restored-…`), that the new occupant stays
untouched, and that apps looking at the original place still see
the new one; the result message and History title say "beside
the new one — kept both", never "where it came from", and
restore/delete warnings are shown, not swallowed. **Delete now**
per item behind its own inline irreversibility confirm, enforced
in app-api (`irreversible_confirmed` flag; CLI already required
`--yes`); damaged items and hardlinked items say before and
after that the space back may be less than shown, possibly
0 bytes (`may_free_zero_bytes` / `payload_damaged` /
`payload_missing` are in the DTO and the plain message). Bulk "Put back everything from this clean"
per batch. Damaged payloads are labelled, Put back disabled with
the reason, Delete now still available. Empty state explains the
undo window. Store problems from the manifest scan are surfaced,
never swallowed.

### History

Audit log in plain language, newest first, grouped by day
("Cleaned — moved to Cleaned items", "Skipped — left alone",
"Put back", "Deleted for good", "Docker deleted for good — cannot
be put back", …) with plain reason from the audit detail when
present. Technical toggle (or per-row expand) shows action code,
target, verdict, bytes and the full audit detail JSON. Export
button downloads the **full** history as JSON (export fetches
every row; the on-screen page is capped and discloses
"Showing X of Y entries" with Load more — CLI `--json` likewise
exports every row and human output discloses its `--top` cap).
Every executor action appears,
including skips, refusals and purges — this is the trust surface.

### Settings additions

Quarantine retention days (1–90), quarantine location (empty =
default), reclaim on/off kill switch, and the D5 toggle with plain
warning copy (default off; turning it on is the user's explicit
choice, it never pre-ticks anything). Existing validation in core
config parsing rejects out-of-range values before any write.

## 2. Command layer (`tidyard-app-api`, no policy in frontend)

New commands, all orchestration over `tidyard-core` executor APIs:

- `run_scan` (existing) now also returns `cleanup` info:
  retention days, reclaim on/off, D5 flag, and
  `check_first_offered_ids` computed by core `check_first_offered`.
  The frontend renders tickability from that list; it does not
  re-decide eligibility.
- `execute_cleanup(request, progress, cancelled)` — request carries
  ticked ids grouped by kind (`filesystem_ids`, `check_first_ids`,
  `docker_ids`, `worktree_ids`) plus `docker_irreversible_confirmed`.
  Grouping is presentation only: app-api re-discovers everything and
  revalidates every id against the fresh plan/items. An id in the
  wrong group, no longer Safe, or never offered is reported plainly
  as not cleaned — it is never executed under another group's
  approval type.
  - Refused before any mutation: nothing ticked; Docker ticked
    without the separate irreversible confirm; Check-first ticked
    while D5 is off (consent basis changed since the review).
  - **Re-preview binding** (the CLI P2-7 pattern, per group):
    discover → preview (`preview_clean_approved` /
    `preview_docker_clean` / `preview_worktree_clean`) →
    re-discover → approval types constructed in app-api from ticked
    ids ∩ previewed `would-*` (or Safe-but-for-kill-switch, so the
    refusal is reported per item) ∩ still present → execute via
    `Executor::execute_scoped` / `execute_worktrees` /
    `execute_docker`. Approval types are never constructed in the
    frontend and never cross groups: `BatchApproval` (mixed
    batch + individually-ticked Check-first), `WorktreeApproval`,
    `DockerApproval::approve_irreversible`.
  - Check-first filesystem actions are constructed in app-api from
    fresh NEEDS-DECISION items that core `check_first_offered`
    approves for offering; the executor's D5 re-proof (individually
    approved + flag on + unknown process check is the sole blocker
    + age proof) remains the final word and skips anything else.
  - Docker discovery for execution uses full untruncated accounting
    (`docker_report_at(endpoint, usize::MAX)`), like the CLI, not
    the scan's top-50 display truncation. Docker unreachable ⇒ that
    group is reported skipped with a plain reason; filesystem and
    worktree groups are unaffected (partial failure is normal).
  - Execution order: filesystem (reversible) → worktrees → Docker
    (irreversible last). One `Executor` (one store lock, audit
    preflight per group inside core). Cancel checked between
    groups; unstarted groups are reported as not cleaned.
  - Response merges the three core reports with preview-skipped and
    missing/stale ticked ids (plain reasons preserved, not replaced
    by a misleading "not approved") and an app-api summary computed
    from the outcomes (counts; reversible vs irreversible bytes;
    measured Docker bytes kept separate from estimates).
- `list_cleaned_items` — `Executor::list_quarantine` + retention,
  store root, manifest problems, startup-cleanup report, server
  `now_unix` for countdowns. Read-only; works with kill switch off.
- `restore_cleaned_item(uid, keep_both, create_parent)` — structured
  response (`restored` / `conflict` / `failed` + plain message) so
  the keep-both choice is a UI flow, not an error string parse.
- `delete_cleaned_item_now(uid, irreversible_confirmed)` —
  `Executor::purge` (new narrow wrapper; engine
  kill-switch/audit/lock guards unchanged); refused before any
  mutation without the confirm flag, like the Docker/worktree
  confirms in `execute_cleanup`.
- `get_audit_history(limit)` — audit rows with app-api plain
  title/reason mapping plus `total` / `has_more` so caps are
  disclosed; `limit == 0` returns every row (export). Raw detail
  JSON preserved for technical mode and export.

Core additions (minimal, executor-owned): mixed
batch+individual `BatchApproval` constructor,
`preview_clean_approved` (dry-run re-proof honouring individual
approval, no store/audit/lock — without it a D5 item could never
preview as would-quarantine, so re-preview binding would exclude
exactly the items D5 exists for), `Executor::purge`, and
`check_first_offered`.

CLI parity additions: `tidyard quarantine delete-now <uid> --yes`
(dry explanation without `--yes`, deletes nothing),
`tidyard history [--json] [--top N]` (audit log, plain + technical
fields; `--json` exports every row, human output discloses the
`--top` cap), and worktree removal now needs
`clean --worktrees --yes --irreversible` like Docker. Existing
CLI already covers clean (filesystem/Docker), quarantine
list/restore/purge-expired.

## 3. Demo mode

Browser preview (`npm run dev`, no Tauri) keeps labelled demo data
and gains a **simulated** clean flow: ticking, Docker confirm,
progress, results (including one clearly-labelled simulated skip),
Cleaned items with working Put back / Delete now against in-memory
demo state, and History rows appended by the simulation. The demo
strip and results screen say "Demo data / simulated — nothing on
this computer was touched". No real mutation is possible in the
browser: demo state lives only in page memory. Demo config shows
D5 off by default, so Check-first rows are not tickable in the
review video unless the toggle is turned on in Settings (the video
shows the off state and the plain explanation).

## 4. Honesty rules carried into copy

- Quarantine frees 0 bytes now; space returns for good at expiry or
  delete-now. The footer/results never claim otherwise.
- Docker/worktree bytes are estimates; measured Docker
  `SpaceReclaimed` is shown separately and never added to estimates.
  The vhdx caveat (`VHDX_CAVEAT`) appears with Docker results.
- Skips are first-class results with plain reasons, not footnotes.
- Named Docker volumes, agent history and the pnpm store are never
  offered as tickable, in any group, in any mode.

## 5. Tests

- Core unit: mixed approval semantics; `check_first_offered`
  (D5 off ⇒ none; agent/pnpm/Docker/worktree/Keep never offered).
- App-api integration fixture (temp yard + config + quarantine root
  + history DB): scan → review info → execute ticked Safe item →
  quarantined on disk → list cleaned → restore → bytes back →
  audit history contains clean + restore; Docker ticked without
  irreversible confirm refused with nothing touched; Check-first
  ticked with D5 off refused; stale/unknown ticked id reported
  missing, batch continues; delete-now removes payload + audit row;
  parity: app-api clean result matches direct core
  preview/execute outcome statuses on the same fixture shape.
- Frontend: strict `tsc` build (`npm run build`) plus
  `npm test` — Node unit tests (`app/tests/plain.test.mjs`)
  pinning `plainReason` against the real core reason strings
  (negation audit: "no ignored files", "neither merged nor
  pushed", "not proven safe", "not shared with image layers"
  must never invert), `plainEvidence` unknown-status wording,
  real category keys (`next_build` / `local_ci_cache`), and
  `countdownPlain` exact boundaries (59s / 60s / 3599s / 3600s /
  86399s / 86400s / 25h / 172800s).
- Workspace: `cargo test --workspace`, clippy `-D warnings`, fmt.
- Review pack: headless-Chrome screenshots + 60–90 s video tour
  (review → Docker confirm → progress → results → Cleaned items →
  Put back → History) on labelled demo data.

## 6. Known limits (labelled, not hidden)

- Native Tauri window still unverified (deferred Phase A); the
  review video is browser-preview demo data.
- Cancel stops between groups, not mid-item (executor batches are
  synchronous; per-item re-proof/skip still applies inside a group).
- History export is a browser-style JSON download; behaviour inside
  the native webview is unverified until Phase A.
- D4 wording and the Docker-unticked-by-default choice are part of
  Muhammad's Phase 5 gate review.

## 7. Phase 5 review fixes

H1 plainReason negation audit + tests; H2 countdown exact
boundaries + tests; M1 Docker confirm clears when a tick is
added; M2 extra copies unticked by default with their own
confirm (UI + app-api flag + CLI `--irreversible`), Settings
copy corrected; M3 keep-both location/warnings shown,
delete-now may-free-zero/damaged/missing honesty, History
titles for keep-both/damaged/missing/failed housekeeping;
M4 invalidate + rescan after clean / put-back / delete-now,
Settings save clears ticks; M5 Home reversible vs
cannot-put-back split; M6 History cap disclosed with Load
more and full export. Accessibility: aria-labels carry sizes,
`aria-current` on nav, scroll-padding for the sticky footer,
focus moves to screen headings / drawer / inline confirms and
returns on drawer close, live regions for status messages.
Demo divergences fixed or labelled: real category keys,
worktree containers excluded from totals, consent gates and
D5/kill-switch mirrored, rescan after simulated clean drops
cleaned things, Docker measured bytes are build-cache only,
keep-both naming matches core, damaged/hardlinked cleaned-item
examples included, cancel honoured between groups.
