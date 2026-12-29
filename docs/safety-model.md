# Tidyard safety model — what "safe to reclaim" means

Tidyard's whole promise: **it only ever suggests removing what it can
prove is safe, and in v0.1 it deletes nothing at all.** Every item gets
one of three verdicts, always with reasons and evidence you can inspect:

- **REMOVE** — a reclaim *candidate*. Every required proof passed.
  In v0.1 this only puts the item in the dry-run plan (`tidyard plan`).
- **NEEDS-DECISION** — a human must decide. Something is unknown, or the
  item has value a size number can't judge (agent transcripts, named
  Docker volumes, ignored `.env` files).
- **KEEP-ACTIVE** — in use, too recent, dirty, unpushed, or otherwise
  risky to touch.

**Unknown is never safe.** If a check fails, can't run, or returns
"don't know", the verdict can never be REMOVE.

## Rules by category

| Item | REMOVE only when… | Otherwise |
|---|---|---|
| Git worktree | Not the main worktree, not locked/bare, working tree clean (no staged/unstaged/untracked), branch merged into the default branch **and** fully pushed (zero commits missing from remote-tracking branches), no ignored files except regenerable build dirs, size measured, every check succeeded | Dirty or unpushed+unmerged ⇒ KEEP-ACTIVE. Merged-but-unpushed, pushed-but-unmerged, ignored files (`.env`, keys — flagged by name, contents never read), no remote, or any failed check ⇒ NEEDS-DECISION |
| `node_modules`, `target`, `.venv`, `.next`, `dist`/`build`, Python caches | Owning worktree is itself REMOVE (proven clean+merged+pushed), **or** older than `min_age_days` (default 30) with no process running inside and no known owner contradicting it | Owner KEEP-ACTIVE ⇒ KEEP-ACTIVE (an agent may be mid-build). Owner NEEDS-DECISION ⇒ NEEDS-DECISION. Recent ⇒ KEEP-ACTIVE. Unknown age/owner/process ⇒ NEEDS-DECISION |
| Package caches (npm/pnpm/uv/cargo/Playwright) | Older than `min_age_days`, no process inside | Recent ⇒ KEEP-ACTIVE. Unknown age ⇒ NEEDS-DECISION. Size never overrides safety |
| Local CI (`act`) cache/artifacts | Older than `min_age_days`, no process inside | Recent ⇒ KEEP-ACTIVE. Unknown ⇒ NEEDS-DECISION |
| Agent state / transcripts (Claude, Codex, Cursor, …) | **Never in v0.1**, regardless of age | Always NEEDS-DECISION (KEEP-ACTIVE if a process is inside). Old + large is flagged for manual review |
| Docker image | Dangling or unused per the daemon, unique bytes counted (shared layers excluded) | In use ⇒ KEEP-ACTIVE. Tagged-but-unused ⇒ NEEDS-DECISION |
| Docker container | Stopped | Running ⇒ KEEP-ACTIVE |
| Docker volume | Anonymous **and** unreferenced only | **Named volumes are never auto-remove candidates** — a stopped database looks exactly like free space until you delete it. NEEDS-DECISION always |
| Docker build cache | Not in use **and not Shared** per the daemon (Shared = also referenced by image layers; prune frees nothing while they exist — matches `docker system df` reclaimable) | In use ⇒ KEEP-ACTIVE. Unused but Shared ⇒ NEEDS-DECISION, never planned as reclaim |
| `.git` directory | Never directly | KEEP-ACTIVE — removal happens via the worktree action |
| Everything else (project files) | Never | NEEDS-DECISION |

## Universal guards

- **Process inside:** if a running process's working directory is inside
  an item, it is KEEP-ACTIVE — an agent may be mid-session there.
- **Process check unavailable** (e.g. Windows until Phase 7): filesystem
  items can never be REMOVE; they are downgraded to NEEDS-DECISION.
- **No fetch, ever, in read-only mode:** "pushed" means "present on
  remote-tracking branches as of your last fetch". Stale state makes
  Tidyard *more* conservative (false KEEP), with one exception:
  commits force-pushed away upstream can still look pushed locally.
  That is why v0.2 execution must re-check proof immediately before
  acting, and why squash/rebase merges (which look unmerged) only ever
  cause false KEEPs, never false REMOVEs.
- **Estimates are labelled estimates:** reclaimable bytes are allocated
  bytes (Docker: unique bytes). Hardlinks, shared layers, copy-on-write
  clones and VM virtual-disk high-water marks (WSL2/Docker Desktop
  `.vhdx` does not shrink when you delete inside it) mean actual freed
  space can differ.
- **Secrets:** `.env`/key files are flagged by name only. Contents are
  never read. Transcript contents are never read. Nothing leaves the
  machine; there is no telemetry.

## The dry-run plan

`tidyard plan` lists REMOVE items as ordered actions — safest first
(caches → build dirs → Docker cache/objects → worktrees last), largest
first within each group — with the exact command or Docker Engine API
call that *would* run in v0.2. Filesystem actions are **quarantine
moves with a manifest and restore window, never `rm -rf`**. A REMOVE
worktree action covers its constituent directories, so estimated bytes
are never double-counted. NEEDS-DECISION and KEEP-ACTIVE items are
summarised but never planned.

## What v0.2 must do before deleting anything

Re-run every proof immediately before execution, quarantine before
purge, audit-log every action, and never `--force` a worktree removal
or auto-delete a named volume. Those are separate, explicitly approved
steps — see `docs/implementation-plan.md` §9.
