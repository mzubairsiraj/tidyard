// Demo data for running the frontend outside Tauri (`npm run dev` in a
// browser). Clearly labelled in the UI; never mixed with live data.
// Inside Tauri every number comes from tidyard-core via IPC.
//
// Demo divergences are fixed or labelled (Phase 5 review): the
// simulation mirrors the real consent gates (Docker / extra-copy
// / delete-now confirms, D5 off, kill switch), category keys are
// the real core keys, worktree containers do not count toward
// totals, a rescan after a simulated clean no longer offers the
// cleaned things, Docker "measured" bytes are build-cache only,
// and keep-both uses the real `.tidyard-restored-<uid>` naming.
// What stays fake is labelled "demo" in the UI copy itself.
//
// Shape modelled on a real agentic-coding machine: Docker build cache
// records, act runner image, pnpm store, agent worktrees full of
// node_modules, .next/turbo caches, agent state. Totals, category
// totals and the plan are computed from the items so the demo never
// contradicts itself.

import type {
  AuditHistoryEntry,
  AutostartInfo,
  AuditHistoryResponse,
  CleanedItemsResponse,
  CleanupRequest,
  CleanupResponse,
  ConfigResponse,
  DeleteNowResponse,
  DoctorReport,
  Item,
  PlanAction,
  QuarantinedItem,
  PreparedVhdxScript,
  RestoreResponse,
  ScanResponse,
  UpdateCheck,
  VhdxReport,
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
    newest_file_mtime_unix: s.ageDays == null ? null : daysAgo(s.ageDays),
    owner_newest_file_mtime_unix: null,
    agent_session_agent: null,
    agent_session_mtime_unix: null,
    // Worktree items are containers in core: excluded from totals
    // so their contents are not double-counted.
    counts_toward_totals: s.category !== "worktree",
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
    category: "next_build", label: ".next", gib: 1.31, verdict: "NEEDS-DECISION",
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
    category: "local_ci_cache", label: "local CI (act) cache", gib: 0.79, verdict: "NEEDS-DECISION",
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

/* Mutable demo state: config edits, simulated cleans and
 * put-backs persist for the page session (reload resets), so a
 * rescan after cleaning does not offer the same things again —
 * matching the real app's invalidate-and-rescan. */
let demoConfigState: ConfigResponse["config"] = {
  schema_version: 1,
  roots: ["D:\\Projects"],
  min_age_days: 30,
  stay_on_device: false,
  categories: { projects: true, agent_state: true, package_caches: true, local_ci: true, docker: true },
  history_enabled: true,
  reclaimable_budget_bytes: null,
  history_retention: 100,
  reclaim_enabled: true,
  quarantine_retention_days: 14,
  quarantine_dir: null,
  allow_check_first_quarantine: false,
  free_space_floor_bytes: 20_000_000_000,
  free_space_floor_percent: 10,
  notifications_enabled: true,
  auto_clean_enabled: false,
  scheduled_check_cadence: "weekly",
  scheduled_check_weekday: "monday",
  scheduled_check_time: "09:00",
  recent_activity_blocks_remove: false,
  show_tray_icon: true,
  close_to_tray: false,
  start_at_login: false,
};
const demoRemovedIds = new Set<string>();

export function demoGetConfig(): ConfigResponse {
  return {
    path: "C:\\Users\\dev\\AppData\\Roaming\\tidyard\\config.toml (demo)",
    exists: true,
    config: structuredClone(demoConfigState),
    warning: null,
  };
}

export function demoSaveConfig(config: ConfigResponse["config"]): ConfigResponse {
  // Mirror core validation so demo Settings cannot accept values
  // the real app would reject.
  if (
    !Number.isInteger(config.quarantine_retention_days) ||
    config.quarantine_retention_days < 1 ||
    config.quarantine_retention_days > 90
  ) {
    throw new Error("Keep cleaned items for 1–90 days (demo validation, same as the real app).");
  }
  if (config.min_age_days < 0 || config.history_retention < 1) {
    throw new Error("Those numbers need to be positive (demo validation, same as the real app).");
  }
  if (
    !Number.isInteger(config.free_space_floor_percent) ||
    config.free_space_floor_percent < 0 ||
    config.free_space_floor_percent > 100 ||
    config.free_space_floor_bytes < 0
  ) {
    throw new Error("The free-space floor needs to be 0–100% and a positive GB amount (demo validation, same as the real app).");
  }
  if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(config.scheduled_check_time)) {
    throw new Error("The scheduled check time needs to be HH:MM, 24-hour (demo validation, same as the real app).");
  }
  demoConfigState = structuredClone(config);
  return demoGetConfig();
}

