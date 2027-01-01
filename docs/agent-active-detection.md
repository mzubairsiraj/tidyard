# Agent-active detection — design + Phase C spike

Question (Muhammad, 2026-12-29 validation): how does Tidyard know a
worktree is actively being worked on by an agent right now?

Honest answer today: a worktree `REMOVE` verdict proves git state
(clean + merged + pushed + no ignored files of value). It does not
prove no agent is sitting in the worktree. This document designs the
signals that could close that gap. Phase C shipped signal 2 as
evidence only; v0.2 Phase 7 shipped signal 3 and a positive-only
form of signal 4, plus the D7 flag (`recent_activity_blocks_remove`,
**default off**) that lets recent activity downgrade Safe to clean
to Check first only when the user explicitly turns it on. Design:
`docs/v0.2/phase-7-design.md`.

## Signals, ranked by proof strength

### 1. Process working directory inside the item
- Unix: implemented (Phase 2). `/proc/<pid>/cwd` symlinks; a cwd
  inside an item forces `KEEP-ACTIVE` for filesystem items.
- Windows: no supported API for another process's cwd. The known
  technique (`OpenProcess` + `NtQueryInformationProcess` + reading
  the PEB's `ProcessParameters.CurrentDirectory` from target memory)
  is undocumented, bitness-dependent, and fails for elevated or
  other-user processes. A partial snapshot is false-safe: "no cwd
  found" could mean "agent process unreadable". Current behaviour:
  check stays `Unknown`, filesystem `REMOVE` downgrades to
  `NEEDS-DECISION`, evidence names agent/dev-like processes that are
  running (Toolhelp snapshot, names only).
- To ever enable Windows `REMOVE`, we would need a completeness
  proof (every non-system process readable, validated on real
  Windows) plus Muhammad's approval. Not attempted.

### 2. Recent file modification inside the worktree — SHIPPED
- Phase C: the scanner records `newest_file_mtime_unix` per scan;
  Phase 7 carries it per item (per-directory rollup in discovery,
  fresh scan at executor re-proof, worktree inspection for
  removal). When the newest file is under 60 minutes old the item
  shows: "Files in here changed Xm ago — someone may be working
  here".
- Strength: catches an agent actively writing files, on every OS,
  with no new syscalls. Weaknesses: false positives (a fresh
  checkout, `pnpm install`, or build touches thousands of files with
  no agent present); false negatives (an agent thinking/reading, or
  working in a different directory, writes nothing). That asymmetry
  is why it can warn but never clear.
- Verdict use is D7-gated: default off = evidence only (Phase C
  behaviour, unchanged). With `recent_activity_blocks_remove =
  true`, recent activity downgrades worktree/build-dir/cache
  `REMOVE` to `NEEDS-DECISION` (Check first) in the classifier and
  at executor/worktree re-proof. Never an upgrade, never
  KEEP-ACTIVE. Turning the flag on is the safety-rule approval.

### 3. Agent session-file activity — SHIPPED (Phase 7)
- Newest session-file mtime per agent from known locations,
  **filenames/mtimes only — contents (transcripts, history,
  `workspace.json`, databases) are never opened or read**, in any
  code path including matching. Symlinks never followed; walks
  bounded. Fixture layouts per agent pin the shapes in tests;
  layouts are best-effort per version and a changed layout only
  loses the warning.
- **Matched to a project** only where the name encodes it:
  Claude `~/.claude/projects/<encoded>/…` and Cursor
  `~/.cursor/projects/<encoded>/…` (encode candidate paths,
  compare names; lossy collisions only false-warn), and Aider
  in-project history files (`.aider.chat.history.md`,
  `.aider.input.history`). Matched recent activity behaves like
  signal 2 under D7 and shows as "Claude was active in this
  project Xm ago (session file times only)".
- **Global only** where names carry no project: Codex
  `~/.codex/sessions/YYYY/MM/DD/…` (+ archive/history mtime),
  Copilot `~/.copilot/session-state/…` and VS Code
  `globalStorage/github.copilot-chat/…`, Cursor editor
  `workspaceStorage/<hash>/…`, Aider `~/.aider/…`. Shown as a
  plain note ("Codex was active Xm ago somewhere on this
  computer…") and evidence on the agent-state item. Global
  activity **never** downgrades a specific item: it does not
  prove this project is the active one, and resolving it would
  mean reading contents.

### 4. File locks / open handles — positive-only probe shipped (Phase 7)
- At execution re-proof only (filesystem quarantine + worktree
  removal), on Windows a bounded sample of files inside the item
  is probed only after the item is proven eligible, with
  `CreateFileW(FILE_READ_ATTRIBUTES, share=0,
  OPEN_REPARSE_POINT)` plus handle verification, closed
  immediately, contents never read; symlinks (incl. a
  symlinked root), cloud placeholders and the unified
  sensitive/session name list (incl. Aider history) are never
  opened. Dry runs disclose the momentary opens in the
  report notes. A sharing/lock
  violation is a **positive**: some app has that file open now ⇒
  skip, plain reason. Every other outcome is no signal and
  proves nothing. Compile/clippy-verified for Windows-gnu;
  runtime-unverified until Windows validation.
- Restart Manager (would name the holding process) was rejected:
  large hand-rolled FFI + service interaction, still proves
  nothing by absence, and the plain reason does not need the
  app's name. Handle enumeration needs elevation for
  completeness. Neither is attempted.
- **Completeness proof requirement** (before any signal could
  ever *clear* an item, e.g. enable Windows filesystem
  `REMOVE`): a documented API or validated technique enumerating
  every non-system process with its cwd/open files,
  distinguishing "exited" from "unreadable" (elevated,
  other-user, 32-bit), proven on real Windows, plus Muhammad's
  explicit approval. PEB reading is undocumented and
  bitness-dependent. No completeness claim is made anywhere.

## Decisions recorded
- Phase C: signal 2 as evidence/reason only. Verdicts unchanged.
- Phase 7 (v0.2): signal 3 shipped as above; signal 4 shipped
  positive-only at execution; D7 implemented as
  `recent_activity_blocks_remove`, **default off** — evidence-only
  behaviour is preserved until the user turns it on, which is the
  approval. Enabling Windows filesystem `REMOVE` (a completeness
  claim) remains a separate safety-rule decision for Muhammad,
  with this document as the evidence base.
