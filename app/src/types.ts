// TypeScript mirrors of tidyard-core / tidyard-app-api serde JSON.
// The frontend displays these; it never re-decides verdicts or totals.

export type Verdict = "REMOVE" | "NEEDS-DECISION" | "KEEP-ACTIVE";

export interface Evidence {
  name: string;
  status: "pass" | "fail" | "unknown" | string;
  detail: string;
}

export interface Item {
  id: string;
  category: string;
  category_label: string;
  path_or_ref: string;
  project: string | null;
  agent: string | null;
  apparent_bytes: number;
  allocated_bytes: number;
  reclaimable_bytes: number | null;
  reclaimable_is_estimate: boolean;
  verdict: Verdict;
  reasons: string[];
  evidence: Evidence[];
  last_used_at_unix: number | null;
  counts_toward_totals: boolean;
}

export interface ItemCategoryTotal {
  category: string;
  label: string;
  items: number;
  apparent_bytes: number;
  allocated_bytes: number;
  reclaimable_bytes: number;
}

export interface DiscoveryReport {
  items: Item[];
  category_totals: ItemCategoryTotal[];
  totals: {
    items: number;
    apparent_bytes: number;
    allocated_bytes: number;
    reclaimable_bytes: number;
  };
  roots_scanned: string[];
  errors: string[];
  notes: string[];
  elapsed_ms: number;
}

export interface PlanAction {
  order: number;
  item_id: string;
  category: string;
  category_label: string;
  path_or_ref: string;
  project: string | null;
  agent: string | null;
  verdict: Verdict;
  reasons: string[];
  est_bytes: number;
  est_is_estimate: boolean;
  action_kind: string;
  command: string;
}

export interface Plan {
  dry_run: boolean;
  generated_at_unix: number;
  actions: PlanAction[];
  totals: {
    actions: number;
    est_bytes: number;
    covered_items: number;
    covered_est_bytes: number;
    by_category: { category: string; label: string; actions: number; est_bytes: number }[];
    by_verdict: {
      verdict: Verdict;
      items: number;
      allocated_bytes: number;
      est_bytes: number;
    }[];
  };
  caveats: string[];
}

export interface SnapshotTotals {
  items: number;
  apparent_bytes: number;
  allocated_bytes: number;
  reclaimable_bytes: number;
}

export interface ScanMeta {
  id: number;
  started_at_unix: number;
  finished_at_unix: number;
  host: string;
  roots: string[];
  totals: SnapshotTotals;
}

export interface ItemDelta {
  item_id: string;
  category_label: string;
  path_or_ref: string;
  project: string | null;
  agent: string | null;
  prev_allocated_bytes: number;
  allocated_bytes: number;
  delta_allocated_bytes: number;
}

export interface ScanDiff {
  prev_scan_id: number | null;
  scan_id: number | null;
  delta_items: number;
  delta_apparent_bytes: number;
  delta_allocated_bytes: number;
  delta_reclaimable_bytes: number;
  by_category: {
    category: string;
    label: string;
    prev_allocated_bytes: number;
    allocated_bytes: number;
    delta_allocated_bytes: number;
    delta_reclaimable_bytes: number;
  }[];
  new_items: ItemDelta[];
  new_count: number;
  new_bytes: number;
  gone_items: ItemDelta[];
  gone_count: number;
  gone_bytes: number;
  top_movers: ItemDelta[];
}

export interface HistoryReport {
  db_path: string;
  scan_count: number;
  group_by: string;
  latest: ScanMeta | null;
  previous: ScanMeta | null;
  groups: {
    name: string;
    items: number;
    apparent_bytes: number;
    allocated_bytes: number;
    reclaimable_bytes: number;
  }[];
  diff: ScanDiff | null;
  budget_bytes: number | null;
  over_budget: boolean;
  message: string | null;
}

export interface DiskSpace {
  path: string;
  total_bytes: number;
  free_bytes: number;
  available_bytes: number;
}

export interface ScanResponse {
  discovery: DiscoveryReport;
  plan: Plan;
  disk: DiskSpace | null;
  report: HistoryReport | null;
  history_warning: string | null;
  budget_bytes: number | null;
  over_budget: boolean;
}

export interface CategoryToggles {
  projects: boolean;
  agent_state: boolean;
  package_caches: boolean;
  local_ci: boolean;
  docker: boolean;
}

export interface Config {
  schema_version: number;
  roots: string[];
  min_age_days: number;
  stay_on_device: boolean;
  categories: CategoryToggles;
  history_enabled: boolean;
  reclaimable_budget_bytes: number | null;
  history_retention: number;
}

export interface ConfigResponse {
  config: Config;
  path: string;
  exists: boolean;
}

export interface DoctorReport {
  checks: { name: string; status: "ok" | "warn" | "fail"; detail: string }[];
  healthy: boolean;
}
