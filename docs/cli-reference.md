# Tidyard CLI reference

Generated from `tidyard --help` output; regenerate when commands change.

## tidyard --help

```text
Tidyard accounts for dev-machine storage (Docker, local CI, worktrees, caches) and reclaims only what it can prove safe, into a reversible quarantine. Scanning is always read-only; cleaning is dry-run unless you pass --yes.

Usage: tidyard <COMMAND>

Commands:
  scan          Scan (read-only) and report where the space went. With a path: scan that directory. With --discover (or no path and roots configured): unified discovery over configured roots, known agent/cache locations and Docker, as one item list
  plan          Dry-run reclaim plan (read-only): classified items, ordered actions that WOULD run in v0.2, estimated bytes. Deletes nothing
  report        Report from history: latest scan totals (by category/project/ agent) + diff vs the previous scan. Exit code 2 when the reclaimable estimate exceeds the configured budget (reclaimable_budget_bytes; unset = never)
  config        Show effective config or its file path
  doctor        Read-only environment diagnostics: git, Docker reachability, config validity, history data dir, configured roots
  docker        Report Docker disk usage (read-only): images, containers, volumes and build cache, with reclaimable estimates and safety labels. Honours DOCKER_HOST
  worktrees     Classify a repo's git worktrees (read-only): REMOVE only when clean + merged + fully pushed + no ignored files of value. Never fetches; remote state is as of the last fetch
  clean         Clean Safe-to-clean filesystem items into quarantine (reversible: put them back with `tidyard quarantine restore`). DRY-RUN by default: without --yes nothing is moved. With --yes, only Safe items are approved, and each one is checked again immediately before it is cleaned. Check-first items, AI agent history, and the shared pnpm store are never cleaned by this command. When roots are given, only items inside those roots are in scope — known cache locations elsewhere are labelled out of scope and left alone. Approval binds to the ids previewed Safe in the same run: --yes previews, re-discovers, and approves only ids that were Safe in the preview and are still Safe after re-discovery (run the dry-run first, or pass --only <id>, to bind approval to a list you have seen)
  quarantine    Cleaned items waiting in quarantine: list them, put one back, delete one for good now, or permanently delete the ones whose put-back window expired
  check         Check budgets and free space: scan + dry-run plan + history, then judge the reclaimable threshold and the free-space floor. Exit 2 when either alerts, 1 on error/partial failure, 0 otherwise. A manual check cleans nothing and sends no notification unless --notify is passed
  schedule      Register, remove or inspect the scheduled check with the OS scheduler (Windows Task Scheduler, macOS launchd, Linux systemd user timer or cron). Install/uninstall are DRY-RUN by default: they show the exact commands and files and change nothing until you pass --yes
  history       Plain history of everything Tidyard cleaned, skipped, put back or deleted for good (the audit log). Read-only
  vhdx          Docker/Linux disk files (vhdx) on Windows: why cleaning inside Docker does not shrink the file, where the files are, how big they are, and the guided compaction steps. Read-only: Tidyard never compacts these files itself and never asks for administrator rights. `tidyard vhdx compact` shows the exact steps (dry-run); preparing the script you run yourself as administrator needs both --yes and --admin-understood
  update-check  Check whether a newer Tidyard release is published. This is the only Tidyard command that talks to the network, and only when you run it: one unauthenticated request to the GitHub Releases API. Tidyard never checks in the background, never downloads anything, and never installs updates by itself — it tells you the latest version and where to get it. Exit 0 when GitHub answered (including "no release published yet"), 1 when the check itself failed
  autostart     Start Tidyard when you sign in (opt-in, off by default, per-user — never administrator). Status is read-only; on/off are DRY-RUN by default and show exactly what would be registered until you pass --yes. Applying also records start_at_login in config so Settings and the registration agree. Autostart only opens the window; scheduled checks stay with `tidyard schedule`
  help          Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version

Examples:
  tidyard scan ~/projects
  tidyard scan --discover --json
  tidyard plan ~/projects
  tidyard check                     (budgets + low-disk check; cleans nothing)
  tidyard check --scheduled         (what the OS scheduler runs)
  tidyard schedule install          (dry-run: show the registration)
  tidyard schedule install --yes    (register the scheduled check)
  tidyard schedule status
  tidyard clean ~/projects          (dry-run: shows what would be cleaned)
  tidyard clean ~/projects --yes    (clean Safe items into quarantine)
  tidyard clean --docker            (dry-run: Docker items that cannot be put back)
  tidyard clean --docker --yes --irreversible  (delete them for good)
  tidyard clean ~/projects --worktrees          (dry-run: extra project copies)
  tidyard clean ~/projects --worktrees --yes --irreversible  (remove Safe copies; branch stays)
  tidyard quarantine list
  tidyard quarantine restore <uid>
  tidyard report --by project
  tidyard docker
  tidyard vhdx                      (Docker/Linux disk files, guided compaction)
  tidyard vhdx compact              (dry-run: exact steps + script, writes nothing)
  tidyard update-check              (ask GitHub for the latest release; downloads nothing)
  tidyard autostart status          (does Tidyard start when you sign in?)
  tidyard worktrees ~/projects/repo
  tidyard doctor

Exit codes: 0 ok · 1 error or partial failure · 2 alert: reclaimable estimate over the configured threshold and/or free space below the configured floor (plan/report/check).
```

