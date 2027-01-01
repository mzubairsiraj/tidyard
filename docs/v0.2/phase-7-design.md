# v0.2 Phase 7 — Agent-active signals: design note

Status: design written before implementation (2027-01-01), from
Phase 6 `60467a6`, on `feat/v0.2-phase-7-agent-active` (local only;
nothing pushed or published). Plan: `docs/v0.2-plan.md` §4 Phase 7,
decision **D7**. Background: `docs/agent-active-detection.md`
(signals 1–4; Phase C shipped signal 2, newest-file mtime, as
evidence only).

## 1. The honest boundary (unchanged)

No signal in this phase proves "no agent is working here". Every
new signal is **positive-only**: it can warn, and — only where
stated — downgrade `REMOVE` (Safe to clean) to `NEEDS-DECISION`
(Check first) or skip at execution. Absence of a signal is never
evidence of absence, never upgrades anything, and never turns the
Windows/macOS process check from Unknown into a pass. Filesystem
`REMOVE` on Windows therefore still downgrades to Check first via
the unknown process check, exactly as before.

**Completeness proof requirement** (what would have to exist
before any of this could ever *clear* an item, e.g. enable
Windows filesystem `REMOVE`): a documented OS API or a validated
technique that enumerates **every** non-system process and reads
its cwd / open files, with a way to distinguish "process exited"
from "process unreadable" (elevated, other-user, 32-bit), proven
on real Windows across those cases, plus Muhammad's explicit
approval as a safety-rule change. PEB reading
(`NtQueryInformationProcess` + target-memory reads) is
undocumented and bitness-dependent; Restart Manager and handle
enumeration need elevation for completeness. None of these is
attempted here, and no completeness claim is made anywhere in
copy, evidence, or docs.

## 2. What ships

### 2.1 Session-file activity (signal 3) — names and mtimes only

A new core module (`agent_activity.rs`) collects, per agent, the
newest session-file modification time from known locations.
**Privacy rule, absolute:** directory listings and `stat`
metadata (file name, mtime, type) only. File contents —
transcripts, history, `workspace.json`, databases — are never
opened or read, in any code path, including matching. Symlinks
are never followed. Walks are bounded (depth + entry caps) so a
huge session tree cannot stall a scan; hitting a cap only ever
loses a warning, never creates one.

| Agent | Location(s) | Project match? |
|---|---|---|
| Claude Code | `~/.claude/projects/<encoded-project>/…` | **Yes** — the directory name encodes the project path; Tidyard encodes candidate project paths the same way (every non-alphanumeric character → `-`) and compares names. Lossy encoding can in principle collide (`a.b` vs `a-b`); that only ever produces a false *warning/downgrade*, never a false clear. |
| Cursor | `~/.cursor/projects/<encoded-project>/…` | **Yes**, same encoding, best-effort layout. |
| Cursor (editor) | `<config>/Cursor/User/workspaceStorage/<hash>/…` | No — hash is not reversible from the name; reading `workspace.json` to resolve it would read contents. Global signal only. |
| Codex | `~/.codex/sessions/YYYY/MM/DD/…`, `~/.codex/archived_sessions/…`, `~/.codex/history.jsonl` (mtime) | No — file names carry dates/ids, not the project; the project is inside the file, which is never read. Global signal only. |
| Copilot | `~/.copilot/session-state/…`, VS Code `globalStorage/github.copilot-chat/…`, `~/.github-copilot/…` | No — session ids / workspace hashes only. Global signal only. |
| Aider | `.aider.chat.history.md` / `.aider.input.history` **in the project folder**; `~/.aider/…` | **Yes** for the in-project history files (name + mtime in the project/worktree folder or a near ancestor); home location is global only. Contents never read. |

Layouts are best-effort per agent/version: if a layout differs,
the signal is simply absent (evidence-grade, fail-quiet in the
safe direction). Fixture layouts per agent pin the shapes above
in tests.

How signals surface:

- **Matched** (Claude/Cursor encoded dir, Aider in-project): the
  newest matched mtime attaches to the worktree/project item and
  to build-dir items inside it, as structured fields + evidence
  (`agent-session`) + a plain reason when recent:
  "Claude was active in this project 10 minutes ago (session
  file times only — Tidyard never reads your sessions)".
