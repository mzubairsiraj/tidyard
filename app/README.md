# Tidyard app (Tauri 2 + React + TypeScript) — skeleton

Not scaffolded yet: Spike 1 is the scan engine, and the GUI is milestone 6
(v0.1 GUI, after core + CLI). This folder records the intended shape so the
core API stays GUI-friendly.

## Plan

- **Shell:** Tauri 2. The GUI renders in the OS webview (WebView2 on
  Windows); HTML/CSS/JS is bundled inside the app — no browser, server or
  internet required. React + TypeScript is only the UI library inside that
  shell; all scanning/safety logic stays in `tidyard-core`.
- **Layout when scaffolded** (via `npm create tauri-app`, React + TS + Vite
  template, then wired to the workspace):

  ```
  app/
    package.json          # skeleton below; real deps pinned at scaffold time
    src/                  # React frontend: dashboard, items table, plan view
    src-tauri/
      Cargo.toml          # depends on tidyard-core; joins the Cargo workspace
      src/main.rs         # Tauri commands wrapping tidyard-core calls
      tauri.conf.json
  ```

- **IPC contract:** capability-scoped Tauri commands only, e.g.
  `scan(root) -> ScanReport` (the exact struct the CLI emits with `--json`),
  later `classify(...)`, `plan(...)`. The frontend displays; it never
  decides. GUI numbers must be identical to CLI numbers for the same scan.
- **Frontend libraries (planned, all permissive):** React + TypeScript,
  TanStack Table + TanStack Virtual for the item table, ECharts or
  d3-hierarchy for the category treemap. Versions/licenses verified at
  scaffold time.
- **Screens:** Dashboard (free space, totals, growth, category bars) ·
  Items (virtualized table, verdicts + reasons) · Item detail (safety
  proof panel) · Plan (dry-run actions) · Settings (roots, budgets).
  Tray + notifications in v0.2.

## Why not scaffold now

`create-tauri-app` pulls a large npm dependency tree and the GUI cannot be
meaningfully tested until the classifier/plan exist. The `ScanReport` JSON
contract is already stable enough to build against when we get there.
