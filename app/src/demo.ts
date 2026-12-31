// Demo data for running the frontend outside Tauri (`npm run dev` in a
// browser). Clearly labelled in the UI; never mixed with live data.
// Inside Tauri every number comes from tidyard-core via IPC.
//
// Shape modelled on a real agentic-coding machine: Docker build cache
// records, act runner image, pnpm store, agent worktrees full of
// node_modules, .next/turbo caches, agent state. Totals, category
// totals and the plan are computed from the items so the demo never
// contradicts itself.

import type {
  ConfigResponse,
  DoctorReport,
  Item,
  PlanAction,
  ScanResponse,
  Verdict,
} from "./types";

const GiB = 1024 ** 3;
const MiB = 1024 ** 2;
const now = Math.floor(Date.now() / 1000);
const daysAgo = (d: number) => now - d * 86400;

interface Seed {
  category: string;
  label: string;
  path: string;
  gib: number;
  verdict: Verdict;
  reclaimableGib?: number;
  apparentGib?: number;
  project?: string;
  agent?: string;
  ageDays?: number | null;
  reason: string;
  evidence: [string, string, string][];
}

function seed(s: Seed): Item {
  return {
    id: `${s.category}:${s.path}`,
    category: s.category,
    category_label: s.label,
    path_or_ref: s.path,
    project: s.project ?? null,
    agent: s.agent ?? null,
    apparent_bytes: Math.round((s.apparentGib ?? s.gib) * GiB),
    allocated_bytes: Math.round(s.gib * GiB),
    reclaimable_bytes:
      s.reclaimableGib === undefined ? null : Math.round(s.reclaimableGib * GiB),
    reclaimable_is_estimate: true,
    verdict: s.verdict,
    reasons: [s.reason],
    evidence: s.evidence.map(([name, status, detail]) => ({ name, status, detail })),
    last_used_at_unix: s.ageDays == null ? null : daysAgo(s.ageDays),
    counts_toward_totals: true,
  };
}

const cacheEvidence: [string, string, string][] = [
  ["in-use", "pass", "not in use by any build"],
  ["shared", "pass", "not shared with image layers"],
  ["age", "pass", "last used over 30 days ago"],
];
const sharedCacheEvidence: [string, string, string][] = [
  ["in-use", "pass", "not in use by any build"],
  ["shared", "unknown", "shared with image layers — prune frees nothing while images exist"],
];

