# v0.2 Phase 9 — Tray / background presence + update decision (D8): design note

Status: design written before implementation (2027-01-01), from
Phase 8 `72364e1`, on `feat/v0.2-phase-9-tray` (local only; nothing
pushed or published). Plan: `docs/v0.2-plan.md` §4 Phase 9,
decision D8.

## 1. The D8 decision, as proposed in the plan (reversible defaults)

Muhammad authorised autonomous v0.2 execution with the plan's
proposed defaults standing where he has not answered, except the
safety-rule decisions D5/D7. D8 is not a safety rule, so this phase
takes the plan's proposed branch and flags it for his review:

- **Minimal tray.** A tray icon while Tidyard runs, showing the
  last check's summary and the scheduled-check status, with
  Open / Check my disk / Cleaned items / Quit. The tray is a
  window onto Tidyard, not a daemon: it never scans on its own,
  never cleans, and does no periodic work (the Phase 6 scheduler
  owns periodic work). Closing the window still quits Tidyard
  unless the user explicitly turns on close-to-tray (below).
- **Auto-update route: manual check only in v0.2** (plan option
  (b)). "Check for updates" asks GitHub Releases what the latest
  published version is and tells the user plainly. Tidyard never
  downloads, installs, or replaces itself, and never checks in the
  background: the network request happens only when the user
  clicks the button or runs `tidyard update-check`. The signed
  Tauri updater (option (a)) stays deferred until there is a
  signing key, a published release process, and an installer to
  update — none of which exist yet (v0.1.0 publishing itself is
  still deferred). A silent updater without signed releases would
  be a supply-chain hole, not a feature; when releases are signed,
  (a) can replace (b) behind the same button.
- **Autostart opt-in only, off by default** (plan Phase 9). A
  "Start Tidyard when I sign in" toggle, off unless the user
  turns it on. Registration is per-user, never administrator:
  the HKCU `Run` key on Windows, a LaunchAgent plist on macOS, an
  XDG autostart `.desktop` file on Linux.
- **Single instance.** With close-to-tray, launching Tidyard again
  must bring the running window back, not open a second copy that
  could race the first on the cleaned-items store. The official
  `tauri-plugin-single-instance` (Apache-2.0 OR MIT, permissive
  under the project license rule) does this; a second launch
  focuses the existing window and exits. This also protects the
  default close-quits mode from accidental double windows.

Everything here is config or copy and reversible after Muhammad's
review; nothing touches a verdict, a proof, or a delete path.

## 2. Config (all defaults are the quiet ones)

Three new fields, schema version unchanged (additive, defaulted):

| Field | Default | Meaning |
|---|---|---|
| `show_tray_icon` | `true` | Show the tray icon while Tidyard runs. Turning it off hides the icon; Tidyard then behaves exactly as before this phase. |
| `close_to_tray` | `false` | Closing the window hides Tidyard to the tray instead of quitting. Quit stays one click away in the tray menu. |
| `start_at_login` | `false` | Start Tidyard when the user signs in (autostart registration, §5). |

Guard: close-to-tray only takes effect while the tray icon is
shown (`effective_close_to_tray = close_to_tray &&
show_tray_icon`, decided in core). Hiding the icon can never
strand a hidden, unreachable Tidyard; the Settings copy says so.
If the config file is unreadable, the shell falls back to these
defaults (tray shown, close quits) rather than refusing to start.

## 3. Tray state logic (core, unit-tested; shell only renders)

`tidyard-core::tray` owns every decision; the Tauri shell builds
the menu it is told to build:

- `TrayStatus` — plain summary line (last check: when, how much
  was Safe to clean, free space now; or "not checked yet"),
  scheduled-check line (registered cadence / not registered /
  could not tell — unknown is never reported as "off"),
  cleaned-items count when known, and the tooltip text.
- `tray_menu_items(&TrayStatus)` — the exact menu: two disabled
  status lines, separator, Open Tidyard, Check my disk,
  Cleaned items (with count when known), separator, Quit Tidyard.
- `close_action(&Config)` — `HideToTray` or `Quit`, with the §2
  guard inside.

Status data comes from the last recorded check (history DB latest
scan — the tray never triggers a scan to refresh itself), current
free space (`disk_space`), the cleaned-items count mirrored in
the history DB, and the Phase 6 schedule registration status.
Reading tray status is strictly read-only: it does not open the
executor (no store lock, no startup recovery), does not create
the history DB if none exists yet, and mutates nothing. The menu
is rebuilt at startup, after each scan/clean/settings save, and
when the window is shown again — never on a timer.

Menu actions: Open shows/focuses the window; Check my disk shows
the window and starts the normal check (same as the button);
Cleaned items shows the window on that screen; Quit exits for
real, including from the hidden state. Left-clicking the icon
opens the window; the menu is on right-click (Windows convention).

