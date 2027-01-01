# Tidyard v0.2 Phase 3 — Docker reclaim via Engine API: design note

Status: design written before implementation (2027-01-01), on branch
`feat/v0.2-phase-3-docker-reclaim` from Phase 2 gate `1d7c140`.
Implements Phase 3 of `docs/v0.2-plan.md` under §2 safety rules and
the Docker verdict rules in `docs/safety-model.md`. Local only; no
push, no publish, no GitHub Actions.

This is the first **irreversible** reclaim phase. Nothing here goes
to quarantine and nothing can be put back, so the consent, re-proof
and audit rules are stricter than Phase 2's, not looser.

## 1. Shape

New module `crates/tidyard-core/src/docker_reclaim.rs` holds the
Docker action logic; it is reachable only through the one core
`Executor` (plan §3: one mutating code path) plus a read-only
preview:

```rust
preview_docker_clean(actions, &config, &endpoint) -> DockerCleanReport
executor.execute_docker(actions, Option<&DockerApproval>, &endpoint)
    -> DockerCleanReport
```

- Input is plan actions (`plan::PlanAction`) with
  `action_kind == "docker_api"` in the four Docker categories.
  Anything else is reported excluded, never executed. The
  filesystem executor continues to refuse Docker actions, and this
  executor refuses filesystem/worktree actions: the two batches
  never mix.
- Transport is the existing raw synchronous HTTP/1.1 client in
  `docker.rs` (unix socket / Windows named pipe / TCP, endpoint
  resolution unchanged: `DOCKER_HOST`, then Docker context, then
  platform default), extended from GET-only to the four mutating
  calls below. No new dependency. The Windows named-pipe worker
  thread + 120 s deadline applies to mutating calls exactly as to
  GETs.
- Execution runs under the Phase 2 store lock (via `Executor`), so
  a Docker batch and a filesystem batch can never run at once, and
  the audit log is preflighted writable before the first mutating
  call. Dry-run preview takes no lock, opens no store, creates
  nothing, and writes no audit rows; it only issues read-only
  `GET /system/df` re-proof calls.

## 2. The only mutating calls that exist

| Action | Request | Scope guarantee |
|---|---|---|
| Build cache | `POST /build/prune?filters={"id":["<one record>"]}` (no `all`; one approved record per call) | The `id` filter is equality on that one record, so scope is exactly the approved record — a dangling record that appears after approval, or an approved subset (`--only`), cannot widen it. Multiple id values in one filter are not relied on (the daemon converts filters to BuildKit selectors, which are ANDed and historically reject multiple values for one field), hence one call per record, children before parents. `all=true`, which would also take Shared/internal records, is never sent. If the daemon nevertheless reports extra deletions, they are noted by id and counted only in the measured group total. |
| Dangling image | `DELETE /images/{id}?noprune=1` | No `force` ever. `noprune=1` stops the daemon also deleting untagged parent images the user never approved. |
| Stopped container | `DELETE /containers/{id}` | No `force`, no `v` (volumes) flag, no `link` flag — volumes are untouched by construction. |
| Anonymous unreferenced volume | `DELETE /volumes/{name}` | No `force`. Only volumes proven anonymous at re-proof — `com.docker.volume.anonymous` label **and** lowercase 64-hex name — can reach this call (§3). |

No other mutating request exists in the code: no `POST
/images/prune`, `/containers/prune`, `/volumes/prune`,
`/system/prune`, no stop/kill, no untag. Mock-daemon tests assert
the exact method+path of every request and that no request ever
contains `force`.

## 3. Named volumes: no code path

Anonymous proof is **both** halves: Docker's
`com.docker.volume.anonymous` label (set on unnamed volumes since
Engine 23 / API 1.42; parsed from `Labels` in `/system/df`) **and**
a lowercase 64-hex name. Shape alone is not proof — a person can
name a volume with 64 hex characters, and a pre-23 anonymous
volume carries no label. Both stay Check-first and are never
deleted (documented limit: pre-23 unnamed volumes, and any other
unlabelled ones, need a human; Tidyard will not guess). The
classifier guard likewise requires the adapter's
`docker-volume-anonymous` evidence, not just the name shape.

