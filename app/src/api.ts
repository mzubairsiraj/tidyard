// IPC boundary. Inside Tauri these call the named Rust commands in
// app/src-tauri (which wrap tidyard-app-api → tidyard-core). In a plain
// browser (`npm run dev`) they return labelled demo data so the UI can be
// developed/screenshotted without the shell.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  demoAuditHistory,
  demoAutostartInfo,
  demoCancelCleanup,
  demoDeleteNow,
  demoDoctor,
  demoExecuteCleanup,
  demoGetConfig,
  demoListCleaned,
  demoPrepareVhdx,
  demoVhdxReport,
  demoRestore,
  demoSaveConfig,
  demoUpdateCheck,
  demoScanSnapshot,
} from "./demo";
import type {
  AuditHistoryResponse,
  AutostartInfo,
  CleanedItemsResponse,
  CleanupRequest,
  CleanupResponse,
  Config,
  ConfigResponse,
  DeleteNowResponse,
  DoctorReport,
  HistoryReport,
  PreparedVhdxScript,
  RestoreResponse,
  VhdxReport,
  ScanResponse,
  UpdateCheck,
} from "./types";

export const isTauri =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export async function runScan(
  includeDocker: boolean,
  onStage: (stage: string) => void,
): Promise<ScanResponse> {
  if (!isTauri) {
    for (const stage of ["loading-config", "discovering", "planning", "recording-history"]) {
      onStage(stage);
      await new Promise((r) => setTimeout(r, 180));
    }
    onStage("done");
    return demoScanSnapshot();
  }
  const unlisten = await listen<string>("scan-progress", (event) => onStage(event.payload));
  try {
    return await invoke<ScanResponse>("run_scan", {
      request: { include_docker: includeDocker, record_history: true },
    });
  } finally {
    unlisten();
  }
}

export async function cancelScan(): Promise<void> {
  if (isTauri) await invoke("cancel_scan");
}

export async function getReport(groupBy: string): Promise<HistoryReport | null> {
  if (!isTauri) return demoScanSnapshot().report;
  return invoke<HistoryReport>("get_report", { groupBy });
}

export async function getConfig(): Promise<ConfigResponse> {
  if (!isTauri) return demoGetConfig();
  return invoke<ConfigResponse>("get_config");
}

export async function saveConfig(config: Config): Promise<ConfigResponse> {
  if (!isTauri) return demoSaveConfig(config);
  return invoke<ConfigResponse>("save_config", { config });
}

export async function runDoctor(): Promise<DoctorReport> {
  if (!isTauri) return demoDoctor;
  return invoke<DoctorReport>("run_doctor");
}

/* ---------- Phase 5 cleanup commands ----------
   Inside Tauri these call tidyard-app-api, which re-discovers,
   re-previews and constructs approval types from ticked ids.
   In a browser they run the labelled demo simulation. */

export async function executeCleanup(
  request: CleanupRequest,
  onStage: (stage: string) => void,
): Promise<CleanupResponse> {
  if (!isTauri) return demoExecuteCleanup(request, onStage);
  const unlisten = await listen<string>("cleanup-progress", (event) => onStage(event.payload));
  try {
    return await invoke<CleanupResponse>("execute_cleanup", { request });
  } finally {
    unlisten();
  }
}

export async function cancelCleanup(): Promise<void> {
  if (!isTauri) {
    demoCancelCleanup();
    return;
  }
  await invoke("cancel_cleanup");
}

export async function listCleanedItems(): Promise<CleanedItemsResponse> {
  if (!isTauri) return demoListCleaned();
  return invoke<CleanedItemsResponse>("list_cleaned_items");
}

export async function restoreCleanedItem(
  uid: string,
  keepBoth: boolean,
  createParent: boolean,
): Promise<RestoreResponse> {
  if (!isTauri) return demoRestore(uid, keepBoth);
  return invoke<RestoreResponse>("restore_cleaned_item", { uid, keepBoth, createParent });
}

export async function deleteCleanedItemNow(
  uid: string,
  irreversibleConfirmed: boolean,
): Promise<DeleteNowResponse> {
  if (!isTauri) return demoDeleteNow(uid, irreversibleConfirmed);
  return invoke<DeleteNowResponse>("delete_cleaned_item_now", {
    uid,
    irreversibleConfirmed,
  });
}

export async function getAuditHistory(limit: number): Promise<AuditHistoryResponse> {
  if (!isTauri) return demoAuditHistory(limit);
  return invoke<AuditHistoryResponse>("get_audit_history", { limit });
}

/* ---------- Phase 8 guided vhdx compaction ----------
   Read-only report + script preparation. Nothing here runs
   compaction or asks for administrator rights. */

export async function getVhdxReport(): Promise<VhdxReport> {
  if (!isTauri) return demoVhdxReport;
  return invoke<VhdxReport>("get_vhdx_report");
}

export async function prepareVhdxCompact(
  adminUnderstood: boolean,
  expectedFiles: string[],
): Promise<PreparedVhdxScript> {
  if (!isTauri) return demoPrepareVhdx(adminUnderstood, expectedFiles);
  return invoke<PreparedVhdxScript>("prepare_vhdx_compact", {
    adminUnderstood,
    expectedFiles,
  });
}

/* ---------- Phase 9 tray / update check / autostart ----------
   The update check runs only when the user clicks the Settings
   button: one request to GitHub Releases, nothing downloaded.
   Tray menu clicks arrive as "tray-action" events from the shell
   (the window is already shown by then). */

export async function checkForUpdates(): Promise<UpdateCheck> {
  if (!isTauri) return demoUpdateCheck;
  return invoke<UpdateCheck>("check_for_updates");
}

export async function getAutostartInfo(): Promise<AutostartInfo> {
  if (!isTauri) return demoAutostartInfo();
  return invoke<AutostartInfo>("get_autostart_info");
}

export type TrayAction = "open" | "check" | "cleaned";

export async function listenTrayActions(
  onAction: (action: TrayAction) => void,
): Promise<() => void> {
  if (!isTauri) return () => {};
  return listen<TrayAction>("tray-action", (event) => onAction(event.payload));
}
