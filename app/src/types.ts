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
  /* Phase 7 agent-active signals (names/times only). */
  newest_file_mtime_unix: number | null;
  owner_newest_file_mtime_unix: number | null;
  agent_session_agent: string | null;
  agent_session_mtime_unix: number | null;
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

/* Phase 6 budget evaluation, decided by core (mirrors
 * tidyard-core BudgetEvaluation). */
export interface BudgetEvaluation {
  reclaimable_bytes: number;
  reclaimable_threshold_bytes: number | null;
  over_reclaimable_threshold: boolean;
  disk: DiskSpace | null;
  disk_unknown: boolean;
  free_space_floor_bytes: number;
  free_space_floor_percent: number;
  below_free_space_floor_bytes: boolean;
  below_free_space_floor_percent: boolean;
  low_disk: boolean;
  alert: boolean;
  reasons: string[];
}

export interface ScanResponse {
  discovery: DiscoveryReport;
  plan: Plan;
  disk: DiskSpace | null;
  report: HistoryReport | null;
  history_warning: string | null;
  budget_bytes: number | null;
  over_budget: boolean;
  budget: BudgetEvaluation;
  cleanup: CleanupInfo;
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
  reclaim_enabled: boolean;
  quarantine_retention_days: number;
  quarantine_dir: string | null;
  allow_check_first_quarantine: boolean;
  free_space_floor_bytes: number;
  free_space_floor_percent: number;
  notifications_enabled: boolean;
  auto_clean_enabled: boolean;
  scheduled_check_cadence: "daily" | "weekly";
  scheduled_check_weekday: string;
  scheduled_check_time: string;
  /* D7, default off: recent activity downgrades Safe to Check first. */
  recent_activity_blocks_remove: boolean;
  /* Phase 9 (D8): tray icon shown while Tidyard runs (default on);
     close-to-tray and start-at-sign-in are opt-in, default off.
     Close-to-tray only takes effect while the icon is shown. */
  show_tray_icon: boolean;
  close_to_tray: boolean;
  start_at_login: boolean;
}

export interface ConfigResponse {
  config: Config;
  path: string;
  exists: boolean;
  /* Save succeeded but a side effect did not (start-at-sign-in). */
  warning: string | null;
}

export interface DoctorReport {
  checks: { name: string; status: "ok" | "warn" | "fail"; detail: string }[];
  healthy: boolean;
}

/* ---------- Phase 5 cleanup (mirrors tidyard-app-api DTOs) ---------- */

export interface CleanupInfo {
  retention_days: number;
  reclaim_enabled: boolean;
  allow_check_first_quarantine: boolean;
  check_first_offered_ids: string[];
}

export interface CleanupRequest {
  filesystem_ids: string[];
  check_first_ids: string[];
  docker_ids: string[];
  worktree_ids: string[];
  docker_irreversible_confirmed: boolean;
  worktree_irreversible_confirmed: boolean;
}

export interface CleanOutcome {
  item_id: string;
  category: string;
  category_label: string;
  path: string;
  status: string;
  plain_reason: string;
  reasons: string[];
  evidence: Evidence[];
  plan_verdict: Verdict;
  fresh_verdict: Verdict | null;
  apparent_bytes: number;
  allocated_bytes: number;
  reclaimable_est_bytes: number;
  uid: string | null;
  expires_at_unix: number | null;
  cross_volume: boolean;
  warnings: string[];
}

export interface CleanReport {
  dry_run: boolean;
  batch_id: string | null;
  outcomes: CleanOutcome[];
  totals: {
    actions: number;
    quarantined: number;
    would_quarantine: number;
    skipped: number;
    excluded: number;
    failed: number;
    apparent_bytes: number;
    allocated_bytes: number;
    reclaimable_est_bytes: number;
    freed_now_bytes: number;
  };
  notes: string[];
}

export interface DockerCleanOutcome {
  item_id: string;
  category: string;
  category_label: string;
  reference: string | null;
  display_label: string;
  status: string;
  plain_reason: string;
  reasons: string[];
  evidence: Evidence[];
  plan_verdict: Verdict;
  fresh_verdict: Verdict | null;
  est_bytes: number;
  est_is_estimate: boolean;
  request: string | null;
  warnings: string[];
}

export interface DockerCleanReport {
  dry_run: boolean;
  irreversible: boolean;
  batch_id: string | null;
  endpoint: string;
  outcomes: DockerCleanOutcome[];
  totals: {
    actions: number;
    deleted: number;
    would_delete: number;
    skipped: number;
    excluded: number;
    not_approved: number;
    already_gone: number;
    failed: number;
    est_bytes: number;
    measured_space_reclaimed_bytes: number | null;
  };
  notes: string[];
}