## tidyard scan --help

```text
Scan (read-only) and report where the space went. With a path: scan that directory. With --discover (or no path and roots configured): unified discovery over configured roots, known agent/cache locations and Docker, as one item list

Usage: tidyard scan [OPTIONS] [PATH]

Arguments:
  [PATH]  Directory to scan (omit for discovery / current directory)

Options:
      --discover           Discover configured roots + known locations + Docker as items
      --config <CONFIG>    Config file (default: OS config dir; see `tidyard config path`)
      --no-docker          Skip Docker during discovery
      --no-history         Do not record this scan in the history DB
      --json               Emit the full report as JSON
      --top <TOP>          How many top directories/files/items to list [default: 20]
      --threads <THREADS>  Walker threads (0 = automatic) [default: 0]
  -h, --help               Print help
```

## tidyard plan --help

```text
Dry-run reclaim plan (read-only): classified items, ordered actions that WOULD run in v0.2, estimated bytes. Deletes nothing

Usage: tidyard plan [OPTIONS] [ROOTS]...

Arguments:
  [ROOTS]...  Roots to discover (override config roots; omit to use config)

Options:
      --discover         Discover configured roots + known locations + Docker (default)
      --config <CONFIG>  Config file (default: OS config dir; see `tidyard config path`)
      --no-docker        Skip Docker during discovery
      --no-history       Do not record this scan/plan in the history DB
      --json             Emit the plan as JSON
      --top <TOP>        How many actions to list in human output [default: 50]
  -h, --help             Print help
```

## tidyard report --help

```text
Report from history: latest scan totals (by category/project/ agent) + diff vs the previous scan. Exit code 2 when the reclaimable estimate exceeds the configured budget (reclaimable_budget_bytes; unset = never)

Usage: tidyard report [OPTIONS]

Options:
      --by <BY>          Group latest totals by category, project or agent [default: category] [possible values: category, project, agent]
      --history          List recorded scans instead of the latest report
      --config <CONFIG>  Config file (default: OS config dir; see `tidyard config path`)
      --json             Emit the report as JSON
      --top <TOP>        How many diff entries to list in human output [default: 10]
  -h, --help             Print help
```

## tidyard config --help

```text
Show effective config or its file path

Usage: tidyard config <COMMAND>

Commands:
  show  Print the effective config as TOML (defaults filled in)
  path  Print the config file path
  help  Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## tidyard check --help

```text
Check budgets and free space: scan + dry-run plan + history, then judge the reclaimable threshold and the free-space floor. Exit 2 when either alerts, 1 on error/partial failure, 0 otherwise. A manual check cleans nothing and sends no notification unless --notify is passed.

With --scheduled (what the OS scheduler runs): first deletes for good any cleaned items whose put-back window expired (audit-logged), then checks, then — only if automatic cleaning was explicitly turned on in config (auto_clean_enabled, off by default) — moves Safe-to-clean files into Cleaned items where they can be put back. Docker things, extra project copies and Check-first items are never auto-cleaned. A plain notification follows an alert, an automatic-cleaning run, expired items deleted for good, or a housekeeping problem; it only opens review and never cleans anything itself. Note the expiry deletion happens even when automatic cleaning is off (unless cleaning is turned off entirely).

Usage: tidyard check [OPTIONS] [ROOTS]...

Arguments:
  [ROOTS]...
          Roots to discover (override config roots; omit to use config)

Options:
      --scheduled
          Run as the scheduled check: expiry housekeeping, notification delivery, and automatic cleaning only if explicitly enabled in config (default off)

      --config <CONFIG>
          Config file (default: OS config dir; see `tidyard config path`)

      --no-docker
          Skip Docker during discovery

      --no-history
          Do not record this check in the history DB

      --notify
          Send the notification on a manual check too (scheduled checks notify by default when they alert)

      --no-notify
          Never send a notification for this run (the decision is still reported)

      --notification-log <NOTIFICATION_LOG>
          Write the notification to this log file instead of the desktop (headless machines and testing)

      --json
          Emit the check report as JSON

      --top <TOP>
          How many plan actions to list in human output
          
          [default: 20]

  -h, --help
          Print help (see a summary with '-h')