/** Mirror of core `check_first_offered` for the simulation only:
 * D5 on + Check-first + eligible filesystem category + not
 * agent history / shared pnpm store. The real decision is core's. */
function demoOfferedIds(list: Item[]): string[] {
  if (!demoConfigState.allow_check_first_quarantine) return [];
  const eligible = new Set([
    "node_modules", "rust_target", "python_venv", "python_cache",
    "next_build", "build_output", "package_cache", "local_ci_cache",
  ]);
  const now = Date.now() / 1000;
  const recent = (t: number | null) => t != null && now - t < 3600;
  return list
    .filter(
      (i) =>
        i.verdict === "NEEDS-DECISION" &&
        i.counts_toward_totals &&
        eligible.has(i.category) &&
        !i.path_or_ref.toLowerCase().includes("pnpm\\store") &&
        // D7 mirror (incl. owner activity, H1): recent items
        // are not offered while the flag is on.
        !(
          demoConfigState.recent_activity_blocks_remove &&
          (recent(i.newest_file_mtime_unix) ||
            recent(i.owner_newest_file_mtime_unix) ||
            recent(i.agent_session_mtime_unix))
        ),
    )
    .map((i) => i.id);
}

// Safest-first: caches, build dirs, docker cache, docker objects, worktrees.
const planRank = (i: Item) =>
  i.category === "package_cache" || i.category === "local_ci_cache"
    ? 0
    : ["node_modules", "rust_target", "build_output", "next_build"].includes(i.category)
      ? 1
      : i.category === "docker_build_cache"
        ? 2
        : i.category === "worktree"
          ? 4
          : 3;

function buildActions(list: Item[]): PlanAction[] {
  return list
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
      action_kind: i.category.startsWith("docker")
        ? "docker_api"
        : i.category === "worktree"
          ? "git_worktree_remove"
          : "quarantine_move",
      command:
        i.category === "docker_build_cache"
          ? "POST /build/prune?filters={\"id\":[\"<one record>\"]}  (Engine API; this one unused, unshared record only)"
          : i.category === "worktree"
            ? `git worktree remove "${i.path_or_ref}"  (never --force; v0.2)`
            : `tidyard quarantine move "${i.path_or_ref}"  (manifest + restore window; v0.2)`,
    }));
}

export function demoScanSnapshot(): ScanResponse {
  const list = items.filter((i) => !demoRemovedIds.has(i.id));
  const counted = list.filter((i) => i.counts_toward_totals);
  const allocated = counted.reduce((sum, i) => sum + i.allocated_bytes, 0);
  const apparent = counted.reduce((sum, i) => sum + i.apparent_bytes, 0);
  const reclaimable = counted.reduce((sum, i) => sum + (i.reclaimable_bytes ?? 0), 0);
  const categoryTotals = [...new Set(list.map((i) => i.category))]
    .map((category) => {
      const rows = counted.filter((i) => i.category === category);
      return {
        category,
        label: rows[0]?.category_label ?? category,
        items: rows.length,
        apparent_bytes: rows.reduce((sum, i) => sum + i.apparent_bytes, 0),
        allocated_bytes: rows.reduce((sum, i) => sum + i.allocated_bytes, 0),
        reclaimable_bytes: rows.reduce((sum, i) => sum + (i.reclaimable_bytes ?? 0), 0),
      };
    })
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes);
  const actions = buildActions(list);
  return {
    discovery: {
      items: list,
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
      generated_at_unix: Math.floor(Date.now() / 1000),
      actions,
      totals: {
        actions: actions.length,
        est_bytes: actions.reduce((sum, a) => sum + a.est_bytes, 0),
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
      db_path: "C:\\Users\\dev\\AppData\\Local\\tidyard\\history.db (demo)",
      scan_count: 12,
      group_by: "category",
      latest: {
        id: 12,
        started_at_unix: now - 42,
        finished_at_unix: now,
        host: "devbox (demo)",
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
        top_movers: [],
      },
      budget_bytes: demoConfigState.reclaimable_budget_bytes,
      over_budget: false,
      message: null,
    },
    history_warning: null,
    budget_bytes: demoConfigState.reclaimable_budget_bytes,
    over_budget: false,
    budget: {
      // Demo disk is under the 10% floor, so the low-disk banner shows.
      reclaimable_bytes: reclaimable,
      reclaimable_threshold_bytes: demoConfigState.reclaimable_budget_bytes,
      over_reclaimable_threshold: false,
      disk: {
        path: "D:\\",
        total_bytes: 476 * GiB,
        free_bytes: 23.4 * GiB,
        available_bytes: 23.4 * GiB,
      },
      disk_unknown: false,
      free_space_floor_bytes: demoConfigState.free_space_floor_bytes,
      free_space_floor_percent: demoConfigState.free_space_floor_percent,
      below_free_space_floor_bytes: false,
      below_free_space_floor_percent: true,
      low_disk: true,
      alert: true,
      reasons: ["Only 23.4 GiB (4%) is free on D:\\, below your 10% free-space floor. (demo)"],
    },
    cleanup: {
      retention_days: demoConfigState.quarantine_retention_days,
      reclaim_enabled: demoConfigState.reclaim_enabled,
      allow_check_first_quarantine: demoConfigState.allow_check_first_quarantine,
      check_first_offered_ids: demoOfferedIds(list),
    },
  };
}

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