const seeds: Seed[] = [
  // Docker build cache — the biggest single reclaimable block.
  ...[1.12, 1.08, 1.02, 0.87, 0.85, 0.82, 0.79, 0.76, 0.67, 0.67, 0.66, 0.5].map(
    (gib, i): Seed => ({
      category: "docker_build_cache",
      label: "docker build cache",
      path: `docker:build-cache:${["poipalz6", "sg99j6ur", "zyuu0y0l", "tciii2t2", "hgcd6j09", "xogts5xi", "ukqgsq4o", "r8dqy3iq", "ztphi2cu", "tl8xhpvu", "k5f75nm3", "gehnk38v"][i]}…`,
      gib,
      verdict: "REMOVE",
      reclaimableGib: gib,
      ageDays: 34 + i * 3,
      reason: "unused build cache, not shared with image layers",
      evidence: cacheEvidence,
    }),
  ),
  ...[0.72, 0.64, 0.58].map(
    (gib, i): Seed => ({
      category: "docker_build_cache",
      label: "docker build cache",
      path: `docker:build-cache:${["a41f9c2d", "77be01aa", "c903d5e1"][i]}…`,
      gib,
      verdict: "NEEDS-DECISION",
      ageDays: 12 + i * 5,
      reason: "shared with image layers — a human decides",
      evidence: sharedCacheEvidence,
    }),
  ),
  // Docker images.
  {
    category: "docker_image", label: "docker image", gib: 2.2, verdict: "KEEP-ACTIVE",
    path: "docker:image:catthehacker/ubuntu:act-latest", ageDays: 0,
    reason: "used by 1 running container (act CI)",
    evidence: [["in-use", "fail", "referenced by act-CI-verify container"]],
  },
  {
    category: "docker_image", label: "docker image", gib: 1.5, verdict: "NEEDS-DECISION",
    path: "docker:image:semgrep/semgrep:latest", ageDays: 41,
    reason: "tagged image not used by any container — may be a pulled base image",
    evidence: [["in-use", "pass", "no container references it"], ["tagged", "unknown", "age policy decides"]],
  },
  {
    category: "docker_image", label: "docker image", gib: 0.92, verdict: "NEEDS-DECISION",
    path: "docker:image:ghcr.io/acme/api-migrator:sha-983d9f8", ageDays: 18,
    reason: "tagged image not used by any container",
    evidence: [["in-use", "pass", "no container references it"]],
  },
  {
    category: "docker_image", label: "docker image", gib: 0.42, verdict: "KEEP-ACTIVE",
    path: "docker:image:postgres:17-alpine", ageDays: 0,
    reason: "used by 1 running container",
    evidence: [["in-use", "fail", "referenced by servixe-postgres"]],
  },
  {
    category: "docker_image", label: "docker image", gib: 0.26, verdict: "NEEDS-DECISION",
    path: "docker:image:aquasec/trivy:latest", ageDays: 26,
    reason: "tagged image not used by any container",
    evidence: [["in-use", "pass", "no container references it"]],
  },
  // Docker volumes — named volumes are never REMOVE.
  {
    category: "docker_volume", label: "docker volume", gib: 3.7, verdict: "NEEDS-DECISION",
    path: "docker:volume:trivy-cache", ageDays: 9,
    reason: "named volume — never auto-deleted, a human decides",
    evidence: [["named-volume", "unknown", "contents are the owner's call"]],
  },
  {
    category: "docker_volume", label: "docker volume", gib: 1.1, verdict: "KEEP-ACTIVE",
    path: "docker:volume:act-CI-verify-67a6809f…", ageDays: 0,
    reason: "referenced by 1 container",
    evidence: [["in-use", "fail", "act runner volume"]],
  },
  {
    category: "docker_volume", label: "docker volume", gib: 0.05, verdict: "KEEP-ACTIVE",
    path: "docker:volume:servixe_servixe_pgdata", ageDays: 0,
    reason: "referenced by 1 container — this is a database",
    evidence: [["in-use", "fail", "postgres data directory"]],
  },
  // Package caches.
  {
    category: "package_cache", label: "package cache", gib: 4.2, apparentGib: 9.8,
    verdict: "NEEDS-DECISION", path: "C:\\Users\\dev\\AppData\\Local\\pnpm\\store", ageDays: 1,
    reason: "shared hardlink store — deleting it breaks every project's node_modules links",
    evidence: [["hardlinks", "unknown", "apparent 9.8 GiB across projects, 4.2 GiB on disk"]],
  },
  {
    category: "package_cache", label: "package cache", gib: 1.7, verdict: "REMOVE", reclaimableGib: 1.7,
    path: "C:\\Users\\dev\\AppData\\Local\\ms-playwright", ageDays: 96,
    reason: "browser builds for pinned Playwright versions, 96 days old",
    evidence: [["age", "pass", "last used 96 days ago"], ["process", "unknown", "process check unavailable on Windows"]],
  },
  {
    category: "package_cache", label: "package cache", gib: 0.84, verdict: "REMOVE", reclaimableGib: 0.84,
    path: "C:\\Users\\dev\\.cargo\\registry\\cache", ageDays: 61,
    reason: "crate downloads, re-fetchable, 61 days old",
    evidence: [["age", "pass", "last used 61 days ago"]],
  },
  {
    category: "package_cache", label: "package cache", gib: 0.41, verdict: "KEEP-ACTIVE",
    path: "C:\\Users\\dev\\AppData\\Local\\npm-cache", ageDays: 2,
    reason: "used 2 days ago — inside the 30-day policy",
    evidence: [["age", "fail", "recently used"]],
  },
  // Agent worktrees: node_modules per worktree.
  ...["auth-security-api", "auth-security-revocation", "auth-security-session", "auth-security-web", "authz-testing", "revocation-testing", "session-testing"].map(
    (name): Seed => ({
      category: "node_modules",
      label: "node_modules",
      path: `D:\\Projects\\servixe-wt\\${name}\\node_modules`,
      gib: 1.2,
      apparentGib: 3.4,
      verdict: "NEEDS-DECISION",
      project: "servixe",
      ageDays: 4,
      reason: "owner worktree has ignored files that removal would destroy",
      evidence: [
        ["owner-worktree", "unknown", "2 ignored files present (.env)"],
        ["hardlinks", "pass", "mostly hardlinked into the pnpm store"],
      ],
    }),
  ),
  {
    category: "node_modules", label: "node_modules", gib: 1.24, apparentGib: 3.6,
    verdict: "KEEP-ACTIVE", project: "servixe", ageDays: 0,
    path: "D:\\Projects\\servixe\\node_modules",
    reason: "main worktree, 7 commits neither merged nor pushed",
    evidence: [["owner-worktree", "fail", "main worktree is never a removal candidate"]],
  },
  {
    category: "node_modules", label: "node_modules", gib: 0.94, apparentGib: 2.7,
    verdict: "REMOVE", reclaimableGib: 0.31, project: "portfolio", ageDays: 74,
    path: "D:\\Projects\\zubairsiraj-portfolio\\node_modules",
    reason: "regenerable dependency dir, 74 days old (policy: 30); reclaim is the non-hardlinked part",
    evidence: [
      ["age", "pass", "last used 74 days ago"],
      ["hardlinks", "pass", "0.31 GiB is unique, the rest is store links"],
    ],
  },
  // Build output.
  {
    category: "next_cache", label: ".next", gib: 1.31, verdict: "NEEDS-DECISION",
    path: "D:\\Projects\\zubairsiraj-portfolio\\apps\\web\\.next", project: "portfolio", ageDays: 6,
    reason: "owner project state unknown — needs a decision",
    evidence: [["owner-worktree", "unknown", "not proven merged and pushed"]],
  },
  {
    category: "build_output", label: "build output (dist/build)", gib: 1.12, verdict: "REMOVE",
    reclaimableGib: 1.12, path: "D:\\Projects\\servixe\\.turbo\\cache", project: "servixe", ageDays: 47,
    reason: "turbo build cache, regenerable, 47 days old",
    evidence: [["age", "pass", "last used 47 days ago"]],
  },
  {
    category: "rust_target", label: "rust target", gib: 1.24, verdict: "KEEP-ACTIVE",
    path: "D:\\Projects\\tidyard\\target", project: "tidyard", ageDays: 0,
    reason: "owner worktree is active today",
    evidence: [["owner-worktree", "fail", "uncommitted changes present"]],
  },
  {
    category: "rust_target", label: "rust target", gib: 0.58, verdict: "REMOVE", reclaimableGib: 0.58,
    path: "D:\\Projects\\old-spike\\target", project: "old-spike", ageDays: 118,
    reason: "regenerable build dir, 118 days old (policy: 30)",
    evidence: [["age", "pass", "last used 118 days ago"]],
  },
  // Agent state — never auto-removed in v0.1.
  {
    category: "agent_state", label: "agent state", gib: 2.1, verdict: "NEEDS-DECISION",
    path: "C:\\Users\\dev\\.codex", agent: "codex", ageDays: 0,
    reason: "agent state is never auto-removed in v0.1 — transcripts and sessions live here",
    evidence: [["agent-state", "unknown", "2.1 GiB of session history"]],
  },
  {
    category: "agent_state", label: "agent state", gib: 0.92, verdict: "NEEDS-DECISION",
    path: "C:\\Users\\dev\\.claude", agent: "claude", ageDays: 1,
    reason: "agent state is never auto-removed in v0.1",
    evidence: [["agent-state", "unknown", "session transcripts"]],
  },
  // Local CI.
  {
    category: "act_cache", label: "local CI (act) cache", gib: 0.79, verdict: "NEEDS-DECISION",
    path: "C:\\Users\\dev\\.cache\\act", ageDays: 3,
    reason: "act runner cache used 3 days ago",
    evidence: [["age", "fail", "inside the 30-day policy"]],
  },
  // Worktree containers (excluded from totals to avoid double-counting).
  ...["auth-security-infra", "authz-review", "infra-review", "revocation-review"].map(
    (name): Seed => ({
      category: "worktree",
      label: "worktree",
      path: `D:\\Projects\\servixe-wt\\${name}`,
      gib: 0.008,
      verdict: "REMOVE",
      reclaimableGib: 0.008,
      project: "servixe",
      ageDays: 4,
      reason: "clean, merged into main, fully pushed, no ignored files of value",
      evidence: [
        ["clean", "pass", "no staged, unstaged or untracked files"],
        ["merged", "pass", "HEAD is in main"],
        ["pushed", "pass", "no commits absent from remote-tracking branches"],
      ],
    }),
  ),
];

