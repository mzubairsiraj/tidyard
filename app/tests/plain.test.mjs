// Plain-language tests (Phase 5 review H1/H2). Run: npm test
// (Node's built-in runner + type stripping; plain.ts imports
// types only, so no build step is needed.)
//
// The reason strings below are the real strings tidyard-core
// emits (classifier.rs / docker.rs / git.rs / process.rs), plus
// the demo seeds. Negated forms must never translate to their
// opposite: that inversion is the bug these tests pin.

import assert from "node:assert/strict";
import test from "node:test";
import { countdownPlain, plainEvidence, plainKind, plainReason } from "../src/plain.ts";

const item = (verdict) => ({ verdict });

test("plainReason: proven-safe worktree is not inverted by 'no ignored files'", () => {
  const out = plainReason(
    "clean, merged into the default branch, fully pushed, no ignored files of value",
    item("REMOVE"),
  );
  assert.match(out, /nothing inside would be lost/);
  assert.doesNotMatch(out, /Contains extra files/);
});

test("plainReason: merged/pushed negations", () => {
  assert.match(
    plainReason("3 commit(s) neither merged into the default branch nor pushed"),
    /neither in the main project nor saved online/,
  );
  assert.match(
    plainReason("main worktree, 7 commits neither merged nor pushed"),
    /main project copy — never removed/,
  );
  assert.match(
    plainReason("fully pushed but not merged into the default branch (open PR / unfinished work?)"),
    /saved online, but it is not in the main project yet/,
  );
  assert.match(
    plainReason(
      "merged into the default branch locally, but 2 commit(s) are not on any remote-tracking branch (merge may be unpushed)",
    ),
    /not saved online yet/,
  );
  assert.match(
    plainReason("not merged into the default branch, and pushed state is unknown (no remote)"),
    /cannot tell if the work is saved online/,
  );
  assert.match(
    plainReason("merged into the default branch, but there is no remote to prove it is backed up"),
    /no online copy to prove/,
  );
  assert.match(plainReason("merged state could not be determined"), /could not check/);
});

test("plainReason: ignored files, known vs unknown", () => {
  assert.match(
    plainReason("2 ignored file(s)/dir(s) would be destroyed by removal (including sensitive-looking names like .env)"),
    /settings or passwords file/,
  );
  assert.match(
    plainReason("owner worktree has ignored files that removal would destroy"),
    /extra files that are not saved anywhere else/,
  );
  const unknown = plainReason("ignored files could not be listed");
  assert.match(unknown, /could not list/);
  assert.doesNotMatch(unknown, /Contains extra files/);
  assert.match(
    plainReason("ignored-file listing hit Tidyard's safety cap and was cut short; the remainder is unproven"),
    /could not list/,
  );
});

test("plainReason: unproven never reads as proven", () => {
  for (const reason of [
    "regenerable directory, but safety not proven (unknown owner/age/process)",
    "cache age/process unknown — not proven safe",
    "not proven safe",
    "Docker did not report container usage; unknown = unsafe",
    "process check unavailable — downgraded from REMOVE (unknown is never safe)",
    "partial process snapshot — downgraded from REMOVE (unknown is never safe)",
    "owner project state unknown — needs a decision",
    "owning worktree has ignored files or unproven state — decision needed first",
  ]) {
    assert.match(plainReason(reason, item("NEEDS-DECISION")), /could not prove|could not check/, reason);
  }
});

test("plainReason: docker forms", () => {
  assert.match(plainReason("named volume: never auto-deleted, a human decides"), /never removes/);
  assert.match(
    plainReason("Docker volume not proven anonymous (needs the com.docker.volume.anonymous label) — never an auto-remove candidate"),
    /cannot prove is unnamed/,
  );
  assert.match(
    plainReason("anonymous volume (Docker-labelled, lowercase 64-hex name), no container references it"),
    /Unnamed saved app data no app is using/,
  );
  assert.match(
    plainReason("unused but shared with image layers — builder prune would not free these bytes while those images exist"),
    /free nothing/,
  );
  assert.match(plainReason("unused build cache, not shared with image layers"), /Not used by any recent build/);
  assert.match(plainReason("build cache in use"), /using this build cache right now/);
  assert.match(
    plainReason("image has no tag but is still referenced by digest; not dangling — a human decides"),
    /referenced by its fingerprint/,
  );
  assert.match(
    plainReason("dangling image (no tag or digest reference), no container uses it"),
    /unnamed app copy no app is using/,
  );
  assert.match(plainReason("tagged image not used by any container"), /downloaded on purpose/);
  assert.match(plainReason("used by 3 container(s)"), /using this right now/);
  assert.match(plainReason("referenced by 1 container"), /using this right now/);
  assert.match(plainReason("container is exited; its writable layer is reclaimable"), /has finished/);
  assert.match(plainReason("container is running"), /running or paused/);
});

