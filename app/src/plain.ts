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
    case "next_build":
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
    case "python_venv":
      return {
        name: "Python environment",
        explain: "Downloaded Python libraries for one project. They can be set up again.",
        tech: `Python venv in ${path}`,
      };
    case "python_cache":
      return {
        name: "Python cache files",
        explain: "Temporary files Python recreates when it runs.",
        tech: "Python __pycache__",
      };
    case "local_ci_cache":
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
    next_build: "Website build files",
    build_output: "Build leftovers",
    rust_target: "App build files",
    agent_state: "AI agent history",
    local_ci_cache: "Test-runner files",
    python_venv: "Python environments",
    python_cache: "Python cache files",
    worktree: "Extra project copies",
    other: "Other files",
  };
  return map[category] ?? label;
}

/**
 * Translate a technical reason from the core into plain words.
 *
 * Negation audit (Phase 5 review H1): core reasons are full of
 * negated phrases — "no ignored files of value", "neither merged
 * nor pushed", "fully pushed but not merged", "not proven safe".
 * Substring matching in the wrong order inverted them (a proven
 * Safe worktree read as "contains extra files not saved anywhere
 * else"). Rules below therefore check negated / unproven forms
 * FIRST, and only then the positive forms, and every branch is
 * pinned by app/tests/plain.test.mjs against the real reason
 * strings core emits. Falls back to a cleaned-up original.
 */