const items: Item[] = seeds.map(seed);
const counted = items.filter((i) => i.counts_toward_totals);
const allocated = counted.reduce((s, i) => s + i.allocated_bytes, 0);
const apparent = counted.reduce((s, i) => s + i.apparent_bytes, 0);
const reclaimable = counted.reduce((s, i) => s + (i.reclaimable_bytes ?? 0), 0);

const categoryTotals = [...new Set(items.map((i) => i.category))].map((category) => {
  const rows = counted.filter((i) => i.category === category);
  return {
    category,
    label: rows[0]?.category_label ?? category,
    items: rows.length,
    apparent_bytes: rows.reduce((s, i) => s + i.apparent_bytes, 0),
    allocated_bytes: rows.reduce((s, i) => s + i.allocated_bytes, 0),
    reclaimable_bytes: rows.reduce((s, i) => s + (i.reclaimable_bytes ?? 0), 0),
  };
}).sort((a, b) => b.allocated_bytes - a.allocated_bytes);

// Safest-first: caches, build dirs, docker cache, docker objects, worktrees.
const planRank = (i: Item) =>
  i.category === "package_cache" || i.category === "act_cache"
    ? 0
    : ["node_modules", "rust_target", "build_output", "next_cache"].includes(i.category)
      ? 1
      : i.category === "docker_build_cache"
        ? 2
        : i.category === "worktree"
          ? 4
          : 3;