```

## tidyard schedule --help

```text
Register, remove or inspect the scheduled check with the OS scheduler (Windows Task Scheduler, macOS launchd, Linux systemd user timer or cron). Install/uninstall are DRY-RUN by default: they show the exact commands and files and change nothing until you pass --yes

Usage: tidyard schedule <COMMAND>

Commands:
  install    Register `tidyard check --scheduled` with the OS scheduler. Dry-run by default; --yes actually registers it. Cadence defaults come from config (weekly, Monday 09:00); flags override for this registration only and are not saved. Each scheduled check deletes for good any cleaned items whose put-back window has ended — even when automatic cleaning is off — unless cleaning is turned off entirely, and notifies you when it does
  uninstall  Remove the scheduled check from the OS scheduler. Dry-run by default; --yes actually removes it
  status     Show whether the scheduled check is registered (read-only). Exit 0 when the OS answered, 1 when Tidyard could not tell
  help       Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## tidyard schedule install --help

```text
Register `tidyard check --scheduled` with the OS scheduler. Dry-run by default; --yes actually registers it. Cadence defaults come from config (weekly, Monday 09:00); flags override for this registration only and are not saved. Each scheduled check deletes for good any cleaned items whose put-back window has ended — even when automatic cleaning is off — unless cleaning is turned off entirely, and notifies you when it does

Usage: tidyard schedule install [OPTIONS]

Options:
      --yes                Actually register it (default is a dry-run that changes nothing)
      --cadence <CADENCE>  daily or weekly (default: config scheduled_check_cadence) [possible values: daily, weekly]
      --weekday <WEEKDAY>  Weekday for weekly checks, monday..sunday (default: config)
      --time <TIME>        Local time of day, HH:MM 24-hour (default: config)
      --backend <BACKEND>  Linux only: systemd (default) or cron [possible values: systemd, cron]
      --exe <EXE>          Path to the tidyard program the scheduler should run (default: this program)
      --config <CONFIG>    Config file the scheduled check should use (default: OS config dir; embedded in the registration)
      --json               Emit as JSON
  -h, --help               Print help
```

## tidyard schedule uninstall --help

```text
Remove the scheduled check from the OS scheduler. Dry-run by default; --yes actually removes it

Usage: tidyard schedule uninstall [OPTIONS]

Options:
      --yes                Actually remove it (default is a dry-run that changes nothing)
      --backend <BACKEND>  Linux only: systemd (default) or cron [possible values: systemd, cron]
      --config <CONFIG>    Config file (default: OS config dir)
      --json               Emit as JSON
  -h, --help               Print help
```

## tidyard schedule status --help

```text
Show whether the scheduled check is registered (read-only). Exit 0 when the OS answered, 1 when Tidyard could not tell

Usage: tidyard schedule status [OPTIONS]

Options:
      --backend <BACKEND>  Linux only: systemd (default) or cron [possible values: systemd, cron]
      --config <CONFIG>    Config file (default: OS config dir)
      --json               Emit as JSON
  -h, --help               Print help
```

## tidyard clean --help