export function plainReason(reason: string, item?: Item): string {
  const r = reason.toLowerCase();
  const age =
    reason.match(/(\d+)\s*days?\s*old/) ??
    reason.match(/last used (\d+)\s*d(?:ays?)?\b/) ??
    reason.match(/(\d+)d old/) ??
    reason.match(/used (\d+)d ago/);

  // --- Unproven / unknown first: never read as proven. ---
  if (r.includes("ignored files could not be listed") || r.includes("ignored-file listing"))
    return "Tidyard could not list the extra files inside, so it cannot prove this is safe";
  if (r.includes("could not be determined") || r.includes("could not be read") || r.includes("could not be measured") || r.includes("could not be listed"))
    return "Tidyard could not check this properly, so it asks you first";
  if (r.includes("not proven anonymous") || r.includes("does not mark it anonymous"))
    return "Saved app data Tidyard cannot prove is unnamed leftovers — it never removes this on its own";
  if (r.includes("not proven") || r.includes("unproven") || r.includes("safety not proven") || r.includes("unknown = unsafe") || r.includes("unknown is never safe") || r.includes("never safe") || r.includes("not proven safe"))
    return "Tidyard could not prove this is safe, so it asks you first";
  if (r.includes("process check unavailable") || r.includes("partial process snapshot"))
    return "Tidyard could not check whether an app is using this, so it asks you first";
  if (r.includes("pushed state is unknown"))
    return "Not merged into the main project, and Tidyard cannot tell if the work is saved online";
  if (r.includes("no remote to prove"))
    return "Merged into the main project, but there is no online copy to prove it is backed up";
  if (r.includes("owner") && (r.includes("unknown") || r.includes("unproven")))
    return "Tidyard could not prove the project this belongs to is finished, so it asks you first";

  // --- Worktree commit safety: merged and pushed are separate
  // proofs; every negated combination before the positive one. ---
  if (r.includes("main worktree"))
    return "This is your main project copy — never removed";
  if (r.includes("neither merged") || r.includes("not merged") && r.includes("not pushed"))
    return "Contains work that is neither in the main project nor saved online yet";
  if (r.includes("not merged"))
    return "Its work is saved online, but it is not in the main project yet";
  if (r.includes("unpushed") || r.includes("not on any remote") || r.includes("not saved online"))
    return "This work is merged here but not saved online yet";
  if (r.includes("no ignored files"))
    return "Finished, the work is saved online, and nothing inside would be lost";
  if ((r.includes("clean, merged") || r.includes("clean+merged")) && r.includes("pushed"))
    return "Finished, and the work is saved online — nothing would be lost";

  // --- Extra (ignored) files that would be lost. ---
  if (r.includes("ignored") && (r.includes(".env") || r.includes("sensitive")))
    return "Contains a settings or passwords file — removing it would lose that file";
  if (r.includes("ignored file") || r.includes("ignored files"))
    return "Contains extra files that are not saved anywhere else";

  // --- Docker. ---
  if (r.includes("named volume"))
    return "Saved app data with a name — Tidyard never removes this on its own";
  if (r.includes("not proven anonymous") || r.includes("does not mark it anonymous"))
    return "Saved app data Tidyard cannot prove is unnamed leftovers — it never removes this on its own";
  if (r.includes("anonymous volume"))
    return "Unnamed saved app data no app is using";
  if (r.includes("not shared") || r.includes("unused build cache"))
    return "Not used by any recent build, and not linked to an app copy";
  if (r.includes("shared with image") || r.includes("shared") && r.includes("prune"))
    return "Still linked to an app copy, so cleaning it now would free nothing";
  if (r.includes("build cache in use"))
    return "An app is using this build cache right now";
  if (r.includes("no tag but") || r.includes("referenced by digest"))
    return "Still referenced by its fingerprint, so Tidyard asks you first";
  if (r.includes("dangling image") || r.includes("no container uses"))
    return "An unnamed app copy no app is using";
  if (r.includes("tagged image not used") || r.includes("not used by any container"))
    return "Not used right now, but it was downloaded on purpose — you decide";
  if (/used by \d+/.test(r) || r.includes("running container") || r.includes("referenced by"))
    return "An app is using this right now";
  if (r.includes("container is exited") || r.includes("container is created") || r.includes("container is dead"))
    return "An app container that has finished; its leftover files can go";
  if (r.includes("container is"))
    return "An app container is running or paused right now";

  // --- Recent activity / agent active (Phase 7): before the
  // agent-history branch, whose "session" substring would
  // otherwise swallow "Claude was active in this project …".
  // The minutes are carried through so the plain line is as
  // specific as the core reason. ---
  const activeMins = reason.match(/active in this project (\d+) minute/);
  if (activeMins) {
    const who = reason.split(" was active")[0];
    return r.includes("check first")
      ? `${who} was active in this project ${activeMins[1]} minutes ago, so this is Check first`
      : `${who} was active in this project ${activeMins[1]} minutes ago — Tidyard never reads your sessions, only their file times`;
  }
  const changedMins = reason.match(/newest file modified (\d+)m ago/);
  if (changedMins)
    return r.includes("check first") || r.includes("downgraded")
      ? `Files in here changed ${changedMins[1]} minutes ago — someone may be working here, so this is Check first`
      : `Files in here changed ${changedMins[1]} minutes ago — someone may be working there`;
  if (r.includes("file-lock") || r.includes("open in another app"))
    return "An app is using a file in here right now";

  // --- Agent history / shared stores. ---
  if (r.includes("agent state") || r.includes("transcript") || r.includes("session"))
    return "This is your AI session history — only you can decide if you still need it";
  if (r.includes("hardlink store") || r.includes("shared hardlink"))
    return "Shared by all your projects — removing it would break their links";

  // --- In use / recent: before "regenerable", so a recent or
  // active regenerable dir never reads as ready to clean. ---
  if (r.includes("active today") || r.includes("uncommitted") || r.includes("dirty:") || r.includes("is locked"))
    return "Being worked on right now — removing it could lose work";
  if (r.includes("process running inside") || r.includes("running with cwd inside"))
    return "An app is running inside this right now";
  if (
    r.includes("recently used") ||
    r.includes("< min_age_days") ||
    r.includes("inside the") && r.includes("policy") ||
    /used \d+ days? ago/.test(r) && item?.verdict === "KEEP-ACTIVE"
  )
    return "Used recently, so Tidyard leaves it alone for now";

  // --- Regenerable / re-fetchable, proven old enough. ---
  if (r.includes("outside known regenerable"))
    return "Project files, not a known leftover folder — Tidyard leaves these alone";
  if (r.includes("regenerable") || r.includes("re-fetchable") || r.includes("rebuild"))
    return age ? `Not used in ${age[1]} days, and apps can recreate it` : "Apps can recreate this when needed";
  if (age && item?.verdict !== "KEEP-ACTIVE") return `Not used in ${age[1]} days`;
  if (r.includes("no process inside"))
    return "No app is using this, and apps can recreate it";
  if (item && item.verdict === "REMOVE") return "Checked and proven safe to clean";
  if (item && item.verdict === "KEEP-ACTIVE") return "In use, or holds unsaved work";
  if (item && item.verdict === "NEEDS-DECISION") return "Tidyard could not prove this is safe, so it asks you first";
  return reason.charAt(0).toUpperCase() + reason.slice(1);
}

/** Plain checklist line for one evidence check. Status is
 * pass / fail / unknown — unknown must never read as the fail
 * (or pass) wording. */
