// Demo data for running the frontend outside Tauri (`npm run dev` in a
// browser). Clearly labelled in the UI; never mixed with live data.
// Inside Tauri every number comes from tidyard-core via IPC.

import type { ConfigResponse, DoctorReport, Item, ScanResponse, Verdict } from "./types";

const GiB = 1024 ** 3;
const now = Math.floor(Date.now() / 1000);
const daysAgo = (d: number) => now - d * 86400;

function item(
  partial: Partial<Item> & Pick<Item, "id" | "category" | "category_label" | "path_or_ref">,
): Item {
  return {
    project: null,
    agent: null,
    apparent_bytes: 0,
    allocated_bytes: 0,
    reclaimable_bytes: null,
    reclaimable_is_estimate: true,
    verdict: "NEEDS-DECISION" as Verdict,
    reasons: [],
    evidence: [],
    last_used_at_unix: null,
    counts_toward_totals: true,
    ...partial,
  };
}

const items: Item[] = [
  item({
    id: "fs:/home/dev/projects/alpha/node_modules",
    category: "node_modules",
    category_label: "node_modules",
    path_or_ref: "/home/dev/projects/alpha/node_modules",
    project: "alpha",
    apparent_bytes: 1.8 * GiB,
    allocated_bytes: 1.9 * GiB,
    reclaimable_bytes: 1.9 * GiB,
    verdict: "REMOVE",
    reasons: ["regenerable dependency dir, 74 days old (policy: 30)"],
    evidence: [
      { name: "age", status: "pass", detail: "last used 74 days ago" },
      { name: "process", status: "pass", detail: "no process working inside" },
    ],
    last_used_at_unix: daysAgo(74),
  }),
  item({
    id: "fs:/home/dev/projects/beta/target",
    category: "rust_target",
    category_label: "rust target",
    path_or_ref: "/home/dev/projects/beta/target",
    project: "beta",
    apparent_bytes: 6.4 * GiB,
    allocated_bytes: 6.5 * GiB,
    verdict: "KEEP-ACTIVE",
    reasons: ["owner worktree is active (dirty)"],
    evidence: [{ name: "owner-worktree", status: "fail", detail: "beta has uncommitted changes" }],
    last_used_at_unix: daysAgo(0),
  }),
  item({
    id: "docker:volume:pgdata",
    category: "docker_volume",
    category_label: "docker volume",
    path_or_ref: "docker:volume:pgdata",
    apparent_bytes: 4.2 * GiB,
    allocated_bytes: 4.2 * GiB,
    verdict: "NEEDS-DECISION",
    reasons: ["named volume — never auto-removed"],
    evidence: [{ name: "named-volume", status: "unknown", detail: "may hold a database" }],
  }),
  item({
    id: "fs:/home/dev/.claude",
    category: "agent_state",
    category_label: "agent state",
    path_or_ref: "/home/dev/.claude",
    agent: "claude",
    apparent_bytes: 0.9 * GiB,
    allocated_bytes: 0.9 * GiB,
    verdict: "NEEDS-DECISION",
    reasons: ["agent state is never auto-removed in v0.1"],
    last_used_at_unix: daysAgo(1),
  }),
  item({
    id: "docker:buildcache",
    category: "docker_build_cache",
    category_label: "docker build cache",
    path_or_ref: "docker:build-cache",
    apparent_bytes: 11.8 * GiB,
    allocated_bytes: 11.8 * GiB,
    reclaimable_bytes: 9.6 * GiB,
    verdict: "REMOVE",
    reasons: ["unused build cache (Docker estimate)"],
    evidence: [{ name: "in-use", status: "pass", detail: "not in use" }],
  }),
];

const allocated = items.reduce((s, i) => s + i.allocated_bytes, 0);
const apparent = items.reduce((s, i) => s + i.apparent_bytes, 0);
const reclaimable = items.reduce((s, i) => s + (i.reclaimable_bytes ?? 0), 0);