/* ---------- Phase 5 demo simulation ----------
   Simulated clean / put-back / delete-now / history against
   in-memory demo state only. Clearly labelled in the UI; nothing
   on this computer is touched and a page reload resets it. */

let demoUidCounter = 100;
let demoAuditCounter = 1000;
const demoNow = () => Math.floor(Date.now() / 1000);

function demoCleanedItem(
  uid: string,
  batch: string,
  category: string,
  original: string,
  gib: number,
  movedDaysAgo: number,
  expiresInDays: number,
): QuarantinedItem {
  const bytes = Math.round(gib * GiB);
  return {
    uid,
    batch_id: batch,
    item_id: `fs:${original}`,
    category,
    verdict: "REMOVE",
    original_path: original,
    payload_path: `C:\\Users\\dev\\AppData\\Local\\tidyard\\quarantine\\${batch}\\${uid}\\payload`,
    moved_at_unix: demoNow() - movedDaysAgo * 86400,
    expires_at_unix: demoNow() + Math.round(expiresInDays * 86400),
    apparent_bytes: bytes,
    allocated_bytes: bytes,
    file_count: 1200,
    dir_count: 180,
    symlink_count: 0,
    hardlink_files: 0,
    hardlinks_broken: false,
    cross_volume: false,
    status: "active",
    payload_status: "verified",
    warnings: [],
  };
}

let demoCleaned: QuarantinedItem[] = [
  {
    ...demoCleanedItem(
      "demo-uid-damaged",
      "demo-batch-earlier",
      "build_output",
      "D:\\Projects\\old-spike\\dist",
      0.34,
      3,
      11,
    ),
    payload_status: "damaged",
    warnings: ["Demo data: damaged payload example — put back is refused, delete now still works."],
  },
  {
    ...demoCleanedItem(
      "demo-uid-hardlinked",
      "demo-batch-earlier",
      "node_modules",
      "D:\\Projects\\portfolio\\node_modules",
      0.02,
      2,
      12,
    ),
    apparent_bytes: Math.round(1.2 * GiB),
    hardlink_files: 900,
    warnings: ["Demo data: mostly hardlinked into the shared store, so deleting may free almost nothing."],
  },
  demoCleanedItem(
    "demo-uid-turbo",
    "demo-batch-earlier",
    "build_output",
    "D:\\Projects\\servixe\\.turbo\\cache",
    1.12,
    1,
    13,
  ),
  demoCleanedItem(
    "demo-uid-playwright",
    "demo-batch-earlier",
    "package_cache",
    "C:\\Users\\dev\\AppData\\Local\\ms-playwright",
    1.7,
    13.8,
    0.2,
  ),
];

function demoAudit(
  title: string,
  reason: string,
  target: string,
  action: string,
  result: string,
  atUnix: number,
): AuditHistoryEntry {
  demoAuditCounter += 1;
  return {
    row: {
      id: demoAuditCounter,
      at_unix: atUnix,
      action,
      target,
      verdict_at_action: "REMOVE",
      bytes_freed: null,
      result,
      detail_json: JSON.stringify({ demo: true, plain_reason: reason }),
    },
    plain_title: title,
    plain_reason: reason,
    plain_target: target,
    technical_only: false,
  };
}

let demoHistory: AuditHistoryEntry[] = [
  demoAudit(
    "Cleaned — moved to Cleaned items, can be put back",
    "Demo data: cleaned in an earlier simulated clean",
    "D:\\Projects\\servixe\\.turbo\\cache",
    "quarantine",
    "ok",
    demoNow() - 86400,
  ),
  demoAudit(
    "Skipped — left alone",
    "An app was using this, so it was skipped (demo data)",
    "D:\\Projects\\tidyard\\target",
    "clean",
    "skipped",
    demoNow() - 90000,
  ),
];

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

let demoCancelRequested = false;
export function demoCancelCleanup(): void {
  demoCancelRequested = true;
}

