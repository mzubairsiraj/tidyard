# Agent-active detection — design + Phase C spike

Question (Muhammad, 2026-12-29 validation): how does Tidyard know a
worktree is actively being worked on by an agent right now?

Honest answer today: a worktree `REMOVE` verdict proves git state
(clean + merged + pushed + no ignored files of value). It does not
prove no agent is sitting in the worktree. This document designs the
signals that could close that gap, and records what Phase C shipped:
evidence only, no verdict change. Making any of these signals change
a verdict is a safety-rule change needing Muhammad's explicit
approval.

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

### 2. Recent file modification inside the worktree — SHIPPED as evidence
- Phase C: the scanner now records `newest_file_mtime_unix` per scan
  (metadata already fetched; free). Worktree inspection turns it
  into a `recent-activity` evidence check and, when the newest file
  is under 60 minutes old, a reason line:
  "recent activity: newest file modified Xm ago — possible active
  agent (evidence only; verdict unchanged)".
- Strength: catches an agent actively writing files, on every OS,
  with no new syscalls. Weaknesses: false positives (a fresh
  checkout, `pnpm install`, or build touches thousands of files with
  no agent present); false negatives (an agent thinking/reading, or
  working in a different directory, writes nothing). That asymmetry
  is why it is evidence, not a verdict input: it can warn, it cannot
  clear.
- If Muhammad approves a rule change later, the conservative form
  would be: recent activity downgrades worktree `REMOVE` to
  `NEEDS-DECISION` (never upgrades anything). Threshold (60m) would
  become configurable.

### 3. Agent session-file activity — designed, not implemented
- Claude Code / Codex / Cursor keep session state under known
  locations (`.claude`, `.codex`, `.cursor`, …), already discovered
  as agent-state items with mtimes.
- A cheap, privacy-safe signal: newest mtime among session files
  whose *path* references the project (some agents encode the
  project path in the session directory name). Filenames and mtimes
  only — contents (transcripts) are never read.
- Weaknesses: layout differs per agent and version; path encoding
  is lossy; a session file can be touched by a session working
  elsewhere in the same repo. Evidence-grade only, same as signal 2.
- Implementation sketch when wanted: during discovery, for each
  known agent-state location, record newest mtime per immediate
  subdirectory; match subdirectory names against worktree paths
  using each agent's known encoding; attach as evidence to the
  worktree item. Needs fixture layouts per agent before shipping.

### 4. File locks / open handles — rejected for now
- Windows Restart Manager / `NtQuerySystemInformation` handle
  enumeration can show which processes hold files open, but needs
  elevation for completeness and has the same partial-snapshot
  false-safe problem as PEB reading. Unix `lsof`-style scanning is
  possible via `/proc/<pid>/fd` but duplicates signal 1 at higher
  cost. Revisit only if signals 1–3 prove insufficient in practice.

## Decision recorded (Phase C)
- Ship signal 2 as evidence/reason only. Verdicts unchanged.
- Signals 3–4 remain design-only.
- Any future verdict use (downgrade on recent activity, or enabling
  Windows filesystem `REMOVE`) is a separate safety-rule decision
  for Muhammad, with this document as the evidence base.
