// Round 4 icon set: one consistent line style (24 grid, 1.5px
// stroke, round caps/joins), drawn inline so the app ships no
// icon dependency and makes no network requests. Paths follow
// the lucide visual language (ISC-licensed set; geometry here is
// hand-drawn for Tidyard). No emoji icons anywhere.
import type { ReactNode } from "react";

export type IconName =
  | "home" | "list" | "clipboard-check" | "archive-restore" | "history"
  | "settings" | "shield-check" | "eye" | "lock" | "container" | "box"
  | "archive" | "bot" | "git-branch" | "package" | "globe" | "hammer"
  | "radar" | "sparkles" | "trash" | "undo" | "heart-pulse" | "code"
  | "chevron-right" | "chevron-down" | "x" | "check" | "info" | "search"
  | "hard-drive" | "folder" | "clock" | "alert" | "download" | "refresh"
  | "calendar" | "bell" | "zap" | "database" | "layers" | "file";

const PATHS: Record<IconName, ReactNode> = {
  home: <><path d="m3 10 9-7 9 7v10a1 1 0 0 1-1 1h-5v-6h-6v6H4a1 1 0 0 1-1-1Z" /></>,
  list: <><path d="M8 6h13M8 12h13M8 18h13" /><path d="M3.5 6h.01M3.5 12h.01M3.5 18h.01" /></>,
  "clipboard-check": <><rect x="6" y="4" width="12" height="17" rx="2" /><path d="M9 4a3 3 0 0 1 6 0" /><path d="m9.5 14 2 2 3.5-4" /></>,
  "archive-restore": <><path d="M3 9h18l-1.5 11a1 1 0 0 1-1 .9h-13a1 1 0 0 1-1-.9Z" /><path d="M3 9l2-5h14l2 5" /><path d="M12 17v-6M9 13.5 12 11l3 2.5" /></>,
  history: <><path d="M3 12a9 9 0 1 0 3-6.7L3 8" /><path d="M3 3v5h5" /><path d="M12 7v5l3.5 2" /></>,
  settings: <><circle cx="12" cy="12" r="3" /><path d="M12 3.5v2.6M12 17.9v2.6M3.5 12h2.6M17.9 12h2.6M6 6l1.8 1.8M16.2 16.2 18 18M18 6l-1.8 1.8M7.8 16.2 6 18" /><circle cx="12" cy="12" r="6.2" /></>,
  "shield-check": <><path d="M12 3 5 5.8v5.4c0 4.6 3 7.6 7 9.3 4-1.7 7-4.7 7-9.3V5.8Z" /><path d="m9 11.8 2.2 2.2L15.4 9.8" /></>,
  eye: <><path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z" /><circle cx="12" cy="12" r="3" /></>,
  lock: <><rect x="5" y="11" width="14" height="9.5" rx="2" /><path d="M8 11V8a4 4 0 0 1 8 0v3" /><circle cx="12" cy="15.8" r="1.2" /></>,
  container: <><rect x="3" y="7" width="18" height="12" rx="1.5" /><path d="M7 7v12M11 7v12M15 7v12M19 7v12" /></>,
  box: <><path d="m12 3 8.5 4.7v9.6L12 22l-8.5-4.7V7.7Z" /><path d="m3.8 7.8 8.2 4.5 8.2-4.5M12 12.3V22" /></>,
  archive: <><rect x="3" y="4" width="18" height="5" rx="1" /><path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9" /><path d="M10 13h4" /></>,
  bot: <><rect x="5" y="9" width="14" height="10" rx="2.5" /><path d="M12 9V5M12 5h.01" /><circle cx="9.5" cy="14" r="0.6" fill="currentColor" /><circle cx="14.5" cy="14" r="0.6" fill="currentColor" /><path d="M9.5 17.2h5" /></>,
  "git-branch": <><circle cx="6" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" /><circle cx="18" cy="8" r="2.5" /><path d="M6 8.5v7M18 10.5c0 4-5 3.4-8.6 4.6" /></>,
  package: <><path d="m12 3 8.5 4.7v9.6L12 22l-8.5-4.7V7.7Z" /><path d="m3.8 7.8 8.2 4.5 8.2-4.5M12 12.3V22" /><path d="m7.6 5.4 8.5 4.7" /></>,
  globe: <><circle cx="12" cy="12" r="9" /><path d="M3 12h18M12 3c2.4 2.6 3.6 5.7 3.6 9S14.4 18.4 12 21c-2.4-2.6-3.6-5.7-3.6-9S9.6 5.6 12 3Z" /></>,
  hammer: <><path d="m13.5 4.5 6 6-2.7 2.7-6-6Z" /><path d="M13.5 4.5C11 2.8 7.6 3.4 5.5 5.8c2.4-.6 4.4-.1 6 1.4" /><path d="m11 12-6.7 6.7a1.8 1.8 0 0 0 2.5 2.5L13.5 14.5" /></>,
  radar: <><circle cx="12" cy="12" r="9" /><circle cx="12" cy="12" r="5" /><path d="M12 12 18.5 5.5" /><circle cx="12" cy="12" r="0.8" fill="currentColor" /></>,
  sparkles: <><path d="M11 4.5 12.4 9 17 10.4 12.4 11.8 11 16.3 9.6 11.8 5 10.4 9.6 9Z" /><path d="M18.5 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8Z" /></>,
  trash: <><path d="M4 7h16M9.5 7V4.5h5V7M6.5 7l1 13h9l1-13" /><path d="M10 11v5M14 11v5" /></>,
  undo: <><path d="M8.5 6 4.5 10l4 4" /><path d="M4.5 10H15a5 5 0 0 1 0 10h-3" /></>,
  "heart-pulse": <><path d="M12 20.5S4 15.5 4 9.8A4.6 4.6 0 0 1 12 7a4.6 4.6 0 0 1 8 2.8c0 5.7-8 10.7-8 10.7Z" /><path d="M6.5 12h3l1.5-3 2.5 5 1.5-2h2.5" /></>,
  code: <><path d="m8 7-5 5 5 5M16 7l5 5-5 5" /></>,
  "chevron-right": <path d="m9 5 7 7-7 7" />,
  "chevron-down": <path d="m5 9 7 7 7-7" />,
  x: <path d="M6 6l12 12M18 6 6 18" />,
  check: <path d="m4.5 12.5 5 5L19.5 7" />,
  info: <><circle cx="12" cy="12" r="9" /><path d="M12 11v5.5M12 7.8h.01" /></>,
  search: <><circle cx="11" cy="11" r="7" /><path d="m20.5 20.5-4.8-4.8" /></>,
  "hard-drive": <><path d="M4 13.5 6 5.5h12L20 13.5v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" /><path d="M4 13.5h4l1.5 2h5l1.5-2h4" /><circle cx="17.2" cy="17" r="0.6" fill="currentColor" /></>,
  folder: <><path d="M3 7a2 2 0 0 1 2-2h4l2 2.5h8A2 2 0 0 1 21 9.5V18a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" /></>,
  clock: <><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3.5 2" /></>,
  alert: <><path d="M12 4 2.8 20h18.4Z" /><path d="M12 10v4.5M12 17.4h.01" /></>,
  download: <><path d="M12 4v11M7 11l5 5 5-5" /><path d="M4.5 20h15" /></>,
  refresh: <><path d="M20 12a8 8 0 1 1-2.3-5.7M20 3.5V8h-4.5" /></>,
  calendar: <><rect x="4" y="5.5" width="16" height="15" rx="2" /><path d="M4 10h16M8.5 3.5v4M15.5 3.5v4" /></>,
  bell: <><path d="M6 16.5v-5a6 6 0 0 1 12 0v5l1.5 3h-15Z" /><path d="M10 20.5a2.2 2.2 0 0 0 4 0" /></>,
  zap: <path d="M13 2.5 4.5 13.5H11L9.8 21.5 18.5 10H12Z" />,
  database: <><ellipse cx="12" cy="5.5" rx="8" ry="3" /><path d="M4 5.5v13c0 1.7 3.6 3 8 3s8-1.3 8-3v-13" /><path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3" /></>,
  layers: <><path d="m12 3.5 9 4.8-9 4.8-9-4.8Z" /><path d="m4.5 13.5 7.5 4 7.5-4" /><path d="m4.5 17.5 7.5 4 7.5-4" /></>,
  file: <><path d="M7 3h7l4 4v13a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z" /><path d="M14 3v4h4" /></>,
};

export function Icon({
  name,
  size = 18,
  className,
}: {
  name: IconName;
  size?: number;
  className?: string;
}) {
  return (
    <svg
      className={className ? `icon ${className}` : "icon"}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {PATHS[name]}
    </svg>
  );
}

/** Category → icon. Colour comes from the verdict, never the icon. */
export function categoryIcon(category: string): IconName {
  switch (category) {
    case "docker_build_cache": return "layers";
    case "docker_image": return "container";
    case "docker_volume": return "database";
    case "docker_container": return "box";
    case "package_cache": return "package";
    case "node_modules": return "package";
    case "agent_state": return "bot";
    case "worktree": return "git-branch";
    case "next_build":
    case "next_cache": return "globe";
    case "build_output":
    case "rust_target": return "hammer";
    case "local_ci_cache":
    case "act_cache": return "zap";
    case "python_venv":
    case "python_cache": return "file";
    case "git": return "git-branch";
    default: return "folder";
  }
}