export async function demoExecuteCleanup(
  request: CleanupRequest,
  onStage: (stage: string) => void,
): Promise<CleanupResponse> {
  // Mirror the real backend consent gates, refused before any
  // simulated mutation.
  const totalTicked =
    request.filesystem_ids.length +
    request.check_first_ids.length +
    request.docker_ids.length +
    request.worktree_ids.length;
  if (totalTicked === 0) throw new Error("Nothing is ticked, so nothing was cleaned.");
  if (request.docker_ids.length > 0 && !request.docker_irreversible_confirmed) {
    throw new Error(
      "Docker cleaning cannot be put back, so it needs its own separate confirm. Nothing was cleaned.",
    );
  }
  if (request.worktree_ids.length > 0 && !request.worktree_irreversible_confirmed) {
    throw new Error(
      "Removing extra project copies deletes each copy for good (the branch stays, but there is no undo for the copy), so it needs its own separate confirm. Nothing was cleaned.",
    );
  }
  if (request.check_first_ids.length > 0 && !demoConfigState.allow_check_first_quarantine) {
    throw new Error(
      "Check-first cleaning is turned off in Settings, so nothing was cleaned. Safe items can still be cleaned on their own.",
    );
  }
  demoCancelRequested = false;
  const snapshot = demoScanSnapshot();
  const itemById = new Map(snapshot.discovery.items.map((i) => [i.id, i]));
  const actionById = new Map(snapshot.plan.actions.map((a) => [a.item_id, a]));
  const batchId = `demo-batch-${demoUidCounter}`;
  const notCleaned: CleanupResponse["not_cleaned"] = [];
  let cleaned = 0;
  let skipped = 0;
  let reversible = 0;
  let irreversible = 0;
  let cancelled = false;
  const retention = demoConfigState.quarantine_retention_days;
  const stopped = (group: string, ids: string[]) => {
    cancelled = true;
    for (const id of ids) {
      skipped += 1;
      notCleaned.push({
        group,
        item_id: id,
        status: "stopped",
        plain_reason: "Stopped before this part started, so it was left alone (demo simulation)",
      });
    }
  };

  onStage("checking-again");
  await sleep(650);

  // Filesystem (reversible). One simulated skip so the results
  // screen shows plain skip reasons in the demo tour.
  const fsOutcomes: NonNullable<CleanupResponse["filesystem"]>["outcomes"] = [];
  const fsIds = [...request.filesystem_ids, ...request.check_first_ids];
  if (fsIds.length > 0 && demoCancelRequested) {
    stopped("filesystem", fsIds);
  } else if (fsIds.length > 0) {
    onStage("cleaning-files");
    await sleep(900);
    let simulatedSkipUsed = false;
    for (const id of fsIds) {
      const item = itemById.get(id);
      const action = actionById.get(id);
      // Check-first ticked items have no plan action (core
      // constructs one at execute time); their estimate is the
      // item's reclaimable/allocated bytes.
      const estBytes = action?.est_bytes ?? item?.reclaimable_bytes ?? item?.allocated_bytes ?? 0;
      if (!item || (!action && !request.check_first_ids.includes(id))) {
        skipped += 1;
        notCleaned.push({
          group: request.check_first_ids.includes(id) ? "check-first" : "filesystem",
          item_id: id,
          status: "missing",
          plain_reason: "This is no longer in the Safe to clean list, so it was left alone",
        });
        continue;
      }
      if (!simulatedSkipUsed && item.category === "build_output" && request.filesystem_ids.includes(id)) {
        simulatedSkipUsed = true;
        skipped += 1;
        fsOutcomes.push({
          item_id: id,
          category: item.category,
          category_label: item.category_label,
          path: item.path_or_ref,
          status: "skipped",
          plain_reason: "An app started using this, so it was skipped (demo simulation)",
          reasons: ["demo simulation: process appeared between review and clean"],
          evidence: item.evidence,
          plan_verdict: item.verdict,
          fresh_verdict: "KEEP-ACTIVE",
          apparent_bytes: item.apparent_bytes,
          allocated_bytes: item.allocated_bytes,
          reclaimable_est_bytes: 0,
          uid: null,
          expires_at_unix: null,
          cross_volume: false,
          warnings: [],
        });
        demoHistory.unshift(
          demoAudit(
            "Skipped — left alone",
            "An app started using this, so it was skipped (demo simulation)",
            item.path_or_ref,
            "clean",
            "skipped",
            demoNow(),
          ),
        );
        continue;
      }
      demoUidCounter += 1;
      const uid = `demo-uid-${demoUidCounter}`;
      const expires = demoNow() + retention * 86400;
      demoCleaned.unshift({
        ...demoCleanedItem(uid, batchId, item.category, item.path_or_ref, 0, 0, retention),
        item_id: id,
        apparent_bytes: item.apparent_bytes,
        // Payload allocated bytes, not the reclaimable estimate:
        // hardlinked parts still occupy the quarantine payload.
        allocated_bytes: item.allocated_bytes,
        expires_at_unix: expires,
      });
      demoRemovedIds.add(id);
      cleaned += 1;
      reversible += item.allocated_bytes;
      fsOutcomes.push({
        item_id: id,
        category: item.category,
        category_label: item.category_label,
        path: item.path_or_ref,
        status: "quarantined",
        plain_reason: "Cleaned — moved to Cleaned items, where it can be put back (demo simulation)",
        reasons: item.reasons,
        evidence: item.evidence,
        plan_verdict: item.verdict,
        fresh_verdict: item.verdict,
        apparent_bytes: item.apparent_bytes,
        allocated_bytes: item.allocated_bytes,
        reclaimable_est_bytes: estBytes,
        uid,
        expires_at_unix: expires,
        cross_volume: false,
        warnings: [],
      });
      demoHistory.unshift(
        demoAudit(
          "Cleaned — moved to Cleaned items, can be put back",
          "Demo simulation",
          item.path_or_ref,
          "quarantine",
          "ok",
          demoNow(),
        ),
      );
    }
  }

  // Worktrees (no undo for the copy, branch stays).
  const wtOutcomes: NonNullable<CleanupResponse["worktrees"]>["outcomes"] = [];
  if (request.worktree_ids.length > 0 && demoCancelRequested) {
    stopped("worktree", request.worktree_ids);
  } else if (request.worktree_ids.length > 0) {
    onStage("removing-copies");
    await sleep(750);
    for (const id of request.worktree_ids) {
      const item = itemById.get(id);
      const action = actionById.get(id);
      if (!item || !action) continue;
      demoRemovedIds.add(id);
      cleaned += 1;
      irreversible += action.est_bytes;
      wtOutcomes.push({
        item_id: id,
        category: item.category,
        category_label: item.category_label,
        path: item.path_or_ref,
        registered_path: item.path_or_ref,
        main_path: "D:\\Projects\\servixe",
        branch: item.path_or_ref.split("\\").pop() ?? null,
        head_sha: "demo0000000000000000000000000000000000",
        branch_kept: true,
        status: "removed",
        plain_reason:
          "Extra copy removed. The work is saved online and the branch stays (demo simulation)",
        reasons: item.reasons,
        evidence: item.evidence,
        plan_verdict: item.verdict,
        fresh_verdict: item.verdict,
        est_bytes: action.est_bytes,
        est_is_estimate: true,
        regenerable_ignored_dirs: ["node_modules"],
        newest_file_mtime_unix: item.last_used_at_unix,
        command: action.command,
        warnings: [],
      });
      demoHistory.unshift(
        demoAudit(
          "Extra project copy removed — the branch stays",
          "Demo simulation",
          item.path_or_ref,
          "worktree-clean",
          "ok",
          demoNow(),
        ),
      );
    }
  }

  // Docker (irreversible).
  const dockerOutcomes: NonNullable<CleanupResponse["docker"]>["outcomes"] = [];
  let dockerMeasured: number | null = null;
  if (request.docker_ids.length > 0 && demoCancelRequested) {
    stopped("docker", request.docker_ids);
  } else if (request.docker_ids.length > 0) {
    onStage("deleting-docker");
    await sleep(850);
    for (const id of request.docker_ids) {
      const item = itemById.get(id);
      const action = actionById.get(id);
      if (!item || !action) continue;
      demoRemovedIds.add(id);
      cleaned += 1;
      irreversible += action.est_bytes;
      // Daemon-measured reclaim exists only for build-cache
      // prune in the real app; images/containers are estimates.
      if (item.category === "docker_build_cache") {
        dockerMeasured = (dockerMeasured ?? 0) + action.est_bytes;
      }
      dockerOutcomes.push({
        item_id: id,
        category: item.category,
        category_label: item.category_label,
        reference: item.path_or_ref.replace(/^docker:[^:]+:/, ""),
        display_label: item.path_or_ref,
        status: "deleted",
        plain_reason: "Deleted for good — this cannot be put back (demo simulation)",
        reasons: item.reasons,
        evidence: item.evidence,
        plan_verdict: item.verdict,
        fresh_verdict: item.verdict,
        est_bytes: action.est_bytes,
        est_is_estimate: true,
        request: action.command,
        warnings: [],
      });
      demoHistory.unshift(
        demoAudit(
          "Docker deleted for good — cannot be put back",
          "Demo simulation",
          item.path_or_ref,
          "docker-clean",
          "ok",
          demoNow(),
        ),
      );
    }
  }

  onStage("done");
  return {
    filesystem:
      fsIds.length > 0
        ? {
            dry_run: false,
            batch_id: batchId,
            outcomes: fsOutcomes,
            totals: {
              actions: fsOutcomes.length,
              quarantined: fsOutcomes.filter((o) => o.status === "quarantined").length,
              would_quarantine: 0,
              skipped: fsOutcomes.filter((o) => o.status === "skipped").length,
              excluded: 0,
              failed: 0,
              apparent_bytes: fsOutcomes
                .filter((o) => o.status === "quarantined")
                .reduce((s, o) => s + o.apparent_bytes, 0),
              allocated_bytes: reversible,
              reclaimable_est_bytes: fsOutcomes
                .filter((o) => o.status === "quarantined")
                .reduce((sum, o) => sum + o.reclaimable_est_bytes, 0),
              freed_now_bytes: 0,
            },
            notes: ["Demo simulation — nothing on this computer was touched."],
          }
        : null,
    worktrees:
      request.worktree_ids.length > 0
        ? {
            dry_run: false,
            batch_id: batchId,
            outcomes: wtOutcomes,
            totals: {
              actions: wtOutcomes.length,
              removed: wtOutcomes.length,
              would_remove: 0,
              skipped: 0,
              excluded: 0,
              not_approved: 0,
              failed: 0,
              est_bytes: wtOutcomes.reduce((s, o) => s + o.est_bytes, 0),
            },
            notes: ["Demo simulation — nothing on this computer was touched."],
          }
        : null,
    docker:
      request.docker_ids.length > 0
        ? {
            dry_run: false,
            irreversible: true,
            batch_id: batchId,
            endpoint: "demo (no Docker daemon)",
            outcomes: dockerOutcomes,
            totals: {
              actions: dockerOutcomes.length,
              deleted: dockerOutcomes.length,
              would_delete: 0,
              skipped: 0,
              excluded: 0,
              not_approved: 0,
              already_gone: 0,
              failed: 0,
              est_bytes: dockerOutcomes.reduce((s, o) => s + o.est_bytes, 0),
              measured_space_reclaimed_bytes: dockerMeasured,
            },
            notes: [
              "Demo simulation — nothing on this computer was touched.",
              "Docker keeps its own disk file. Cleaning inside Docker frees space in there, but your Windows disk may not get the space back until that file is compacted (a separate step Tidyard does not do for you yet).",
            ],
          }
        : null,
    not_cleaned: notCleaned,
    notes: ["Demo simulation — nothing on this computer was touched."],
    cancelled,
    summary: {
      cleaned_count: cleaned,
      skipped_count: skipped,
      failed_count: 0,
      covered_count: 0,
      reversible_bytes: reversible,
      irreversible_est_bytes: irreversible,
      docker_measured_bytes: dockerMeasured,
      retention_days: retention,
    },
  };
}

