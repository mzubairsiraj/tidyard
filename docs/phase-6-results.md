# Phase 6 — GUI v0.1 (Tauri 2 + React/TypeScript): results

Date: 2026-12-26 · Environment: Linux VM (node 24.22.1, npm 10.9.4,
rustc via `~/workspace/.cargo`), **no WebKitGTK/GTK system libraries**.

## What was built

```
crates/tidyard-app-api/   # GUI command layer (workspace member, tested)
app/
  src/                    # React + TS frontend (Vite)
    App.tsx               # Dashboard · Items · Item detail · Plan · Settings
    api.ts                # IPC boundary (+ labelled demo fallback in browser)
    types.ts              # mirrors of core serde JSON
    demo.ts               # demo data, browser-only, banner-labelled
  src-tauri/              # Tauri 2 shell (EXCLUDED from workspace, see below)
    src/lib.rs            # named commands → tidyard-app-api
    tauri.conf.json       # window, CSP, bundle, icon
    capabilities/         # capability-scoped IPC (events only)
```

**Screens:** Dashboard (accounted/reclaimable/free-space/growth cards,
category bars, top movers, scan notes) · Items (TanStack-virtualized
table, search, verdict filter, 5 sort orders, verdict badges) · Item
detail proof panel (reasons + pass/fail/unknown evidence) · Plan
(dry-run banner, safest-first actions with exact would-run commands,
caveats) · Settings (roots, min-age, budget, retention, toggles,
doctor diagnostics). Dark-first, rose `#F43F5E` accent; REMOVE = rose,
NEEDS-DECISION = amber, KEEP-ACTIVE = neutral (no green accent).

**IPC:** named commands only — `run_scan`, `cancel_scan`, `get_report`,
`get_config`, `save_config`, `run_doctor`. Frontend has no shell/fs/http
capability. Scans run via `spawn_blocking` (off UI thread) with
`scan-progress` stage events; cancel is honoured between stages (a walk
already in progress cannot be interrupted in v0.1 — cancelling then
discards the result rather than returning partial numbers).

## Structure decision: command layer as its own crate

`app/src-tauri` is **excluded from the Cargo workspace** because building
it needs OS webview libraries this VM lacks (`cargo check` fails in
`gdk-sys`: `gdk-3.0` not found; `npx tauri info` reports
`webkit2gtk-4.1: not installed`). Instead of leaving the GUI logic
untestable, all orchestration lives in **`crates/tidyard-app-api`**
(workspace member): `run_scan` (discover → plan → record history →
report, mirroring the CLI flow), `get_report`, `get_config`/`save_config`
(validated, atomic write), `run_doctor`, `disk_space` (Unix `statvfs`;
Windows returns `None` until Phase 7 — dashboard hides the header rather
than guessing). The Tauri shell is ~120 lines of delegation.

## Evidence

- **Parity (acceptance):** `crates/tidyard-app-api/tests/parity.rs` —
  GUI command layer vs the CLI's exact flow on a fixture yard: identical
  totals, category totals, per-item verdicts, plan actions/estimates;
  second scan diff = 0 growth; config save/load/validation round-trip.
- **Parity vs the real CLI binary:** fixture yard (backdated
  node_modules + npm cache) — `tidyard plan --json` and the GUI layer
  (`cargo run -p tidyard-app-api --example scan_dump`) both produced
  **2 actions, 28,672 B** estimated, identical action lists/commands;
  discovery totals 5 items / 32,000 B apparent / 45,056 B allocated.
- **Frontend build:** `npm run build` (strict `tsc --noEmit` + Vite)
  succeeds; bundle 294 kB JS (90 kB gzip). `vite preview` serves the
  built app (HTTP 200 for page + assets).
- **Tauri config:** `npx tauri info` parses `tauri.conf.json` (product,
  CSP, frontendDist, devUrl, React/Vite detected); only missing pieces
  are the VM's system libraries. `src-tauri` Rust passes `rustfmt`
  parsing; it has **not** been type-checked (needs GTK/WebKit or
  Windows) — Phase 7 must compile and launch it.
- **Workspace:** `cargo test --workspace` — **78 tests pass** (74 prior
  + 4 new app-api); clippy `-D warnings` clean; fmt clean.

## Dependencies & licenses

Frontend runtime: react/react-dom 19.3 (MIT), @tanstack/react-virtual
3.15 (MIT), @tauri-apps/api 2.13 (Apache-2.0 OR MIT). Build-time tree
(134 packages in lockfile): MIT 112, Apache-2.0 OR MIT 13 (Tauri CLI),
Apache-2.0 2 (typescript, baseline-browser-mapping), ISC 5,
BSD-3-Clause 1, CC-BY-4.0 1 (caniuse-lite data, build-time only).
All permissive. Rust: `libc` 0.2 (MIT OR Apache-2.0, already transitive)
added unix-only to app-api; Tauri 2 crates (MIT OR Apache-2.0) resolve in
`app/src-tauri/Cargo.lock` (committed) but were not compiled here.

## Not verified in this VM (Phase 7 checklist)

- Tauri shell compilation, app launch, WebView rendering, screenshot —
  needs WebKitGTK (Linux) or Windows/WebView2. **No screenshot is
  claimed for this gate.**
- Windows free-space (`GetDiskFreeSpaceExW`), Windows config/data paths
  in the GUI, installer bundling (MSI/NSIS), icon formats beyond PNG.
- Real-machine scan through the GUI vs CLI on Muhammad's yard.

## Commands

```sh
cd app
npm install
npm run dev            # frontend in browser, labelled demo data
npm run build          # strict TS + production bundle
npm run tauri dev      # real app (needs Tauri prerequisites)
npm run tauri build    # installer (Phase 7/8)
```


> Icon: `app/src-tauri/icons/icon.svg` is the committed source. Generate platform icons before bundling with `cd app && npx tauri icon src-tauri/icons/icon.svg` (generated PNG/ICO/ICNS are gitignored binaries).