- **Global/unmatched** (Codex, Copilot, editor Cursor, Aider
  home): attaches as evidence to that agent's agent-state item
  and, when recent, as a discovery note in plain words ("Codex
  was active 10 minutes ago somewhere on this computer — its
  session files do not name the project, and Tidyard never reads
  them, so this cannot be matched to a project"). Global activity
  **never** downgrades a specific item: it does not prove this
  project is the active one.

### 2.2 Recent-activity rule D7 — flag, default OFF

New config `recent_activity_blocks_remove` (default **false**,
Settings toggle, plain wording). The window is fixed at
**60 minutes**: newest file changed strictly less than 60
minutes ago (a future mtime from clock skew counts as recent —
conservative). "Recent activity" for an item means any of:

- newest file **inside** the item/worktree is < 60m old
  (signal 2; per-item newest mtime now carried through
  discovery, not just per-scan totals), or
- a **matched** agent session for its project/worktree is
  < 60m old (§2.1), including activity matched to the owning
  worktree of a build dir.

Behaviour:

- **Flag OFF (default): evidence only**, as Phase C shipped.
  Verdicts are byte-for-byte what they were before this phase;
  recent activity shows as evidence + plain reason and changes
  nothing. This preserves D7 as Muhammad's decision: the flag
  exists, defaulting to today's behaviour, and turning it on is
  the approval.
- **Flag ON:** recent activity downgrades a would-be `REMOVE`
  to `NEEDS-DECISION` (Check first) in the classifier — never
  to `KEEP-ACTIVE`, never an upgrade, Docker items unaffected
  (no filesystem newest-file signal). The executor re-proves
  with fresh signals immediately before acting (fresh scan
  newest-file + fresh matched-session check + pre-move
  callback), so an item that became active after the scan is
  skipped with a plain reason even if the scan said Safe.
  Worktree removal re-proof does the same. A D7-downgraded
  Check-first filesystem item is *not* silently cleanable via
  the D5 individually-ticked rule: D5's sole-blocker proof
  (hypothetical process pass ⇒ REMOVE) runs through the same
  classifier, so with D7 on and recent activity the hypothetical
  is still Check first and D5 does not apply. Auto-clean (D3)
  only ever takes `REMOVE`, so D7-on recent items are excluded
  there by construction.

### 2.3 Windows positive-only lock signal

At execution re-proof only (filesystem quarantine + worktree
removal; not during discovery, where walking every item again
would double scan cost for a warning the re-proof repeats
anyway), on Windows Tidyard probes a bounded sample of files
inside the item (entry/probe caps, newest first among those
seen), and only after fresh classification proved the item
eligible (review M4 — ineligible items are never probed):
`CreateFileW` with `FILE_READ_ATTRIBUTES` (no data access)
and **share mode 0**, `FILE_FLAG_OPEN_REPARSE_POINT`, the
opened handle verified to be a plain file (not reparse /
directory / placeholder), closed immediately, contents
never read. Dry-run reports disclose these momentary opens. A sharing/lock
violation (errors 32/33) is a **positive** signal: some process
has that file open incompatibly right now ⇒ skip with plain
reason "An app is using a file in here right now, so it was
skipped". Every other outcome — opened fine, access denied,
vanished, cap reached, non-Windows — is *no signal*, recorded
as such in evidence, and proves nothing.

Guard rails on the probe itself: symlinks/reparse points
(including a symlinked probe/session root, L1),
cloud-placeholder (offline/recall) files, and the unified
sensitive/session name list shared with the executor and
git proofs (`.env*`, keys, credentials, Aider history,
transcripts — H2) are never opened; the probe never
reads bytes; the exclusive open is momentary. False positives
(antivirus, indexer, editor) only ever skip an item — the safe
direction, and the quarantine move would likely have failed on
Windows anyway.

Rejected alternatives, recorded: Restart Manager
(`RmStartSession`/`RmRegisterResources`/`RmGetList`) would name
the holding process, but needs a large hand-rolled FFI struct
surface plus service interaction, still proves nothing by
absence, and the plain reason does not need the app's name.
Handle enumeration / PEB reading: see §1 completeness. The
existing process-name evidence (Toolhelp, names only) plus
recent session evidence remain the discovery-time Windows
signals; the lock probe adds the execution-time positive.

Runtime status: the probe is Windows-only FFI, compile/clippy
verified for `x86_64-pc-windows-gnu` in the VM and
**runtime-unverified** until Muhammad's Windows validation
(steps in the gate report). The surrounding logic (caps,
ordering, skip decision) is pure and unit-tested on Linux with
an injected probe.

## 3. Plain language

New/changed user-facing strings follow round 3: "Claude was
active in this project 10 minutes ago", "Files in here changed
10 minutes ago — someone may be working here, so this is Check
first", "An app is using a file in here right now, so it was
skipped". `plain.ts` translates the new reasons/evidence;
negation order is pinned by `app/tests/plain.test.mjs` (recent
activity must not fall into the agent-history branch, unknown
must not read as recent or as clear).

## 4. Tests

- Fixture session layouts per agent (Claude/Cursor encoded,
  Codex dated, Copilot session-state + globalStorage, Aider
  in-project + home): matched vs global, newest-mtime wins,
  caps, symlink not followed.
- Privacy: session files with unreadable contents (mode 000,
  and a FIFO where the OS allows — opening it would block, so
  completing proves contents are never opened) still yield
  mtime signals; no content string ever appears in evidence,
  reasons, or notes.
- D7 off: recent newest-file + matched session ⇒ verdict
  unchanged (evidence only). D7 on: `REMOVE` ⇒ Check first in
  classifier (worktree, build dir incl. owner-inherited,
  cache), boundary at exactly 60m, future mtime, property test
  (recent + flag on ⇒ never `REMOVE`).
- Executor re-proof: item clean at plan time, file touched /
  session file appears before clean ⇒ skipped when D7 on,
  cleaned when D7 off; D5 does not bypass D7; worktree preview
  likewise. Lock-probe logic via injected probe (positive ⇒
  skip, everything else ⇒ no signal).
- Config default off + round-trip; Settings toggle; frontend
  build + plain tests; Windows-gnu clippy/check.

## 5. Review fixes (H1–H2, M1–M4, L1–L3)

- **H1** Owner newest-file flows through
  `OwnerWorktreeState` (fresh owner scan) into executor
  re-proof and, via `Item.owner_newest_file_mtime_unix`
  set by the classifier, into `check_first_offered`;
  regression: D5 individually-approved + D7 + owner-recent
  (item itself old) still skips.
- **H2** One unified sensitive/session predicate
  (`agent_activity`) for executor, git and probe, incl.
  Aider history; probe opens `FILE_READ_ATTRIBUTES` +
  `OPEN_REPARSE_POINT` and verifies the handle.
- **M1** `categories.agent_state` off also stops session
  lookups in executor/worktree re-proof, not only discovery.
- **M2** Project-ancestor matching is bounded (16 levels)
  and stops before home/root — a session in `~` matches no
  project under it.
- **M3** Old/absent activity evidence is unknown/neutral
  wording ("does not prove nobody is working here"), never
  a pass, in core evidence and `plain.ts`.
- **M4** Lock probe runs only after eligibility is proven;
  Windows dry-run reports disclose the momentary opens.
- **L1** Symlinked probe/session roots are never followed.
- **L2** One global entry budget (60k) per session
  collection/match, on top of per-root caps.
- **L3** Category newest-file mtime is per-category
  (`CategoryTotal.newest_file_mtime_unix`), not the
  scan-root total.

## 6. Honest limits

- Session layouts are best-effort and version-dependent; a
  changed layout silently loses the warning (never invents one).
- Encoded-path matching is lossy; collisions warn/downgrade
  only.
- Global signals (Codex/Copilot) cannot be matched to a project
  without reading contents, which Tidyard will not do — so an
  active Codex session in a worktree is caught only by
  newest-file/process/lock signals, not by its session files.
- The lock probe samples; a locked file outside the sample is
  missed, and absence proves nothing (§1).
- Windows lock probe + session layouts on real Windows are
  runtime-unverified until Muhammad's validation.