export function demoListCleaned(): CleanedItemsResponse {
  return {
    items: [...demoCleaned],
    problems: [],
    quarantine_root: "C:\\Users\\dev\\AppData\\Local\\tidyard\\quarantine (demo)",
    retention_days: demoConfigState.quarantine_retention_days,
    now_unix: demoNow(),
    startup_cleanup: {
      cleaned: [],
      recovered: [],
      finalized: [],
      recovery_aside_paths: [],
      problems: [],
      skipped_reason: null,
    },
    notes: ["Demo data — simulated cleaned items."],
  };
}

export function demoRestore(uid: string, keepBoth: boolean): RestoreResponse {
  const item = demoCleaned.find((i) => i.uid === uid);
  if (!item) {
    return {
      status: "failed",
      plain_message: "This cleaned item is no longer there (demo data).",
      uid,
      restored_to: null,
      original_path: null,
      kept_both: false,
      apparent_bytes: 0,
      warnings: [],
      technical_message: "demo: unknown uid",
    };
  }
  if (!demoConfigState.reclaim_enabled) {
    return {
      status: "failed",
      plain_message:
        "Cleaning and putting back are turned off in Settings, so nothing was moved. (demo simulation)",
      uid,
      restored_to: null,
      original_path: item.original_path,
      kept_both: false,
      apparent_bytes: 0,
      warnings: [],
      technical_message: "demo simulation: kill switch off",
    };
  }
  if (item.payload_status === "damaged") {
    return {
      status: "failed",
      plain_message: "This cleaned item is damaged and cannot be put back safely. (demo simulation)",
      uid,
      restored_to: null,
      original_path: item.original_path,
      kept_both: false,
      apparent_bytes: 0,
      warnings: item.warnings,
      technical_message: "demo simulation: damaged payload",
    };
  }
  // The conflict persists until keep-both is chosen, like the
  // real app (cancelling does not make the occupant go away).
  if (uid === "demo-uid-playwright" && !keepBoth) {
    return {
      status: "conflict",
      plain_message:
        "Something new is already where this came from, so Tidyard did not overwrite it. You can put this back beside the new one instead. (demo simulation)",
      uid,
      restored_to: null,
      original_path: item.original_path,
      kept_both: false,
      apparent_bytes: 0,
      warnings: [],
      technical_message: "demo simulation: destination exists",
    };
  }
  demoCleaned = demoCleaned.filter((i) => i.uid !== uid);
  demoRemovedIds.delete(item.item_id);
  // Real keep-both naming from core quarantine.
  const restoredTo = keepBoth
    ? `${item.original_path}.tidyard-restored-${uid.slice(0, 12)}`
    : item.original_path;
  demoHistory.unshift(
    demoAudit(
      keepBoth ? "Put back beside the new one — kept both" : "Put back where it came from",
      keepBoth
        ? `Something new was already at the original place, so this was put back beside it at ${restoredTo}. The new one was not overwritten. (demo simulation)`
        : "Demo simulation",
      restoredTo,
      "restore",
      "ok",
      demoNow(),
    ),
  );
  return {
    status: "restored",
    plain_message: keepBoth
      ? `Put back beside the new one at ${restoredTo} — kept both. The new one at ${item.original_path} was not overwritten, and apps looking at the original place will still see the new one, not this copy. (demo simulation)`
      : `Put back where it came from: ${restoredTo}. (demo simulation)`,
    uid,
    restored_to: restoredTo,
    original_path: item.original_path,
    kept_both: keepBoth,
    apparent_bytes: item.apparent_bytes,
    warnings: item.warnings,
    technical_message: null,
  };
}