test("plainReason: recent/active regenerable dirs are not 'ready to clean'", () => {
  assert.match(
    plainReason("regenerable but only 5d old (< min_age_days 30)", item("KEEP-ACTIVE")),
    /Used recently/,
  );
  assert.match(plainReason("cache used 2d ago (< min_age_days 30)", item("KEEP-ACTIVE")), /Used recently/);
  assert.match(plainReason("used 2 days ago — inside the 30-day policy", item("KEEP-ACTIVE")), /Used recently/);
  assert.match(plainReason("owner worktree is active today", item("KEEP-ACTIVE")), /Being worked on/);
  assert.match(plainReason("dirty: 1 staged, 0 unstaged, 2 untracked — removal would lose work"), /lose work/);
  assert.match(plainReason("process running inside this item"), /running inside/);
  assert.match(
    plainReason("project files outside known regenerable directories", item("NEEDS-DECISION")),
    /not a known leftover/,
  );
});

test("plainReason: proven old regenerable/cache ages", () => {
  assert.match(
    plainReason("regenerable directory, 74d old, no process inside, no active owner", item("REMOVE")),
    /Not used in 74 days, and apps can recreate it/,
  );
  assert.match(plainReason("crate downloads, re-fetchable, 61 days old", item("REMOVE")), /Not used in 61 days/);
  assert.match(
    plainReason("cache 61d old (>= min_age_days 30), no process inside — reclaimable is an estimate", item("REMOVE")),
    /Not used in 61 days|recreate/,
  );
  assert.match(
    plainReason("regenerable directory inside a worktree proven clean+merged+pushed", item("REMOVE")),
    /recreate|saved online/,
  );
});

test("plainReason: agent history and shared store", () => {
  assert.match(
    plainReason("agent state/transcripts — human decision in v0.1, never auto-removed"),
    /AI session history/,
  );
  assert.match(
    plainReason("shared hardlink store — deleting it breaks every project's node_modules links"),
    /Shared by all your projects/,
  );
});

test("plainEvidence: unknown is neither pass nor fail wording", () => {
  assert.match(plainEvidence("age", "unknown", ""), /does not know/);
  assert.match(plainEvidence("age", "fail", ""), /Used recently/);
  assert.match(plainEvidence("in-use", "unknown", ""), /could not tell/);
  assert.match(plainEvidence("clean", "unknown", ""), /could not check/);
  assert.match(plainEvidence("merged", "unknown", ""), /could not tell/);
  assert.match(plainEvidence("pushed", "unknown", ""), /could not tell/);
  assert.match(plainEvidence("process", "unknown", ""), /could not check running apps/);
  assert.match(plainEvidence("process", "pass", ""), /No app is running/);
  assert.match(plainEvidence("ignored-files", "pass", ""), /No extra files/);
  assert.match(plainEvidence("ignored-files", "unknown", ""), /could not list/);
});

test("plainKind: real core category keys", () => {
  const base = { path_or_ref: "D:\\p\\apps\\web\\.next", project: "p", agent: null };
  assert.equal(plainKind({ ...base, category: "next_build" }).name, "Website build files");
  assert.equal(
    plainKind({ ...base, category: "local_ci_cache", path_or_ref: "C:\\Users\\dev\\.cache\\act" }).name,
    "Test-runner files",
  );
});