## 4. Update check (explicit action only; nothing downloaded)

`tidyard-core::update` owns the logic; the transport is injected
(same pattern as `CommandRunner` / `Notifier`):

- Endpoint: `GET https://api.github.com/repos/mzubairsiraj/tidyard/releases/latest`,
  unauthenticated, no cookies, `Accept: application/vnd.github+json`,
  a `tidyard/<version>` user agent. Nothing about the machine,
  disk, or user is sent — the request is identical for everyone.
- Transport: the system `curl` (ships with Windows 10+, macOS, and
  effectively every Linux), run with `-q` (ignore user curlrc),
  `--proto '=https'`, connect/total timeouts, a response-size cap,
  and no redirect following. Rationale: core deliberately has no
  TLS stack today (Docker HTTP is local and hand-rolled); adding
  rustls + a root store for one manual request would grow the
  binary and the audit surface, and the usual root bundle is
  MPL-2.0, outside the project's license allow-list. If `curl` is
  missing or the request fails, the result is a plain "could not
  check" plus the releases-page address — never a silent retry,
  never a background retry. The transport is a trait so tests
  inject canned responses; a hidden `--api-url` flag (https, or
  http on loopback only) exists for tests and mirrors.
- Result is a plain, structured answer: up to date / update
  available (version + release date + releases-page link) /
  this build is newer than the latest release / no release
  published yet (GitHub 404 — the honest state until v0.1.0
  publishes) / could not check (plain reason). Version comparison
  is numeric semver-ish (`v` prefix optional, prerelease sorts
  before its release); an unparseable tag is "could not check",
  never guessed. The release link is only trusted when it is
  exactly under `https://github.com/mzubairsiraj/tidyard/releases/`;
  anything else is replaced with the canonical releases address.
- Surfaces: Settings "Check for updates" button (app-api
  `check_for_updates`) and `tidyard update-check [--json]`
  (exit 0 for an answer, 1 when the check itself failed). No
  startup check, no scheduled check, no tray badge, no download,
  no install, no "remind me later" state. The current version is
  the workspace version (still 0.1.0 until the Phase 10 bump, so
  until then "up to date" is judged against 0.1.0).

## 5. Start at sign-in (autostart; opt-in, per-user, inspectable)

`tidyard-core::autostart` builds and applies registration plans,
mirroring the Phase 6 scheduler's plan/apply split:

- Windows: `reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Run
  /v Tidyard /t REG_SZ /d "\"<exe>\"" /f` (and `reg delete` /
  `reg query` for off/status). HKCU needs no administrator.
- macOS: `~/Library/LaunchAgents/dev.zubairsiraj.tidyard.plist`
  (`ProgramArguments` = the exe, `RunAtLoad` true).
- Linux: `~/.config/autostart/tidyard.desktop`.
- The registered program is the running app executable (CLI:
  `--exe` overrides, like `schedule install`). Paths containing
  quotes/control characters are refused, never escaped into
  something ambiguous.
- Saving Settings with the toggle changed applies the change and
  says plainly if it could not; `tidyard autostart status|on|off`
  is the CLI parity surface (dry-run by default, `--yes` applies,
  and applying also records `start_at_login` in config so the two
  never silently disagree). Status reports configured vs actually
  registered separately — a mismatch is shown, not hidden.
- Autostart only opens the window at sign-in. It does not scan,
  check for updates, or clean anything by itself (the app's
  existing on-launch check is the same one a manual launch runs;
  scheduled checks remain the scheduler's job). Combined with
  close-to-tray this is the "always there when the disk fills"
  setup; each half is separately opt-in.

## 6. What this phase deliberately does not do

- No background scanning, polling, or update checks; no telemetry.
- No silent or one-click self-update; no download of any kind.
- No tray notifications of its own (Phase 6 notifications stand).
- No "minimise to tray" interception — only the close button,
  and only when opted in.
- No administrator rights anywhere in this phase.

## 7. Verification shape

Core tray/update/autostart logic unit-tested (menu shape, close
guard, version comparison incl. prereleases, GitHub response
parsing incl. 404/rate-limit/garbage, autostart plan round-trips
with a fake runner and temp homes). App-api tests for tray status
composition, update check with injected transport, and the
settings-save autostart apply. CLI tests for `update-check`
(local loopback server; skipped only if `curl` is absent) and
`autostart` dry-run/status. Frontend build + plain tests.
Windows-gnu clippy/check for the workspace. The Tauri shell
cannot compile in the headless VM (no GTK/WebKit), so shell code
is written against the pinned Tauri 2.13 / single-instance 2.5
crate sources and stays thin; tray behaviour, close-to-tray,
single-instance focus, and the HKCU registration are
Windows-validation items for Muhammad, labelled unverified until
then.