export function demoDeleteNow(uid: string, irreversibleConfirmed: boolean): DeleteNowResponse {
  if (!irreversibleConfirmed) {
    throw new Error(
      "Deleting a cleaned item now is for good — it cannot be put back — so it needs its own separate confirm. Nothing was deleted.",
    );
  }
  const item = demoCleaned.find((i) => i.uid === uid);
  if (!item) {
    return {
      status: "failed",
      plain_message: "This cleaned item is no longer there (demo data).",
      uid,
      original_path: null,
      apparent_bytes: 0,
      allocated_bytes: 0,
      may_free_zero_bytes: false,
      payload_damaged: false,
      payload_missing: false,
      warnings: [],
      technical_message: "demo: unknown uid",
    };
  }
  demoCleaned = demoCleaned.filter((i) => i.uid !== uid);
  const damaged = item.payload_status === "damaged";
  const mayFreeZero =
    item.hardlink_files > 0 && item.allocated_bytes < item.apparent_bytes / 10;
  demoHistory.unshift(
    demoAudit(
      damaged ? "Damaged cleaned item deleted for good" : "Deleted for good — cannot be put back",
      mayFreeZero
        ? "This may have freed 0 bytes: its files were still linked from elsewhere. (demo simulation)"
        : "Demo simulation",
      item.original_path,
      "purge",
      "ok",
      demoNow(),
    ),
  );
  return {
    status: "deleted",
    plain_message: mayFreeZero
      ? "Deleted for good — this cannot be put back. It may have freed 0 bytes: its files were still linked from elsewhere, so the space may not have come back. (demo simulation)"
      : damaged
        ? "The damaged cleaned item was deleted for good — it could not have been put back safely. The space it actually held has come back. (demo simulation)"
        : "Deleted for good. This cannot be put back, and its space has come back. (demo simulation)",
    uid,
    original_path: item.original_path,
    apparent_bytes: item.apparent_bytes,
    allocated_bytes: item.allocated_bytes,
    may_free_zero_bytes: mayFreeZero,
    payload_damaged: damaged,
    payload_missing: false,
    warnings: item.warnings,
    technical_message: null,
  };
}