A named volume is refused **before any daemon contact**, by shape:
the volume action's name (from `docker:volume:<name>`) must be
exactly lowercase 64 hex. Anything else — a compose name, an
uppercase hex name, a hand-built action — is `excluded` with the
plain reason "Saved app data with a name is never deleted by
Tidyard", even if approved, even if the plan verdict claims
REMOVE. A lowercase-hex volume that passes shape still needs the
label at re-proof (§4): unlabelled (hand-named, compose-labelled,
pre-23) is skipped with a plain explanation and no DELETE. There
is no flag, config, or approval type that widens this. Refusal
tests cover named (zero requests), uppercase (zero requests),
unlabelled hex and compose-labelled hex (re-proof skip, no
DELETE), and labelled anonymous (deletes).

Identity validation for the other kinds is equally strict and
pre-daemon: image id must be `sha256:` + 64 hex, container id 64
hex, build-cache id a conservative token charset (no `/`, `?`,
whitespace or control characters — nothing that could reshape the
request path). The item id must be `docker:<kind>:<ref>` for
exactly that ref, the category must match the kind, and the plan
verdict must be REMOVE (Safe). A Check-first item (tagged-but-
unused image, Shared cache, named volume) handed in as an action
is excluded, never cleaned: Phase 3 offers Safe Docker items
only. Tagged-image individual ticking from the plan (§4 Phase 3)
is **not** implemented in this phase — it needs the Phase 5
per-item UX to be honest; until then tagged images stay
Check-first and untouched.

## 4. Re-proof immediately before each action

The scan verdict is never enough (plan §2). Immediately before
each mutating call the executor fetches a fresh `GET /system/df`
(full, untruncated) and re-derives the object's verdict with the
same labelling rules as v0.1 (`docker.rs` item builders):

- **Image:** still present, still dangling (no meaningful tag
  **and** no meaningful `RepoDigests` reference — a digest-only
  image is named by content, not dangling, and stays
  Check-first), container count exactly `Some(0)`. Safety fields
  are `Option` end to end (`Containers`, volume `RefCount`,
  cache `InUse`/`Shared`): missing or negative ⇒ `None` ⇒
  unknown ⇒ Check-first/skip, never defaulted to the safe value.
  Became tagged, digest-referenced, or in use since the scan ⇒
  skip-and-report, batch continues.
- **Container:** still present, state still `exited`/`created`/
  `dead`. Running/paused/restarting/removing/unknown ⇒ skip.
- **Volume:** still present, still proven anonymous (label +
  lowercase 64-hex), ref count exactly `Some(0)` (unknown ⇒
  skip).
- **Build cache:** one fresh df re-proves the group, then one
  id-filtered prune call per approved record (§2), children
  before parents. An approved subset (`--only`) and dangling
  records that appeared after approval are simply out of scope.
  Approved records that became in-use, Shared, or unknown are
  skipped individually and do not block the rest. Shared records
  are never candidates and the request never carries `all`, so
  Shared cache is excluded twice over. Per-record outcomes are
  verified against each response's `CachesDeleted`: a record the
  daemon kept (internal/frontend, still referenced) is skipped,
  not claimed deleted; extra ids the daemon reports are noted
  by id. `exec.cachemount` records carry a plain clause in
  dry-run/deleted output: a saved build cache folder goes too,
  so the next build may re-download/rebuild what it held.

Object absent from the fresh df ⇒ `already-gone`, a
success-with-note (someone/something already removed it; nothing
to do). The same applies to a `404` from the mutating call
itself (race between re-proof and delete). `409` (in use /
conflict) ⇒ skipped with plain reason. Any other HTTP error,
parse failure, or I/O error ⇒ that action `failed`, batch
continues. Daemon unreachable at re-proof ⇒ that action and
everything after it that needs the daemon is skipped with one
plain "Docker is not reachable" reason; already-completed
actions stand. Partial failure is normal and reported per item.