```text
Clean Safe-to-clean filesystem items into quarantine (reversible: put them back with `tidyard quarantine restore`). DRY-RUN by default: without --yes nothing is moved. With --yes, only Safe items are approved, and each one is checked again immediately before it is cleaned. Check-first items, AI agent history, and the shared pnpm store are never cleaned by this command. When roots are given, only items inside those roots are in scope — known cache locations elsewhere are labelled out of scope and left alone. Approval binds to the ids previewed Safe in the same run: --yes previews, re-discovers, and approves only ids that were Safe in the preview and are still Safe after re-discovery (run the dry-run first, or pass --only <id>, to bind approval to a list you have seen).

With --worktrees: remove Safe extra project copies (git worktrees) instead. A copy is Safe only when it is clean, merged, fully pushed, and holds no files that exist only there. Removing it deletes that copy for good — there is no undo and no quarantine for it — but the work itself is saved online and the branch stays, so the copy can be made again from the branch. Build folders inside the copy (like node_modules or target) are deleted for good and will need to be rebuilt. Dry-run by default; removing copies needs BOTH --yes and --irreversible (the copy has no undo), and each Safe copy is checked again immediately before it is removed. Your main copy, locked copies, and copies holding files like .env are never removed.

With --docker: clean Safe Docker items instead (old build leftovers, unnamed images, stopped containers, unnamed saved data). Docker cleaning CANNOT be put back — there is no quarantine for it. It is a dry-run unless you pass BOTH --yes and --irreversible. Named Docker volumes (saved app data with a name) are never deleted, in any mode. Each item is checked again with Docker immediately before it is deleted; anything in use is skipped.

Usage: tidyard clean [OPTIONS] [ROOTS]...

Arguments:
  [ROOTS]...
          Roots to discover (override config roots; omit to use config). Not used with --docker (Docker has no folder scope). With --worktrees these are the folders to look for projects in; a Safe extra copy of a project found there may sit beside the project, outside the root

Options:
      --yes
          Actually clean the Safe items (default is a dry-run). With --docker or --worktrees, --yes alone is refused: --irreversible is also required

      --docker
          Clean Docker items instead of filesystem items. Dry-run by default; see --irreversible

      --worktrees
          Remove Safe extra project copies (git worktrees) instead of filesystem items. Dry-run by default; --yes together with --irreversible removes them for good (branch stays, build folders inside must be rebuilt — see the long help)

      --irreversible
          I understand this cannot be put back: deleted Docker items are gone for good with no undo, and a removed extra project copy is gone for good too (its branch stays, build folders inside must be rebuilt). Required together with --yes to actually delete Docker items or remove extra copies; on its own it still only dry-runs

      --only <ONLY>
          Only clean this item id (repeatable; ids from `tidyard plan --json`)

      --config <CONFIG>
          Config file (default: OS config dir; see `tidyard config path`)

      --json
          Emit the clean report as JSON

      --top <TOP>
          How many items to list per group in human output
          
          [default: 50]

  -h, --help
          Print help (see a summary with '-h')
```

## tidyard quarantine --help

```text
Cleaned items waiting in quarantine: list them, put one back, delete one for good now, or permanently delete the ones whose put-back window expired

Usage: tidyard quarantine <COMMAND>

Commands:
  list           List cleaned items that can still be put back
  restore        Put one cleaned item back where it came from (never overwrites)
  delete-now     Permanently delete one cleaned item now, before its put-back window expires. This cannot be put back. Without --yes it only explains and deletes nothing
  purge-expired  Permanently delete cleaned items whose put-back window expired
  help           Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## tidyard quarantine list --help

```text
List cleaned items that can still be put back

Usage: tidyard quarantine list [OPTIONS]

Options:
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard quarantine restore --help

```text
Put one cleaned item back where it came from (never overwrites)

Usage: tidyard quarantine restore [OPTIONS] <UID>

Arguments:
  <UID>  Quarantine uid from `tidyard quarantine list`

Options:
      --keep-both        If something new is at the original place, restore beside it
      --create-parent    Recreate the original folder if it is missing
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard quarantine delete-now --help

```text
Permanently delete one cleaned item now, before its put-back window expires. This cannot be put back. Without --yes it only explains and deletes nothing

Usage: tidyard quarantine delete-now [OPTIONS] <UID>

Arguments:
  <UID>  Quarantine uid from `tidyard quarantine list`

Options:
      --yes              I understand this deletes the item for good, with no undo
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard quarantine purge-expired --help

```text
Permanently delete cleaned items whose put-back window expired

Usage: tidyard quarantine purge-expired [OPTIONS]

Options:
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard history --help

```text
Plain history of everything Tidyard cleaned, skipped, put back or deleted for good (the audit log). Read-only

Usage: tidyard history [OPTIONS]

Options:
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON (every audit row, including technical ones; --top does not cap JSON export)
      --top <TOP>        How many entries to list in human output (the cap is disclosed in the output) [default: 50]
  -h, --help             Print help
```

## tidyard docker --help

```text
Report Docker disk usage (read-only): images, containers, volumes and build cache, with reclaimable estimates and safety labels. Honours DOCKER_HOST

Usage: tidyard docker [OPTIONS]

Options:
      --json       Emit the full report as JSON
      --top <TOP>  How many top items per type to list [default: 20]
  -h, --help       Print help
```

## tidyard worktrees --help

```text
Classify a repo's git worktrees (read-only): REMOVE only when clean + merged + fully pushed + no ignored files of value. Never fetches; remote state is as of the last fetch

Usage: tidyard worktrees [OPTIONS] [PATH]

Arguments:
  [PATH]  Any path inside the repo (defaults to current directory) [default: .]

Options:
      --json  Emit the full report as JSON
  -h, --help  Print help
