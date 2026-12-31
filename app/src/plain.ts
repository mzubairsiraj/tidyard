// Plain-language layer (round 3). The audience is normal people who use
// AI agents, not only developers. Everything a non-technical person sees
// first comes from here; technical names stay available as secondary
// text and behind the "Technical details" toggle. This file only
// translates labels — verdicts and totals still come from tidyard-core.

import type { Item, Verdict } from "./types";

/** Simple view uses decimal GB, like Windows Explorer and disk boxes. */
export function gb(bytes: number): string {
  const abs = Math.abs(bytes);
  const sign = bytes < 0 ? "-" : "";
  if (abs >= 1e12) return `${sign}${(abs / 1e12).toFixed(1)} TB`;
  if (abs >= 1e9) return `${sign}${(abs / 1e9).toFixed(1)} GB`;
  if (abs >= 1e6) return `${sign}${Math.round(abs / 1e6)} MB`;
  if (abs >= 1e3) return `${sign}${Math.round(abs / 1e3)} KB`;
  return `${sign}${abs} bytes`;
}

export function signedGb(delta: number): string {
  if (delta === 0) return "no change";
  return `${delta > 0 ? "+" : "-"}${gb(Math.abs(delta))}`;
}

export const VERDICT_PLAIN: Record<Verdict, { label: string; short: string; blurb: string }> = {
  REMOVE: {
    label: "Safe to clean",
    short: "Safe",
    blurb: "Old leftovers. Your apps can rebuild or re-download these if needed.",
  },
  "NEEDS-DECISION": {
    label: "Check first",
    short: "Check",
    blurb: "Might matter to you. Tidyard will never touch these without you deciding.",
  },
  "KEEP-ACTIVE": {
    label: "In use — keep",
    short: "Keep",
    blurb: "An app is using these, or they hold work that is not saved elsewhere.",
  },
};

export interface PlainKind {
  /** Plain name, e.g. "Old build leftovers". */
  name: string;
  /** One-line explanation a non-technical person understands. */
  explain: string;
  /** Technical name, shown small / in technical mode. */
  tech: string;
}

