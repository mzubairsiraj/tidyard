// IPC boundary. Inside Tauri these call the named Rust commands in
// app/src-tauri (which wrap tidyard-app-api → tidyard-core). In a plain
// browser (`npm run dev`) they return labelled demo data so the UI can be
// developed/screenshotted without the shell.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { demoConfig, demoDoctor, demoScan } from "./demo";
import type { Config, ConfigResponse, DoctorReport, HistoryReport, ScanResponse } from "./types";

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
    return demoScan;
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
  if (!isTauri) return demoScan.report;
  return invoke<HistoryReport>("get_report", { groupBy });
}

export async function getConfig(): Promise<ConfigResponse> {
  if (!isTauri) return demoConfig;
  return invoke<ConfigResponse>("get_config");
}

export async function saveConfig(config: Config): Promise<ConfigResponse> {
  if (!isTauri) return { ...demoConfig, config };
  return invoke<ConfigResponse>("save_config", { config });
}

export async function runDoctor(): Promise<DoctorReport> {
  if (!isTauri) return demoDoctor;
  return invoke<DoctorReport>("run_doctor");
}
