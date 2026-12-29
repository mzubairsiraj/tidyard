# Tidyard app (Tauri 2 + React + TypeScript)

The desktop GUI. Tauri renders it in the OS webview (WebView2 on Windows);
HTML/CSS/JS is bundled inside the app — no browser, server or internet
required. React + TypeScript is only the UI library inside that shell;
all scanning/safety logic stays in Rust.

## Layout

```
app/
  package.json / package-lock.json
  index.html, vite.config.ts, tsconfig.json
  src/                  # React frontend (display only)
    App.tsx             # Dashboard · Items · Item detail · Plan · Settings
    api.ts              # IPC boundary (+ labelled demo fallback in browser)
    types.ts            # mirrors of core serde JSON
    demo.ts             # browser-only demo data, banner-labelled
  src-tauri/            # Tauri 2 shell — EXCLUDED from the Cargo workspace
    src/lib.rs          # named commands delegating to tidyard-app-api
    tauri.conf.json     # window, CSP, bundle
    capabilities/       # capability-scoped IPC (events only)
    icons/icon.png
crates/tidyard-app-api/ # GUI command layer (workspace member, tested)
```

## Why src-tauri is excluded from the workspace

Building the shell needs OS webview libraries (WebKitGTK on Linux,
WebView2 on Windows) that headless CI/VMs may lack. The command layer
therefore lives in `crates/tidyard-app-api`, where it is unit-tested
headlessly — including a parity test proving GUI numbers equal CLI
numbers on the same fixture yard. The shell itself is thin delegation.

## IPC contract

Named commands only; the frontend has no shell/filesystem/network access:

| Command | Returns |
|---|---|
| `run_scan(request)` | discovery + dry-run plan + disk space + history report |
| `cancel_scan()` | honoured between scan stages |
| `get_report(group_by)` | history report + diff vs previous scan |
| `get_config()` / `save_config(config)` | validated, atomic config write |
| `run_doctor()` | read-only environment diagnostics |

Progress is emitted as `scan-progress` stage events. Scans run off the
UI thread.

## Develop / build

Requires Node 20+ and, for the real app, the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)
(WebKitGTK on Linux; WebView2 + MSVC on Windows) plus a Rust toolchain.

```sh
cd app
npm install
npm run dev          # frontend in a browser with labelled demo data
npm run build        # strict TypeScript + production bundle (dist/)
npm run tauri dev    # real desktop app, live scans
npm run tauri build  # installer bundle
```

Design: surveyor's ledger — graphite neutrals, quiet chrome, rose `#F43F5E` reserved for reclaimable bytes only (see `docs/ui-redesign.md`). REMOVE = rose,
NEEDS-DECISION = amber, KEEP-ACTIVE = neutral. Tray + notifications are
v0.2. See `docs/phase-6-results.md` for build/test evidence and what
remains for Windows validation (Phase 7).


> Icon: `app/src-tauri/icons/icon.svg` is the committed source. Generate platform icons before bundling with `cd app && npx tauri icon src-tauri/icons/icon.svg` (generated PNG/ICO/ICNS are gitignored binaries).