const actions: PlanAction[] = items
  .filter((i) => i.verdict === "REMOVE" && (i.reclaimable_bytes ?? 0) > 0)
  .sort((a, b) => planRank(a) - planRank(b) || (b.reclaimable_bytes ?? 0) - (a.reclaimable_bytes ?? 0))
  .map((i, idx) => ({
    order: idx + 1,
    item_id: i.id,
    category: i.category,
    category_label: i.category_label,
    path_or_ref: i.path_or_ref,
    project: i.project,
    agent: i.agent,
    verdict: i.verdict,
    reasons: i.reasons,
    est_bytes: i.reclaimable_bytes ?? 0,
    est_is_estimate: true,
    action_kind: i.category.startsWith("docker") ? "docker_api" : "quarantine_move",
    command:
      i.category === "docker_build_cache"
        ? "POST /build/prune  (Engine API; unused, unshared cache only; one call covers all cache actions)"
        : i.category === "worktree"
          ? `git worktree remove "${i.path_or_ref}"  (never --force; v0.2)`
          : `tidyard quarantine move "${i.path_or_ref}"  (manifest + restore window; v0.2)`,
  }));

export const demoScan: ScanResponse = {
  discovery: {
    items,
    category_totals: categoryTotals,
    totals: {
      items: counted.length,
      apparent_bytes: apparent,
      allocated_bytes: allocated,
      reclaimable_bytes: reclaimable,
    },
    roots_scanned: ["D:\\Projects"],
    errors: [],
    notes: [
      "WSL2/Docker Desktop store data in a virtual disk (vhdx) that does not shrink when files are deleted inside it — reclaiming there frees space inside the VM, not immediately on the host drive.",
    ],
    elapsed_ms: 41208,
  },
  plan: {
    dry_run: true,
    generated_at_unix: now,
    actions,
    totals: {
      actions: actions.length,
      est_bytes: actions.reduce((s, a) => s + a.est_bytes, 0),
      covered_items: 0,
      covered_est_bytes: 0,
      by_category: [],
      by_verdict: [],
    },
    caveats: [
      "Estimated bytes are estimates: hardlinks, shared Docker layers and VM virtual-disk high-water marks mean actual freed space can differ.",
      "Named Docker volumes, agent state and NEEDS-DECISION items are never planned.",
      "Filesystem actions are quarantine moves with a restore window, never rm -rf.",
    ],
  },
  disk: {
    path: "D:\\",
    total_bytes: 476 * GiB,
    free_bytes: 23.4 * GiB,
    available_bytes: 23.4 * GiB,
  },
  report: {
    db_path: "C:\\Users\\dev\\AppData\\Local\\tidyard\\history.db",
    scan_count: 12,
    group_by: "category",
    latest: {
      id: 12,
      started_at_unix: now - 42,
      finished_at_unix: now,
      host: "devbox",
      roots: ["D:\\Projects"],
      totals: {
        items: counted.length,
        apparent_bytes: apparent,
        allocated_bytes: allocated,
        reclaimable_bytes: reclaimable,
      },
    },
    previous: null,
    groups: [],
    diff: {
      prev_scan_id: 11,
      scan_id: 12,
      delta_items: 3,
      delta_apparent_bytes: Math.round(2.4 * GiB),
      delta_allocated_bytes: Math.round(1.86 * GiB),
      delta_reclaimable_bytes: Math.round(0.72 * GiB),
      by_category: [],
      new_items: [],
      new_count: 3,
      new_bytes: Math.round(1.1 * GiB),
      gone_items: [],
      gone_count: 1,
      gone_bytes: Math.round(0.24 * GiB),
      top_movers: [
        {
          item_id: "docker_build_cache:docker:build-cache:poipalz6…",
          category_label: "docker build cache",
          path_or_ref: "docker:build-cache:poipalz6…",
          project: null,
          agent: null,
          prev_allocated_bytes: 0,
          allocated_bytes: Math.round(1.12 * GiB),
          delta_allocated_bytes: Math.round(1.12 * GiB),
        },
        {
          item_id: "agent_state:C:\\Users\\dev\\.codex",
          category_label: "agent state",
          path_or_ref: "C:\\Users\\dev\\.codex",
          project: null,
          agent: "codex",
          prev_allocated_bytes: Math.round(1.62 * GiB),
          allocated_bytes: Math.round(2.1 * GiB),
          delta_allocated_bytes: Math.round(0.48 * GiB),
        },
        {
          item_id: "build_output:D:\\Projects\\servixe\\.turbo\\cache",
          category_label: "build output (dist/build)",
          path_or_ref: "D:\\Projects\\servixe\\.turbo\\cache",
          project: "servixe",
          agent: null,
          prev_allocated_bytes: Math.round(0.86 * GiB),
          allocated_bytes: Math.round(1.12 * GiB),
          delta_allocated_bytes: Math.round(0.26 * GiB),
        },
      ],
    },
    budget_bytes: null,
    over_budget: false,
    message: null,
  },
  history_warning: null,
  budget_bytes: null,
  over_budget: false,
};