```

## tidyard doctor --help

```text
Read-only environment diagnostics: git, Docker reachability, config validity, history data dir, configured roots

Usage: tidyard doctor [OPTIONS]

Options:
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit checks as JSON
  -h, --help             Print help
```

## tidyard vhdx --help

```text
Docker/Linux disk files (vhdx) on Windows: why cleaning inside Docker does not shrink the file, where the files are, how big they are, and the guided compaction steps. Read-only: Tidyard never compacts these files itself and never asks for administrator rights. `tidyard vhdx compact` shows the exact steps (dry-run); preparing the script you run yourself as administrator needs both --yes and --admin-understood

Usage: tidyard vhdx [OPTIONS] [COMMAND]

Commands:
  compact  Guided compaction: DRY-RUN by default — shows the exact steps and the exact script, writes nothing, runs nothing. With BOTH --yes and --admin-understood, Tidyard writes the script file (audit-logged) for you to read and run yourself from an administrator PowerShell. Tidyard never runs it, never elevates, and never closes Docker/WSL for you. Either flag on its own is refused
  help     Print this message or the help of the given subcommand(s)

Options:
      --root <ROOTS>  Look here instead of the usual Windows locations (repeatable; for a Docker data folder moved to another drive)
      --json          Emit the report as JSON
  -h, --help          Print help
```

## tidyard vhdx compact --help

```text
Guided compaction: DRY-RUN by default — shows the exact steps and the exact script, writes nothing, runs nothing. With BOTH --yes and --admin-understood, Tidyard writes the script file (audit-logged) for you to read and run yourself from an administrator PowerShell. Tidyard never runs it, never elevates, and never closes Docker/WSL for you. Either flag on its own is refused

Usage: tidyard vhdx compact [OPTIONS]

Options:
      --dry-run                  Show the exact steps and script; write nothing (this is also the default without --yes)
      --yes                      Prepare the script file (needs --admin-understood too)
      --admin-understood         I understand Tidyard only writes a script and I run it myself as administrator, after quitting Docker Desktop and backing up anything that matters
      --only <ONLY>              Only compact this disk file (a path from `tidyard vhdx`)
      --script-out <SCRIPT_OUT>  Where to write the script (default: Tidyard's data folder; an existing file is never overwritten)
      --root <ROOTS>             Look here instead of the usual Windows locations (repeatable)
      --config <CONFIG>          Config file (default: OS config dir)
      --json                     Emit as JSON
  -h, --help                     Print help
```

## tidyard update-check --help

```text
Check whether a newer Tidyard release is published. This is the only Tidyard command that talks to the network, and only when you run it: one unauthenticated request to the GitHub Releases API. Tidyard never checks in the background, never downloads anything, and never installs updates by itself — it tells you the latest version and where to get it. Exit 0 when GitHub answered (including "no release published yet"), 1 when the check itself failed

Usage: tidyard update-check [OPTIONS]

Options:
      --json  Emit the result as JSON
  -h, --help  Print help
```

## tidyard autostart --help

```text
Start Tidyard when you sign in (opt-in, off by default, per-user — never administrator). Status is read-only; on/off are DRY-RUN by default and show exactly what would be registered until you pass --yes. Applying also records start_at_login in config so Settings and the registration agree. Autostart only opens the window; scheduled checks stay with `tidyard schedule`

Usage: tidyard autostart <COMMAND>

Commands:
  status  Show whether Tidyard starts when you sign in: what config says and what is actually registered (read-only)
  on      Register Tidyard to start when you sign in. Dry-run by default; --yes actually registers it
  off     Remove the start-at-sign-in registration. Dry-run by default; --yes actually removes it
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## tidyard autostart status --help

```text
Show whether Tidyard starts when you sign in: what config says and what is actually registered (read-only)

Usage: tidyard autostart status [OPTIONS]

Options:
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard autostart on --help

```text
Register Tidyard to start when you sign in. Dry-run by default; --yes actually registers it

Usage: tidyard autostart on [OPTIONS]

Options:
      --yes              Actually register it (default is a dry-run that changes nothing)
      --exe <EXE>        Path to the Tidyard app program to start (default: tidyard-app next to this program)
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```

## tidyard autostart off --help

```text
Remove the start-at-sign-in registration. Dry-run by default; --yes actually removes it

Usage: tidyard autostart off [OPTIONS]

Options:
      --yes              Actually remove it (default is a dry-run that changes nothing)
      --config <CONFIG>  Config file (default: OS config dir)
      --json             Emit as JSON
  -h, --help             Print help
```