export interface WorktreeCleanOutcome {
  item_id: string;
  category: string;
  category_label: string;
  path: string;
  registered_path: string | null;
  main_path: string | null;
  branch: string | null;
  head_sha: string | null;
  branch_kept: boolean | null;
  status: string;
  plain_reason: string;
  reasons: string[];
  evidence: Evidence[];
  plan_verdict: Verdict;
  fresh_verdict: Verdict | null;
  est_bytes: number;
  est_is_estimate: boolean;
  regenerable_ignored_dirs: string[];
  newest_file_mtime_unix: number | null;
  command: string | null;
  warnings: string[];
}

export interface WorktreeCleanReport {
  dry_run: boolean;
  batch_id: string | null;
  outcomes: WorktreeCleanOutcome[];
  totals: {
    actions: number;
    removed: number;
    would_remove: number;
    skipped: number;
    excluded: number;
    not_approved: number;
    failed: number;
    est_bytes: number;
  };
  notes: string[];
}

export interface NotCleaned {
  group: string;
  item_id: string;
  status: string;
  plain_reason: string;
}

export interface CleanupSummary {
  cleaned_count: number;
  skipped_count: number;
  failed_count: number;
  covered_count: number;
  reversible_bytes: number;
  irreversible_est_bytes: number;
  docker_measured_bytes: number | null;
  retention_days: number;
}

export interface CleanupResponse {
  filesystem: CleanReport | null;
  worktrees: WorktreeCleanReport | null;
  docker: DockerCleanReport | null;
  not_cleaned: NotCleaned[];
  notes: string[];
  cancelled: boolean;
  summary: CleanupSummary;
}

export interface QuarantinedItem {
  uid: string;
  batch_id: string;
  item_id: string;
  category: string;
  verdict: string;
  original_path: string;
  payload_path: string;
  moved_at_unix: number;
  expires_at_unix: number;
  apparent_bytes: number;
  allocated_bytes: number;
  file_count: number;
  dir_count: number;
  symlink_count: number;
  hardlink_files: number;
  hardlinks_broken: boolean;
  cross_volume: boolean;
  status: string;
  payload_status: string;
  warnings: string[];
}

export interface CleanedItemsResponse {
  items: QuarantinedItem[];
  problems: { path: string; message: string }[];
  quarantine_root: string;
  retention_days: number;
  now_unix: number;
  startup_cleanup: {
    cleaned: string[];
    recovered: string[];
    finalized: string[];
    recovery_aside_paths: string[];
    problems: { path: string; message: string }[];
    skipped_reason: string | null;
  };
  notes: string[];
}

export interface RestoreResponse {
  status: string;
  plain_message: string;
  uid: string;
  restored_to: string | null;
  original_path: string | null;
  kept_both: boolean;
  apparent_bytes: number;
  warnings: string[];
  technical_message: string | null;
}

export interface DeleteNowResponse {
  status: string;
  plain_message: string;
  uid: string;
  original_path: string | null;
  apparent_bytes: number;
  allocated_bytes: number;
  may_free_zero_bytes: boolean;
  payload_damaged: boolean;
  payload_missing: boolean;
  warnings: string[];
  technical_message: string | null;
}

export interface AuditRow {
  id: number;
  at_unix: number;
  action: string;
  target: string;
  verdict_at_action: string | null;
  bytes_freed: number | null;
  result: string | null;
  detail_json: string | null;
}

export interface AuditHistoryEntry {
  row: AuditRow;
  plain_title: string;
  plain_reason: string;
  plain_target: string;
  technical_only: boolean;
}

export interface AuditHistoryResponse {
  entries: AuditHistoryEntry[];
  total: number;
  limit: number;
  has_more: boolean;
}

/* ---------- Phase 8 guided vhdx compaction ---------- */

export interface VhdxFile {
  path: string;
  found_via: string | null;
  kind: "docker_desktop" | "wsl_distro" | "other";
  label: string;
  size_bytes: number;
  plain_explanation: string;
}

export interface PreflightCheck {
  id: string;
  status: "ok" | "warning" | "blocker";
  plain: string;
}

export interface VhdxReport {
  applicable: boolean;
  files: VhdxFile[];
  total_bytes: number;
  checks: PreflightCheck[];
  steps: string[];
  notes: string[];
}

export interface PreparedVhdxScript {
  script_path: string;
  files: VhdxFile[];
  steps: string[];
  plain_summary: string;
  script_sha256: string;
  run_command: string;
}

/* ---------- Phase 9 tray / update check / autostart ---------- */

export interface UpdateCheck {
  status:
    | "up_to_date"
    | "update_available"
    | "newer_than_latest"
    | "no_releases"
    | "check_failed";
  current_version: string;
  latest_version: string | null;
  published_at: string | null;
  releases_url: string;
  plain_summary: string;
}

export interface AutostartInfo {
  configured: boolean;
  status: {
    registered: boolean | null;
    registered_program: string | null;
    plain_summary: string;
    details: string[];
  };
  plain_summary: string;
}