Duplicate actions (same item id twice) are de-duplicated: the
second is `skipped` as already covered, never double-deleted or
double-counted.

Honest limit: re-proof narrows the race, it does not close it —
between the fresh df and the DELETE another actor can start using
the object. The daemon is the backstop: without `force`, it
refuses (`409`) to delete in-use images/containers/volumes, and
the default cache prune skips in-use/Shared records itself. That
is precisely why no force path exists. One race the daemon does
**not** close: the image single-tag race. If a dangling image
gains exactly one tag (or a digest reference) between re-proof
and `DELETE /images/{id}`, deleting by id can remove that newly
named image; with multiple tags the daemon conflicts instead.
The window is one df→DELETE round trip and the approval list
showed the image as unnamed, but it is a real limit, not a proof
of atomicity.

## 5. Separate irreversible consent (D4)

Docker approval is a **distinct type** from the filesystem
`BatchApproval`; the two cannot be substituted:

```rust
DockerApproval::approve_irreversible(item_ids)  // only constructor
```

Private fields, no `Default`, no conversion from `BatchApproval`.
`execute_docker(actions, None, …)` is dry-run only (full
re-proof, audit rows marked dry-run, no mutating call). Actions
not in the approval set are `not-approved` and audit-logged.

CLI (`tidyard clean --docker`):

- Dry-run by default: lists what would be deleted for good, what
  would be skipped and why, the never-deleted exclusions, and the
  exact rerun command. Nothing is deleted; no store is created.
- `--yes` alone is **refused** for Docker: execution additionally
  requires `--irreversible`, whose help text says in plain words
  that these things cannot be put back. `--irreversible` without
  `--yes` still dry-runs. The refusal happens before any daemon
  mutation and explains both flags.
- Approval binds to the previewed list (Phase 2 P2-7 pattern):
  `--yes --irreversible` previews, re-fetches, and approves only
  ids that previewed as would-delete and are still Safe actions.
  `--only <id>` restricts to named ids and refuses the batch if
  an id is not in the Safe list. Roots are refused with
  `--docker` (Docker has no folder scope; silently ignoring them
  would mislead).
- Filesystem `clean` (no `--docker`) is unchanged and never
  queries or cleans Docker.

Kill switch (`reclaim_enabled = false` or `TIDYARD_NO_CLEAN`)
refuses every Docker action in preview (would-skip) and execute
(refused + audit-logged, no mutating call), rechecked before each
action like Phase 2.

## 6. Audit and honest bytes

Every outcome is audit-logged (`action = "docker-clean"`, target
= item id) when executing through the open executor, including
skips, exclusions, not-approved, already-gone, failures,
kill-switch refusals, and whole-batch aborts (lock lost / audit
unwritable — recorded when the store allows, warned on the
outcome when it does not), with a JSON detail snapshot: batch
id, status, display label (container name + image, image
tag/digest, volume name, cache description — also on the
outcome and in CLI output, which prints the Docker endpoint in
both dry-run and done), plain reason, reasons, evidence, plan +
fresh verdicts, estimated bytes (labelled estimate), endpoint,
reference, and the exact request that ran or would have run.
The store lock is revalidated before every Docker action and
again immediately before each mutating call; losing it stops
the rest of the batch. Dry-run list truncation warns that
unshown Safe items would also be deleted by the rerun command. If an audit write fails
mid-batch, the batch stops before the next mutation (irreversible
actions do not proceed without an audit trail) and the remaining
actions are reported skipped; the failure is a warning on the
outcome that could not be logged. Standalone preview writes
nothing.

Bytes honesty:

- Build-cache prune returns `SpaceReclaimed` per call: the
  measured sum lives only on the report total and the group
  audit row (`bytes_freed`), never on per-record outcomes or
  audit rows. If any prune call fails or is unreadable, the
  measured total is unknown (`None`), never a partial sum.