export function demoAuditHistory(limit: number): AuditHistoryResponse {
  const total = demoHistory.length;
  const entries = limit === 0 ? [...demoHistory] : demoHistory.slice(0, limit);
  return { entries, total, limit, has_more: entries.length < total };
}

/* ---------- Phase 8 demo vhdx card (labelled demo) ---------- */

export const demoVhdxReport: VhdxReport = {
  applicable: true,
  files: [
    {
      path: "C:\\Users\\dev\\AppData\\Local\\Docker\\wsl\\disk\\docker_data.vhdx",
      found_via: null,
      kind: "docker_desktop",
      label: "Docker's disk file",
      size_bytes: 38 * GiB,
      plain_explanation:
        "Docker keeps its own disk file (38.0 GiB). Cleaning inside Docker frees space in there, but the file itself only shrinks when it is compacted. How much it would give back is only known once compaction runs. (Demo data.)",
    },
    {
      path: "C:\\Users\\dev\\AppData\\Local\\Packages\\CanonicalGroupLimited.Ubuntu_79rhkp1fndgsc\\LocalState\\ext4.vhdx",
      found_via: null,
      kind: "wsl_distro",
      label: "Ubuntu (Linux) disk file",
      size_bytes: 12 * GiB,
      plain_explanation:
        "This Linux system keeps its files in one disk file (12.0 GiB). Deleting files inside Linux frees space in there, but the file itself only shrinks when it is compacted. (Demo data.)",
    },
  ],
  total_bytes: 50 * GiB,
  checks: [
    { id: "docker-running", status: "warning", plain: "Docker Desktop is running. Quit it from its tray icon before compacting — Tidyard will not close it for you, and the script refuses while it is open. (Demo.)" },
    { id: "wsl-running", status: "ok", plain: "Linux (WSL) does not appear to be running." },
    { id: "free-space", status: "ok", plain: "42.0 GiB free on the disk file's drive." },
    { id: "clean-inside-first", status: "warning", plain: "Clean inside Docker/Linux first: compaction only gives back space that is already free inside the disk file." },
    { id: "backup", status: "warning", plain: "Back up first if anything in Docker/Linux matters and is not backed up or pushed anywhere: compaction rewrites the disk file, and Tidyard cannot undo it." },
  ],
  steps: [
    "Clean inside Docker/Linux first, so there is free space inside the disk file to give back.",
    "Quit Docker Desktop from its tray icon and save your work in Linux.",
    "Prepare the compaction script here. Tidyard only writes the script file — it never runs it and never asks for administrator rights itself.",
    "Open PowerShell as administrator yourself, read the script, then run it.",
    "Check the before/after sizes the script prints, then start Docker Desktop / Linux again as normal.",
  ],
  notes: [
    "Tidyard never compacts these files itself and never asks for administrator rights. (Demo data — nothing on this computer was checked.)",
  ],
};