export const demoScan: ScanResponse = {
  discovery: {
    items,
    category_totals: [
      { category: "docker_build_cache", label: "docker build cache", items: 1, apparent_bytes: 11.8 * GiB, allocated_bytes: 11.8 * GiB, reclaimable_bytes: 9.6 * GiB },
      { category: "rust_target", label: "rust target", items: 1, apparent_bytes: 6.4 * GiB, allocated_bytes: 6.5 * GiB, reclaimable_bytes: 0 },
      { category: "docker_volume", label: "docker volume", items: 1, apparent_bytes: 4.2 * GiB, allocated_bytes: 4.2 * GiB, reclaimable_bytes: 0 },
      { category: "node_modules", label: "node_modules", items: 1, apparent_bytes: 1.8 * GiB, allocated_bytes: 1.9 * GiB, reclaimable_bytes: 1.9 * GiB },
      { category: "agent_state", label: "agent state", items: 1, apparent_bytes: 0.9 * GiB, allocated_bytes: 0.9 * GiB, reclaimable_bytes: 0 },
    ],
    totals: { items: items.length, apparent_bytes: apparent, allocated_bytes: allocated, reclaimable_bytes: reclaimable },
    roots_scanned: ["/home/dev/projects"],
    errors: [],
    notes: ["demo data"],
    elapsed_ms: 812,
  },
  plan: {
    dry_run: true,
    generated_at_unix: now,
    actions: [
      {
        order: 1,
        item_id: "docker:buildcache",
        category: "docker_build_cache",
        category_label: "docker build cache",
        path_or_ref: "docker:build-cache",
        project: null,
        agent: null,
        verdict: "REMOVE",
        reasons: ["unused build cache (Docker estimate)"],
        est_bytes: 9.6 * GiB,
        est_is_estimate: true,
        action_kind: "docker_api",
        command: "POST /build/prune  (Engine API; unused build cache only)",
      },
      {
        order: 2,
        item_id: "fs:/home/dev/projects/alpha/node_modules",
        category: "node_modules",
        category_label: "node_modules",
        path_or_ref: "/home/dev/projects/alpha/node_modules",
        project: "alpha",
        agent: null,
        verdict: "REMOVE",
        reasons: ["regenerable dependency dir, 74 days old (policy: 30)"],
        est_bytes: 1.9 * GiB,
        est_is_estimate: true,
        action_kind: "quarantine_move",
        command: 'tidyard quarantine move "/home/dev/projects/alpha/node_modules"  (v0.2)',
      },
    ],
    totals: {
      actions: 2,
      est_bytes: reclaimable,
      covered_items: 0,
      covered_est_bytes: 0,
      by_category: [],
      by_verdict: [],
    },
    caveats: ["Reclaimable figures are estimates (shared Docker layers, hardlinks)."],
  },
  disk: { path: "/home/dev/projects", total_bytes: 512 * GiB, free_bytes: 61 * GiB, available_bytes: 58 * GiB },
  report: {
    db_path: "/home/dev/.local/share/tidyard/history.db",
    scan_count: 7,
    group_by: "category",
    latest: {
      id: 7,
      started_at_unix: now - 60,
      finished_at_unix: now,
      host: "devbox",
      roots: ["/home/dev/projects"],
      totals: { items: items.length, apparent_bytes: apparent, allocated_bytes: allocated, reclaimable_bytes: reclaimable },
    },
    previous: null,
    groups: [],
    diff: {
      prev_scan_id: 6,
      scan_id: 7,
      delta_items: 1,
      delta_apparent_bytes: 2.1 * GiB,
      delta_allocated_bytes: 2.2 * GiB,
      delta_reclaimable_bytes: 0.4 * GiB,
      by_category: [],
      new_items: [],
      new_count: 1,
      new_bytes: 0.9 * GiB,
      gone_items: [],
      gone_count: 0,
      gone_bytes: 0,
      top_movers: [
        {
          item_id: "fs:/home/dev/projects/beta/target",
          category_label: "rust target",
          path_or_ref: "/home/dev/projects/beta/target",
          project: "beta",
          agent: null,
          prev_allocated_bytes: 5.2 * GiB,
          allocated_bytes: 6.5 * GiB,
          delta_allocated_bytes: 1.3 * GiB,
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
  path: "/home/dev/.config/tidyard/config.toml",
  exists: true,
  config: {
    schema_version: 1,
    roots: ["/home/dev/projects"],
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
    { name: "git", status: "ok", detail: "git version 2.47.0" },
    { name: "docker", status: "ok", detail: "daemon reachable" },
    { name: "config", status: "ok", detail: "/home/dev/.config/tidyard/config.toml" },
  ],
};