- Image/container/volume deletes return no space figure, so
  their bytes stay labelled estimates (unique image bytes,
  container writable layer, volume size) and `bytes_freed` stays
  null in audit. Totals keep `est_bytes` and
  `measured_space_reclaimed_bytes` as separate numbers; they are
  never summed into one claim.
- Every report carries the vhdx caveat in plain words: "Docker
  keeps its own disk file. Cleaning inside Docker frees space in
  there, but your Windows disk may not get the space back until
  that file is compacted." (Guided compaction is Phase 8; this
  phase only says so honestly.)

## 7. Tests (mock daemon)

`crates/tidyard-core/tests/docker_reclaim.rs` — stateful mock
daemon over a unix socket (and TCP where the socket is
unavailable) that records every request line and serves
scriptable `/system/df` states and mutating-endpoint responses,
including state changes between calls. CLI tests in
`crates/tidyard-cli/tests/clean_docker_cli.rs` drive the real
binary against a mock daemon via `DOCKER_HOST=tcp://…`.

- Exact requests: happy-path batch (cache + dangling image +
  stopped container + anonymous volume) asserts the precise
  method+path sequence, no `force` anywhere, no `v=` on container
  delete, `noprune=1` on image delete, no `all` on cache prune.
- Named-volume refusal: approved named-volume action ⇒ excluded,
  zero requests; mixed batch ⇒ no named-volume DELETE ever.
  Unlabelled lowercase-hex and compose-labelled volumes ⇒
  re-proof skip, no DELETE; uppercase hex ⇒ excluded, zero
  requests; labelled anonymous ⇒ deletes. Fixture tests cover
  the same matrix plus digest-only images and missing safety
  fields (`Containers`/`RefCount`/`InUse`/`Shared` ⇒ `None` ⇒
  Check-first).
- Consent: `None` approval ⇒ dry-run, GETs only; approval subset
  ⇒ rest not-approved; CLI `--yes` without `--irreversible`
  refused, deletes nothing; `--irreversible` alone dry-runs.
- Re-proof races: image becomes in-use/tagged/digest-referenced,
  container starts running, volume gains a reference or loses
  its anonymous label, cache record becomes Shared/in-use/
  unknown between plan and execute ⇒ skipped, no DELETE for it,
  batch continues. Approved cache subset with unapproved
  dangling records present ⇒ only the approved ids are pruned
  (exact id-filtered requests asserted). Shared cache present ⇒
  prune still runs for the approved records and Shared is
  untouched (no `all`); approved Shared record ⇒ skipped.
  Daemon-reported extra cache deletions ⇒ noted by id.
- Errors: 409 in-use, 404 already-gone (both at re-proof and at
  DELETE), 500, malformed prune response, daemon unreachable
  (whole group skipped plainly), daemon dying mid-batch
  (completed actions stand, rest skipped).
- Kill switch: config and env refuse execute, audit rows
  written, no mutating request; preview reports would-skip.
- Audit completeness: one row per outcome (+ prune group row
  with the measured `SpaceReclaimed` sum; per-record rows carry
  no measured bytes), display label/endpoint/verdicts/evidence/
  estimate labelling in detail JSON. Lock replaced mid-batch ⇒
  next action skipped, no further mutation; lock replaced
  before the batch ⇒ aborted outcomes audit-logged.
- Byte honesty: measured vs estimate kept separate; vhdx caveat
  present.
- Identity refusals: malformed ids, category/id mismatch,
  Check-first plan verdict, filesystem action handed to Docker
  executor (and vice versa already covered in Phase 2).

Gates: `cargo test --workspace`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo fmt --check`, windows-gnu
clippy/check. No push, no publish, no Actions. Live Docker
(Docker Desktop named pipe, real prune semantics, vhdx
behaviour) remains unverified until Muhammad's validation;
exact steps go in the gate report.
