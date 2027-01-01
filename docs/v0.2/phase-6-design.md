# v0.2 Phase 6 — Budgets, scheduled checks, low-disk alerts: design note

Status: implemented on `feat/v0.2-phase-6-budgets-schedule` (local only;
design written before implementation, 2027-01-01, from Phase 5 `d262806`).
Plan: `docs/v0.2-plan.md` §4 Phase 6, decision **D3** (auto-clean
policy: default **off**). Local only; nothing pushed or published.

## 1. What ships

1. **Budgets in config**: the existing reclaimable threshold
   (`reclaimable_budget_bytes`, unset = that leg never alerts) plus a
   free-space floor (`free_space_floor_bytes`, default 20 GB, `0` =
   off; `free_space_floor_percent`, default 10, `0` = off) — the
   plan's "<10% or <20 GB, whichever first". Alert evaluation is one
   pure core function over injected disk space, so thresholds are
   unit-tested at their boundaries. Unknown free space never alerts
   on the low-disk leg (unknown is not proof) and is reported as
   unknown.
2. **`tidyard check [--scheduled]`**: discovery scan + dry-run plan +
   history snapshot + budget evaluation + a notification *decision*,
   with exit codes **0** ok / **2** alert (over the reclaimable
   threshold or below the free-space floor — extending the existing
   plan/report exit-2 meaning) / **1** error or partial failure
   (1 wins over 2). A manual `check` is read-only apart from its
   history snapshot: no purge, no auto-clean, no OS notification
   unless `--notify` is passed.
3. **Scheduled housekeeping** (`--scheduled`, what the OS scheduler
   runs): expiry purge of quarantine items past their put-back
   window (existing engine, audit-logged per item), then scan/plan/
   history, then the D3 auto-clean policy (below), then the
   notification decision, then a `scheduled-check` audit row
   summarising all of it. The kill switch
   (`reclaim_enabled = false` / `TIDYARD_NO_CLEAN`) makes purge and
   auto-clean skip with a plain reason; the check itself still runs
   and reports. A housekeeping failure (store locked, purge item
   failed) is reported and exits 1, but the scan/report/notification
   decision still happen — a scheduled run must never fail silently.
4. **OS scheduler registration** (`tidyard schedule
   install|uninstall|status`): Windows Task Scheduler (`schtasks`),
   macOS launchd LaunchAgent plist, Linux systemd user timer
   (default) or cron (`--backend cron`). Install/uninstall are
   **dry-run by default** — they print the exact commands and file
   contents and change nothing; `--yes` executes. Status is
   read-only and distinguishes registered / not registered / unknown
   (query failed) instead of guessing. Cadence: weekly (default,
   Monday 09:00) or daily, from config
   (`scheduled_check_cadence`, `scheduled_check_weekday`,
   `scheduled_check_time`), overridable per install with flags
   (flags are not persisted; the output says so). The registered
   command embeds the absolute `tidyard` exe path and the effective
   absolute `--config` path, visible in dry-run and status output.
5. **Low-disk / over-budget notification**: plain wording that opens
   review and never cleans — "Your disk is almost full. Tidyard
   found X that can be safely cleaned. Open Tidyard to review what
   can be cleaned. Nothing is cleaned from this notification."
   Delivery is an abstraction (`Notifier`): OS desktop command where
   available (`notify-send` on Linux, `osascript` on macOS,
   PowerShell balloon tip on Windows), falling back to appending to
   a plain log file (`<data dir>/notifications.log`, or
   `--notification-log <path>`) when the desktop command is missing
   or fails. The outcome (delivered / fell back / suppressed and
   why) is in the check report and audit row. No new dependency;
   no always-on process — the OS scheduler runs the check.
   `notifications_enabled = false` suppresses delivery (the
   decision is still reported).
6. **Auto-clean policy (D3), default OFF** (`auto_clean_enabled =
   false`): only a *scheduled* check may auto-clean, only when the
   policy is explicitly on, only Safe-to-clean **filesystem** items,
   only into quarantine (put-back window applies), never Docker,
   never worktrees, never Check-first, never agent history or the
   shared pnpm store. Selection is a core filter over plan actions
   (quarantine-move + REMOVE + eligible category + not
   D6-excluded); execution reuses the Phase 2 executor with the
   same preview-then-re-discover approval binding as
   `tidyard clean --yes`, so every item is re-proven immediately
   before it moves and anything unproven is skipped and reported.
   A notification follows every auto-clean run, and the batch is
   audit-logged (`auto-clean` summary plus the executor's per-item
   rows). Policy off (the default) or a manual check ⇒ **no clean
   mutation at all** — proven by tests. The expiry purge in §3 is
   not cleaning: it completes cleans the user already approved,
   after their undo window, and is gated by the kill switch.