function baseName(path: string): string {
  const parts = path.replace(/…$/, "").split(/[\\/:]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function parentName(path: string): string {
  const parts = path.replace(/…$/, "").split(/[\\/:]/).filter(Boolean);
  return parts[parts.length - 2] ?? "";
}

/** Plain name + explanation for one item, by category and path. */
export function plainKind(item: Item): PlainKind {
  const path = item.path_or_ref;
  const lower = path.toLowerCase();
  switch (item.category) {
    case "docker_build_cache":
      return {
        name: "Old build leftovers",
        explain: "Leftover pieces from building apps. Safe to remove — apps rebuild them.",
        tech: "Docker build cache",
      };
    case "docker_image": {
      const image = path.replace(/^docker:image:/, "");
      return {
        name: `App copy: ${image.split(":")[0].split("/").pop()}`,
        explain: "A downloaded copy of an app that runs in Docker.",
        tech: `Docker image ${image}`,
      };
    }
    case "docker_volume": {
      const vol = path.replace(/^docker:volume:/, "");
      return {
        name: `Saved app data: ${vol.replace(/…$/, "")}`,
        explain: "Data an app saved for later, like a database. Check before removing.",
        tech: `Docker volume ${vol}`,
      };
    }
    case "docker_container":
      return {
        name: "Stopped app container",
        explain: "An app that ran in Docker and has finished.",
        tech: "Docker container",
      };
    case "package_cache":
      if (lower.includes("pnpm"))
        return {
          name: "Shared download store",
          explain: "One shared copy of downloaded code libraries that all your projects link to.",
          tech: "pnpm store",
        };
      if (lower.includes("playwright"))
        return {
          name: "Test browser downloads",
          explain: "Browser copies downloaded for automated testing. They re-download when needed.",
          tech: "ms-playwright cache",
        };
      if (lower.includes("cargo"))
        return {
          name: "Downloaded code libraries",
          explain: "Libraries downloaded while building apps. They re-download when needed.",
          tech: "Cargo registry cache",
        };
      if (lower.includes("npm"))
        return {
          name: "Downloaded code libraries",
          explain: "Libraries downloaded while building apps. They re-download when needed.",
          tech: "npm cache",
        };
      return {
        name: "Downloaded files cache",
        explain: "Files downloaded once so apps do not fetch them again.",
        tech: item.category_label,
      };
    case "node_modules": {
      const project = item.project ?? parentName(parentName(path)) ?? "project";
      return {
        name: `Project libraries (${project})`,
        explain: "Downloaded libraries for one project copy. They can be downloaded again.",
        tech: `node_modules in ${path}`,
      };
    }
    case "next_cache":
      return {
        name: "Website build files",
        explain: "Temporary files from building or previewing a website.",
        tech: ".next cache",
      };
    case "build_output":
      return {
        name: "Build leftovers",
        explain: "Temporary files left after building an app. Apps recreate them.",
        tech: item.category_label,
      };
    case "rust_target":
      return {
        name: `App build files (${item.project ?? parentName(parentName(path))})`,
        explain: "Temporary files from building an app. The app recreates them.",
        tech: "Rust target directory",
      };
    case "agent_state": {
      const who =
        item.agent === "codex" ? "Codex" : item.agent === "claude" ? "Claude" : item.agent ?? "AI agent";
      return {
        name: `${who} history and settings`,
        explain: "Your past AI sessions and settings. Check before removing — this is your history.",
        tech: `${who} state (${baseName(path)})`,
      };
    }
    case "act_cache":
      return {
        name: "Test-runner files",
        explain: "Files from running automated tests on this computer.",
        tech: "local CI (act) cache",
      };
    case "worktree":
      return {
        name: `Extra project copy (${baseName(path)})`,
        explain: "An extra copy of your project, often made by an AI agent for one task.",
        tech: `Git worktree ${path}`,
      };
    default:
      return {
        name: baseName(path),
        explain: "Files Tidyard found while checking your disk.",
        tech: item.category_label,
      };
  }
}

/** Plain group name for a category (home screen "what's taking space"). */
export function plainCategory(category: string, label: string): string {
  const map: Record<string, string> = {
    docker_build_cache: "Old build leftovers",
    docker_image: "App copies (Docker)",
    docker_volume: "Saved app data (Docker)",
    docker_container: "Stopped app containers",
    package_cache: "Downloaded libraries & browsers",
    node_modules: "Project libraries",
    next_cache: "Website build files",
    build_output: "Build leftovers",
    rust_target: "App build files",
    agent_state: "AI agent history",
    act_cache: "Test-runner files",
    worktree: "Extra project copies",
    other: "Other files",
  };
  return map[category] ?? label;
}

/**
 * Translate a technical reason from the core into plain words.
 * Falls back to a cleaned-up version of the original.
 */
export function plainReason(reason: string, item?: Item): string {
  const r = reason.toLowerCase();
  const age = reason.match(/(\d+)\s*days?\s*old/) ?? reason.match(/last used (\d+) days/);
  if (r.includes("ignored") && (r.includes(".env") || r.includes("sensitive")))
    return "Contains a settings or passwords file — removing it would lose that file";
  if (r.includes("ignored files"))
    return "Contains extra files that are not saved anywhere else";
  if (r.includes("named volume"))
    return "Saved app data — Tidyard never removes this on its own";
  if (r.includes("agent state") || r.includes("transcript") || r.includes("session"))
    return "This is your AI session history — only you can decide if you still need it";
  if (r.includes("shared with image") || r.includes("shared") && r.includes("prune"))
    return "Still linked to an app copy, so cleaning it now would free nothing";
  if (r.includes("unused build cache"))
    return "Not used by any recent build";
  if (r.includes("clean, merged") || (r.includes("merged") && r.includes("pushed")))
    return "Finished, and the work is saved online — nothing would be lost";
  if (r.includes("neither merged nor pushed") || r.includes("unpushed"))
    return "Contains work that is not saved online yet";
  if (r.includes("main worktree"))
    return "This is your main project copy — never removed";
  if (r.includes("running container") || r.includes("referenced by") || r.includes("used by 1") || r.includes("used by 2"))
    return "An app is using this right now";
  if (r.includes("tagged image not used") || r.includes("not used by any container"))
    return "Not used right now, but it was downloaded on purpose — you decide";
  if (r.includes("hardlink store") || r.includes("shared hardlink"))
    return "Shared by all your projects — removing it would break their links";
  if (r.includes("regenerable") || r.includes("re-fetchable") || r.includes("rebuild"))
    return age ? `Not used in ${age[1]} days, and apps can recreate it` : "Apps can recreate this when needed";
  if (age) return `Not used in ${age[1]} days`;
  if (r.includes("recently used") || r.includes("inside the") && r.includes("policy") || r.includes("used 2 days") || r.includes("used 3 days"))
    return "Used recently, so Tidyard leaves it alone for now";
  if (r.includes("active today") || r.includes("uncommitted"))
    return "Being worked on right now";
  if (r.includes("owner") && r.includes("unknown"))
    return "Tidyard could not prove this is finished, so it asks you first";
  if (item && item.verdict === "REMOVE") return "Checked and proven safe to clean";
  if (item && item.verdict === "KEEP-ACTIVE") return "In use, or holds unsaved work";
  return reason.charAt(0).toUpperCase() + reason.slice(1);
}

/** Plain checklist line for one evidence check. */
export function plainEvidence(name: string, status: string, detail: string): string {
  const n = name.toLowerCase();
  const pass = status === "pass";
  if (n.includes("in-use") || n.includes("in_use"))
    return pass ? "No app is using it" : "An app is using it right now";
  if (n.includes("shared"))
    return pass ? "Not linked to anything else" : "Still linked to an app copy";
  if (n.includes("age"))
    return pass ? "Not used for a long time" : "Used recently";
  if (n.includes("clean"))
    return pass ? "No unsaved changes inside" : "Has unsaved changes inside";
  if (n.includes("merged"))
    return pass ? "Its work is already in the main project" : "Its work is not in the main project yet";
  if (n.includes("pushed"))
    return pass ? "Its work is saved online" : "Its work is not saved online yet";
  if (n.includes("named-volume"))
    return "Saved app data — always your decision";
  if (n.includes("agent-state"))
    return "Your AI history — always your decision";
  if (n.includes("hardlink"))
    return pass ? "Size counted honestly, shared files counted once" : "Shared with other projects";
  if (n.includes("owner"))
    return pass ? "The project it belongs to is finished" : "The project it belongs to is not proven finished";
  if (n.includes("tagged"))
    return "Downloaded on purpose — you decide";
  if (n.includes("process"))
    return "Tidyard could not check running apps on this system";
  if (n.includes("recent-activity"))
    return "Files inside changed recently — someone may be working there";
  return detail;
}

export function lastUsedPlain(unixSeconds: number | null): string {
  if (unixSeconds === null) return "last used: unknown";
  const days = Math.floor((Date.now() / 1000 - unixSeconds) / 86400);
  if (days <= 0) return "used today";
  if (days === 1) return "used yesterday";
  if (days < 30) return `used ${days} days ago`;
  if (days < 365) {
    const months = Math.floor(days / 30);
    return months === 1 ? "used about a month ago" : `used about ${months} months ago`;
  }
  return "used over a year ago";
}