export function plainEvidence(name: string, status: string, detail: string): string {
  const n = name.toLowerCase();
  const pass = status === "pass";
  const fail = status === "fail";
  const pick = (ok: string, bad: string, unknown: string) =>
    pass ? ok : fail ? bad : unknown;
  // Phase 7 first: "agent-session" contains "age", so the age
  // branch below would swallow it.
  if (n.includes("agent-session-global"))
    return "This AI agent was active recently somewhere on this computer — Tidyard cannot tell which project, and never reads your sessions";
  if (n.includes("agent-session")) {
    // M3: old/absent session activity is neutral, never a
    // pass — it does not prove nobody is working here.
    if (fail)
      return "An AI agent was active in this project recently — Tidyard only checks session file times, never their contents";
    if (detail.includes("last changed"))
      return "No recent AI session activity was seen — that alone does not prove nobody is working here";
    return "Tidyard could not tell if an AI agent was active in this project";
  }
  if (n.includes("file-lock"))
    return pick(
      "No locked file was found in the sample Tidyard checked — that does not prove no app is using this",
      "An app is using a file in here right now",
      "Tidyard could not tell if an app has a file in here open",
    );
  if (n.includes("recent-activity")) {
    // M3: neutral, never a pass.
    if (fail) return "Files inside changed recently — someone may be working there";
    if (detail.includes("newest file seen"))
      return "No recent file changes were seen — that alone does not prove nobody is working here";
    return "Tidyard could not tell when files inside last changed";
  }
  if (n.includes("in-use") || n.includes("in_use"))
    return pick("No app is using it", "An app is using it right now", "Tidyard could not tell if an app is using it");
  if (n.includes("shared"))
    return pick("Not linked to anything else", "Still linked to an app copy", "Still linked to an app copy, so cleaning it would free nothing");
  if (n.includes("age"))
    return pick("Not used for a long time", "Used recently", "Tidyard does not know when this was last used");
  if (n.includes("clean"))
    return pick("No unsaved changes inside", "Has unsaved changes inside", "Tidyard could not check for unsaved changes inside");
  if (n.includes("merged"))
    return pick("Its work is already in the main project", "Its work is not in the main project yet", "Tidyard could not tell if its work is in the main project");
  if (n.includes("pushed"))
    return pick("Its work is saved online", "Its work is not saved online yet", "Tidyard could not tell if its work is saved online");
  if (n.includes("ignored"))
    return pick("No extra files inside that would be lost", "Has extra files inside that would be lost", "Tidyard could not list the extra files inside");
  if (n.includes("named-volume"))
    return "Saved app data — always your decision";
  if (n.includes("agent-state"))
    return "Your AI history — always your decision";
  if (n.includes("hardlink"))
    return pick("Size counted honestly, shared files counted once", "Shared with other projects", "Shared with other projects, so the space back may be less");
  if (n.includes("owner"))
    return pick("The project it belongs to is finished", "The project it belongs to is not proven finished", "The project it belongs to is not proven finished");
  if (n.includes("tagged"))
    return "Downloaded on purpose — you decide";
  if (n.includes("process"))
    return pick("No app is running inside it", "An app is running inside it", "Tidyard could not check running apps on this system");
  if (n.includes("safety") || n.includes("classifier"))
    return pick("Every safety check passed", "A safety check said keep this", "Safety not proven yet");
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

/** Put-back countdown for a cleaned item. Boundaries are exact
 * floors (Phase 5 review H2): under a minute, then whole
 * minutes, whole hours, whole days — 23 hours left reads as
 * hours, never "1 more day", and 25 hours as "1 more day",
 * never 2. Pinned by app/tests/plain.test.mjs. */
export function countdownPlain(expiresAtUnix: number, nowUnix: number): string {
  const secs = expiresAtUnix - nowUnix;
  if (secs <= 0) return "Put-back time has run out — it will be deleted for good";
  if (secs < 60) return "Can be put back for less than a minute";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `Can be put back for ${mins} more minute${mins === 1 ? "" : "s"}`;
  const hours = Math.floor(secs / 3600);
  if (hours < 24) return `Can be put back for ${hours} more hour${hours === 1 ? "" : "s"}`;
  const days = Math.floor(secs / 86400);
  return `Can be put back for ${days} more day${days === 1 ? "" : "s"}`;
}

export function dateTimePlain(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toLocaleString(undefined, {
    day: "numeric",
    month: "short",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export function dayLabel(unixSeconds: number): string {
  const date = new Date(unixSeconds * 1000);
  const today = new Date();
  const yesterday = new Date(today.getTime() - 86400000);
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  if (sameDay(date, today)) return "Today";
  if (sameDay(date, yesterday)) return "Yesterday";
  return date.toLocaleDateString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
    year: "numeric",
  });
}

/** Plain name for a cleaned item's category key. */
export function plainCleanedCategory(category: string): string {
  const map: Record<string, string> = {
    node_modules: "Project libraries",
    rust_target: "App build files",
    python_venv: "Python environment",
    python_cache: "Python cache files",
    next_build: "Website build files",
    build_output: "Build leftovers",
    package_cache: "Downloaded files cache",
    local_ci_cache: "Test-runner files",
    agent_state: "AI agent history",
    git: "Project history files",
    other: "Cleaned item",
  };
  return map[category] ?? "Cleaned item";
}