test("countdownPlain: exact boundaries", () => {
  const now = 1_700_000_000;
  const at = (secs) => countdownPlain(now + secs, now);
  assert.match(at(0), /run out/);
  assert.match(at(-3600), /run out/);
  assert.equal(at(1), "Can be put back for less than a minute");
  assert.equal(at(59), "Can be put back for less than a minute");
  assert.equal(at(60), "Can be put back for 1 more minute");
  assert.equal(at(119), "Can be put back for 1 more minute");
  assert.equal(at(120), "Can be put back for 2 more minutes");
  assert.equal(at(3599), "Can be put back for 59 more minutes");
  assert.equal(at(3600), "Can be put back for 1 more hour");
  assert.equal(at(7199), "Can be put back for 1 more hour");
  assert.equal(at(7200), "Can be put back for 2 more hours");
  assert.equal(at(86399), "Can be put back for 23 more hours");
  assert.equal(at(86400), "Can be put back for 1 more day");
  assert.equal(at(90000), "Can be put back for 1 more day"); // 25h, not 2 days
  assert.equal(at(172799), "Can be put back for 1 more day");
  assert.equal(at(172800), "Can be put back for 2 more days");
  assert.equal(at(14 * 86400), "Can be put back for 14 more days");
});

test("plainReason: Phase 7 recent activity / agent active (D7 off and on)", () => {
  // Evidence-only (D7 off): specific minutes, no Check-first claim,
  // and NOT swallowed by the agent-history "session" branch.
  const off = plainReason(
    "Claude was active in this project 5 minute(s) ago (session file times only; contents never read) (evidence only; recent_activity_blocks_remove is off, verdict unchanged)",
    item("REMOVE"),
  );
  assert.match(off, /Claude was active in this project 5 minutes ago/);
  assert.match(off, /never reads your sessions/);
  assert.doesNotMatch(off, /session history/);
  assert.doesNotMatch(off, /Check first/);
  // D7 on downgrade.
  const on = plainReason(
    "Claude was active in this project 5 minute(s) ago (session file times only; contents never read); downgraded from Safe to clean to Check first because recent_activity_blocks_remove is on",
    item("NEEDS-DECISION"),
  );
  assert.match(on, /Claude was active in this project 5 minutes ago, so this is Check first/);
  assert.match(
    plainReason(
      "recent activity: newest file modified 10m ago — possible active agent; downgraded from Safe to clean to Check first because recent_activity_blocks_remove is on",
      item("NEEDS-DECISION"),
    ),
    /Files in here changed 10 minutes ago.*Check first/,
  );
  assert.match(
    plainReason(
      "recent activity: newest file modified 10m ago — possible active agent (evidence only; recent_activity_blocks_remove is off, verdict unchanged)",
      item("REMOVE"),
    ),
    /Files in here changed 10 minutes ago — someone may be working there/,
  );
  assert.match(
    plainReason("file-lock positive: dep/index.js is open in another app (positive-only probe; absence would prove nothing)"),
    /An app is using a file in here right now/,
  );
});

test("plainEvidence: Phase 7 signals, unknown is neither recent nor clear", () => {
  assert.match(plainEvidence("recent-activity", "fail", ""), /changed recently/);
  // M3: old activity is neutral/unknown, never a clear pass.
  const neutral = plainEvidence(
    "recent-activity",
    "unknown",
    "newest file seen modified 2h ago; no recent change was seen, but that does not prove nobody is working here",
  );
  assert.match(neutral, /No recent file changes were seen/);
  assert.match(neutral, /does not prove nobody is working here/);
  const unknown = plainEvidence("recent-activity", "unknown", "");
  assert.match(unknown, /could not tell/);
  assert.doesNotMatch(unknown, /changed recently|No recent/);
  assert.match(plainEvidence("agent-session", "fail", ""), /active in this project recently/);
  const neutralSession = plainEvidence(
    "agent-session",
    "unknown",
    "Claude session files for this project last changed 2h ago",
  );
  assert.match(neutralSession, /No recent AI session activity was seen/);
  assert.match(neutralSession, /does not prove nobody is working here/);
  assert.match(plainEvidence("agent-session", "unknown", ""), /could not tell/);
  assert.match(plainEvidence("agent-session-global", "unknown", ""), /somewhere on this computer/);
  assert.match(plainEvidence("file-lock", "fail", ""), /using a file in here right now/);
  assert.match(plainEvidence("file-lock", "unknown", ""), /could not tell/);
});