export const demoConfig: ConfigResponse = {
  path: "C:\\Users\\dev\\AppData\\Roaming\\tidyard\\config.toml",
  exists: true,
  config: {
    schema_version: 1,
    roots: ["D:\\Projects"],
    min_age_days: 30,
    stay_on_device: false,
    categories: { projects: true, agent_state: true, package_caches: true, local_ci: true, docker: true },
    history_enabled: true,
    reclaimable_budget_bytes: null,
    history_retention: 100,
  },
};

export const demoDoctor: DoctorReport = {
  healthy: true,
  checks: [
    { name: "git", status: "ok", detail: "git version 2.56.0.windows.4" },
    { name: "home", status: "ok", detail: "C:\\Users\\dev" },
    { name: "config", status: "ok", detail: "C:\\Users\\dev\\AppData\\Roaming\\tidyard\\config.toml" },
    { name: "roots", status: "ok", detail: "D:\\Projects exists" },
    { name: "history data dir", status: "ok", detail: "C:\\Users\\dev\\AppData\\Local\\tidyard (writable)" },
    { name: "docker", status: "ok", detail: "npipe:////./pipe/dockerDesktopLinuxEngine daemon 29.10.2 (API 1.57)" },
  ],
};

// Referenced so tree-shaking keeps the unit helper honest in dev builds.
export const demoItemCount = items.length;
void MiB;