7. **Settings UI**: free-space floor (GB + %), notification toggle,
   cadence/weekday/time, and the auto-clean toggle with the plain
   policy wording (off by default; Safe files only, into Cleaned
   items, never Docker/extra copies/Check-first, put back for N
   days, notified after every run). The GUI does **not** register
   the OS schedule itself in this phase: the scheduled command must
   run the `tidyard` CLI binary, and the desktop app does not yet
   bundle/locate a CLI helper, so registering the GUI exe would
   open a window weekly instead of checking. Settings shows the
   exact `tidyard schedule install` / `status` / `uninstall`
   commands instead. GUI registration lands with packaging
   (Phase 9/10). Home also surfaces the core budget evaluation
   (low-disk banner), decided in core, rendered by the frontend.

## 2. Safety rules carried in

- Unknown is never cleaned and never alerts as proven fact.
- Named Docker volumes / agent history / pnpm store: no auto-clean
  path exists (filter + executor re-proof both refuse).
- Notification can never clean; its only call to action is review.
- Scheduler registration is explicit opt-in, dry-run first,
  removable, and visible (`schedule status`).
- Every mutation audit-logged: purge (engine), auto-clean (per item
  + summary), scheduled check summary, schedule install/uninstall
  (best-effort after success; dry-run audits nothing and creates
  nothing).
- No new dependencies. Scheduler/notification OS commands are
  constructed as pure data (program + args / file contents) and
  unit-tested per OS from any host; execution goes through an
  injected command runner so tests never touch the real scheduler.

## 3. Honest limits

- Windows `schtasks` registration and the PowerShell balloon
  notification, and macOS launchd registration/`osascript`, are
  constructed and unit-tested but **runtime-unverified** until
  Muhammad's Windows validation (commands documented in the gate
  report). Linux systemd/cron paths are exercised against PATH
  shims in tests, not the real user manager.
- Quarantining frees 0 bytes now (same-volume rename); an auto-clean
  notification says space frees after the put-back window or
  delete-now, never that the disk already has room.
- Exit code 2 from a scheduled run means "alert", not "check
  failed"; Task Scheduler/systemd will show it as the last result.
  Documented in CLI help.
- Free space is measured on the volume holding the first configured
  root (else home) — one volume, stated in the report; other
  volumes are not monitored in this phase.

## 4. Review fixes (H1–H2, M1–M4, L1–L3)

- **H1** Scheduler paths with control characters (or non-UTF-8)
  are refused for every backend — a newline would inject extra
  unit/crontab/plist lines. systemd quoting doubles `$` (`$$`)
  as well as `%`. A double quote (or trailing backslash) in the
  exe/config path is refused for Windows Task Scheduler, whose
  `/TR` value cannot embed one safely. Adversarial-path tests
  cover all four backends.
- **H2** `schedule install` embeds `--config` only when a config
  file exists (explicit or default); a missing default is omitted
  with a warning, so scheduled runs use defaults and pick up a
  config created later. A missing/non-file exe warns in dry-run
  and is refused with `--yes`.
- **M1** Install output, Settings, README, safety model and help
  disclose that scheduled checks delete expired cleaned items
  for good even when auto-clean is off (kill switch excepted),
  and a purge notifies even with no alert.
- **M2** Discovery errors, history-recording failure and purge
  failures/problems/warnings are partial failures: exit 1,
  plain problem lines in human output, `partial_failure` +
  `problems` in JSON. Unknown free space never reads "all good".
- **M3** Purge and auto-clean failures (including store-open
  failure) trigger a notification with plain failure wording.
- **M4** Malformed crontab markers (unterminated, stray END,
  duplicate/nested/empty/multi-line blocks) refuse install and
  uninstall with no crontab write; status reports unknown.
- **L1** A failed install/uninstall rolls back completed steps
  (files restored to prior contents, timer/job/task state
  reversed, crontab restored) and surfaces rollback failures.
  Unload/disable steps forgive only "not registered anyway";
  other failures surface. Status parses active state honestly
  (Windows Disabled, launchd state) — unknown is never assumed
  active.
- **L2** Windows runs absolute `System32\schtasks.exe` /
  `powershell.exe`; every OS command has a 30s timeout that
  stops the whole process tree.
- **L3** Auto-clean `considered` counts only approved candidates
  submitted to the executor (0 when it did not run);
  quarantined + skipped + failed accounts for exactly them.
