# Next episode plan — after Windows validation (2026-12-29)

Status entering this plan: validation steps 1–7 passed on Muhammad's
Windows machine (68 tests green after one test-separator fix, doctor
healthy, Docker Desktop pipe/context live, allocated/hardlink math
exact, worktrees + plan + report correct on real data). Step 8 so
far only reached the browser demo-data UI; the native Tauri window
and Step 9 installer are still unverified. Muhammad's verdict on the
current UI: "completely AI slop" — redesign it properly before any
release.

## Phase A — Finish validation (Muhammad, short)
1. Run `npm run tauri dev` from `app/` and confirm the native
   Tidyard window opens (not a browser tab; demo-data banner must be
   absent, real config path shown). Screenshot Dashboard after scan.
2. Step 9: `npm run tauri build`, install MSI/NSIS, first run from
   Start menu, note SmartScreen/WebView2 behaviour.

## Phase B — UI redesign with unslop
Use https://github.com/heydamir/unslop (CC BY 4.0 — credit Damir
Sokolovsky, link the repo) as the design skill for the pass:
1. Audit first: list slop signs in current UI (generic dark cards,
   emoji/leaf logo in green despite rose accent, shouty copy,
   uneven spacing, demo-data leakage into first impression).
2. Direction from the product: a proof-first storage tool for
   agentic coding — character, the one/two colour moments (rose
   reserved for REMOVE/reclaim), a signature detail (evidence/proof
   panel as the hero element).
3. Passes in unslop order: spacing, colour, icons, copy, type,
   layout, details, visuals, motion. All four screens (Dashboard,
   Items, Plan, Settings) + item detail.
4. No safety logic moves into the frontend; GUI/CLI parity tests
   must stay green; frontend build clean.
5. Muhammad reviews screenshots before/after; iterate once.

## Phase C — Validation findings fixes
1. Windows scan performance: 721k files took 80–89 s (per-file
   handle opens for hardlink identity). Narrow identity checks
   (e.g. only where link count can matter), re-measure target:
   same tree well under 30 s, totals unchanged.
2. Docker build-cache reclaimable discrepancy: Tidyard 13.2 GiB vs
   Docker 10.82 GB — align with Docker's definition or document why
   ours differs, with a fixture test.
3. vhdx note text wrapping (stretched spaces) in plan output.
4. Agent-active detection design (process cwd where supported,
   agent session-file activity, recent-mtime signal) — design +
   proof spike only; enabling Windows REMOVE stays a separate
   safety-rule decision for Muhammad.

## Phase D — Release decision (Muhammad's go)
1. Re-run local CI (`scripts/ci-local.sh`) all green.
2. Decide: publish v0.1.0 (tag + GitHub Release + installer),
   reserve crates.io `tidyard`, add manual-only workflow file via
   web UI.
3. README screenshots from the redesigned UI.

## Phase E — v0.2 safe reclaim (separate plan + approval)
Quarantine move/manifest/restore, Docker prune via API (never named
volumes), worktree removal via git (never --force), budgets,
scheduling, guided vhdx compaction. Each destructive feature gets
its own proof spike and explicit approval before execution.

**Update 2027-01-01:** UI round 3 (plain-language simplification for
non-technical AI-agent users) accepted by Muhammad. Phase A validation
and Phase D publish deferred to later at his direction — deferred, not
cancelled; both remain release gates. The full v0.2 implementation
plan now lives in **`docs/v0.2-plan.md`** (10 phases: quarantine
engine → filesystem reclaim → Docker reclaim → worktree removal →
plain-language approval UX → budgets/scheduling/alerts → agent-active
signals → guided vhdx compaction → tray/auto-update decision →
hardening/release), with safety non-negotiables, per-phase gates, and
the decision list for Muhammad (§10 there). Phase E execution follows
that plan once approved.

Order: A → B → C → D → E. B and C can interleave; D waits for A+B+C.