export function demoPrepareVhdx(
  adminUnderstood: boolean,
  expectedFiles: string[],
): PreparedVhdxScript {
  if (!adminUnderstood) {
    throw new Error(
      "Compaction needs both confirmations. Nothing was written. (Demo.)",
    );
  }
  const shown = demoVhdxReport.files.map((f) => f.path).sort();
  if (JSON.stringify([...expectedFiles].sort()) !== JSON.stringify(shown)) {
    throw new Error(
      "The Docker/Linux disk files changed since you checked. Nothing was written. Check again and tick again. (Demo.)",
    );
  }
  return {
    script_path: "C:\\Users\\dev\\AppData\\Local\\tidyard\\vhdx-compact-demo.ps1",
    files: demoVhdxReport.files,
    steps: demoVhdxReport.steps,
    plain_summary:
      "Demo: in the real app the script would be written here for you to read and run yourself as administrator. Tidyard did not run it, and in this demo nothing was written either.",
    script_sha256: "demo0000demo0000demo0000demo0000demo0000demo0000demo0000demo0000",
    run_command:
      "powershell -ExecutionPolicy Bypass -File 'C:\\Users\\dev\\AppData\\Local\\tidyard\\vhdx-compact-demo.ps1'",
  };
}

/* Phase 9 demo: update check and autostart are labelled
   simulations — the demo never touches the network or the OS. */
export const demoUpdateCheck: UpdateCheck = {
  status: "no_releases",
  current_version: "0.2.0",
  latest_version: null,
  published_at: null,
  releases_url: "https://github.com/mzubairsiraj/tidyard/releases",
  plain_summary:
    "Demo: in the real app this asks GitHub Releases for the latest published version, only when you click. Tidyard never checks in the background and never downloads or installs updates by itself.",
};

export function demoAutostartInfo(): AutostartInfo {
  const configured = demoConfigState.start_at_login;
  return {
    configured,
    status: {
      registered: configured,
      registered_program: configured
        ? "C:\\Program Files\\Tidyard\\tidyard-app.exe (demo)"
        : null,
      plain_summary: configured
        ? "Tidyard starts when you sign in. (Demo.)"
        : "Tidyard does not start when you sign in. (Demo.)",
      details: [],
    },
    plain_summary: configured
      ? "Tidyard starts when you sign in. (Demo — nothing was registered.)"
      : "Tidyard does not start when you sign in. (Demo.)",
  };
}
