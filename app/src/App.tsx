import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  cancelCleanup,
  checkForUpdates,
  cancelScan,
  deleteCleanedItemNow,
  executeCleanup,
  getAuditHistory,
  getAutostartInfo,
  getConfig,
  getVhdxReport,
  isTauri,
  listCleanedItems,
  listenTrayActions,
  prepareVhdxCompact,
  restoreCleanedItem,
  runDoctor,
  runScan,
  saveConfig,
} from "./api";
import { dateLabel, humanize } from "./format";
import {
  countdownPlain,
  dateTimePlain,
  dayLabel,
  gb,
  lastUsedPlain,
  plainCategory,
  plainCleanedCategory,
  plainEvidence,
  plainKind,
  plainReason,
  signedGb,
  VERDICT_PLAIN,
} from "./plain";
import { Icon, categoryIcon, type IconName } from "./icons";
import { DrawCheck, Reveal, useAnimatedNumber, useRipple, useRubberMark, useScrolled } from "./motion";
import type {
  AuditHistoryResponse,
  AutostartInfo,
  CleanedItemsResponse,
  CleanupResponse,
  Config,
  ConfigResponse,
  DoctorReport,
  Item,
  PlanAction,
  PreparedVhdxScript,
  QuarantinedItem,
  ScanResponse,
  UpdateCheck,
  Verdict,
  VhdxReport,
} from "./types";

// Round 3: simple first. The main audience is normal people who use AI
// agents and whose disk filled up — not only developers. Plain words,
// one big answer, three groups (Safe to clean / Check first / In use —
// keep), technical detail behind a toggle that defaults off.

type Screen = "home" | "items" | "review" | "results" | "cleaned" | "history" | "settings";
type SortKey = "biggest" | "cleanable" | "oldest" | "name";
type VerdictFilter = Verdict | "ALL";

const VERDICTS: Verdict[] = ["REMOVE", "NEEDS-DECISION", "KEEP-ACTIVE"];
const STAGES = [
  ["loading-config", "Getting ready"],
  ["discovering", "Looking through your disk"],
  ["planning", "Checking what is safe to clean"],
  ["recording-history", "Saving this check for next time"],
] as const;

function VerdictPill({ verdict }: { verdict: Verdict }) {
  const cls = verdict === "REMOVE" ? "pill safe" : verdict === "KEEP-ACTIVE" ? "pill keep" : "pill check";
  return (
    <span className={cls}>
      <Icon name={VERDICT_ICON[verdict]} size={15} />
      {VERDICT_PLAIN[verdict].label}
    </span>
  );
}

function BrandMark() {
  return (
    <svg className="brand-mark" width="28" height="28" viewBox="0 0 28 28" aria-hidden="true">
      <rect x="1.5" y="1.5" width="25" height="25" rx="6" fill="none" stroke="currentColor" strokeWidth="2" />
      <path d="M1.5 11h25M14 11v15.5" fill="none" stroke="currentColor" strokeWidth="2" />
      <rect x="16.5" y="4" width="7" height="4.5" rx="1" fill="#f43f5e" />
    </svg>
  );
}

const VERDICT_ICON: Record<Verdict, IconName> = {
  REMOVE: "shield-check",
  "NEEDS-DECISION": "eye",
  "KEEP-ACTIVE": "lock",
};

/** Help lives behind an (i), not in paragraphs (round 4). */
function InfoTip({ text, label }: { text: string; label: string }) {
  const [open, setOpen] = useState(false);
  return (
    <span className="info-tip">
      <button
        type="button"
        className="info-btn"
        aria-label={label}
        aria-expanded={open}
        onClick={(e) => { e.stopPropagation(); setOpen((v) => !v); }}
        onMouseEnter={() => setOpen(true)}
        onMouseLeave={() => setOpen(false)}
      >
        <Icon name="info" size={16} />
      </button>
      {open && <span className="info-pop" role="note">{text}</span>}
    </span>
  );
}

/** Animated GB figure: glides from its previous value on change. */
function CountUpGb({ bytes, className }: { bytes: number; className?: string }) {
  const shown = useAnimatedNumber(bytes);
  return <span className={className}>{gb(shown)}</span>;
}

/** Donut: disk used vs free, safe share in rose. Numbers, no prose. */
function DiskDonut({ used, total, safe }: { used: number; total: number; safe: number }) {
  const r = 52, c = 2 * Math.PI * r;
  const usedTarget = total > 0 ? Math.min(1, used / total) : 0;
  const safeTarget = total > 0 ? Math.min(usedTarget, safe / total) : 0;
  const usedFrac = useAnimatedNumber(usedTarget, 850);
  const safeFrac = useAnimatedNumber(safeTarget, 850);
  return (
    <svg className="donut" viewBox="0 0 128 128" role="img"
      aria-label={`Disk ${gb(used)} used of ${gb(total)}, ${gb(safe)} safe to clean`}>
      <circle cx="64" cy="64" r={r} className="donut-track" />
      <circle cx="64" cy="64" r={r} className="donut-used"
        strokeDasharray={`${usedFrac * c} ${c}`} transform="rotate(-90 64 64)" />
      <circle cx="64" cy="64" r={r} className="donut-safe"
        strokeDasharray={`${safeFrac * c} ${c}`} transform="rotate(-90 64 64)" />
    </svg>
  );
}

export default function App() {
  const [screen, setScreen] = useState<Screen>("home");
  const [scan, setScan] = useState<ScanResponse | null>(null);
  const [stage, setStage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Item | null>(null);
  const [includeDocker, setIncludeDocker] = useState(true);
  const [verdictFilter, setVerdictFilter] = useState<VerdictFilter>("ALL");
  const [technical, setTechnical] = useState(false);
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [dockerConfirm, setDockerConfirm] = useState(false);
  const [worktreeConfirm, setWorktreeConfirm] = useState(false);
  const [resultNames, setResultNames] = useState<Record<string, string>>({});
  const mainRef = useRef<HTMLElement>(null);
  const firstScreen = useRef(true);
  const [cleaningStage, setCleaningStage] = useState<string | null>(null);
  const [result, setResult] = useState<CleanupResponse | null>(null);

  const doScan = useCallback(async () => {
    setError(null);
    setStage("starting");
    try {
      const result = await runScan(includeDocker, setStage);
      setScan(result);
      setSelected(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setStage(null);
    }
  }, [includeDocker]);

  useEffect(() => {
    void doScan();
    // Initial scan once on launch.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Tray menu (Phase 9): the shell shows the window, then tells
  // us which entry was clicked. "Check my disk" runs the same
  // check as the button; nothing here cleans anything.
  const doScanRef = useRef(doScan);
  doScanRef.current = doScan;
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listenTrayActions((action) => {
      if (action === "check") {
        setScreen("home");
        void doScanRef.current();
      } else if (action === "cleaned") {
        setScreen("cleaned");
      } else {
        setScreen("home");
      }
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // Review ticks per fresh scan: only Safe filesystem items
  // (reversible, put-back window) are pre-ticked. Docker and
  // extra project copies cannot be put back, so they are never
  // pre-ticked and each needs its own separate confirm;
  // Check-first is never pre-ticked either.
  useEffect(() => {
    if (!scan) return;
    setTicked(
      new Set(
        scan.plan.actions
          .filter((a) => a.action_kind === "quarantine_move")
          .map((a) => a.item_id),
      ),
    );
    setDockerConfirm(false);
    setWorktreeConfirm(false);
  }, [scan]);

  // After anything that changes the disk or the rules (clean,
  // put back, delete now, settings save), the old scan and its
  // ticks are stale: drop them and check again, so Review can
  // never offer already-cleaned things or ticks approved under
  // old settings.
  const invalidateAndRescan = useCallback(() => {
    setTicked(new Set());
    setDockerConfirm(false);
    setWorktreeConfirm(false);
    setSelected(null);
    setScan(null);
    void doScan();
  }, [doScan]);

  // Focus management: moving screens moves focus to the new
  // heading so keyboard/screen-reader users land at the top.
  useEffect(() => {
    if (firstScreen.current) {
      firstScreen.current = false;
      return;
    }
    const heading = mainRef.current?.querySelector<HTMLElement>("h1");
    if (heading) {
      heading.tabIndex = -1;
      heading.focus({ preventScroll: true });
    }
    window.scrollTo({ top: 0 });
  }, [screen]);

  const doClean = useCallback(async () => {
    if (!scan) return;
    const byKind = (kind: string) =>
      scan.plan.actions
        .filter((a) => a.action_kind === kind && ticked.has(a.item_id))
        .map((a) => a.item_id);
    setError(null);
    setCleaningStage("checking-again");
    try {
      const response = await executeCleanup(
        {
          filesystem_ids: byKind("quarantine_move"),
          check_first_ids: scan.cleanup.check_first_offered_ids.filter((id) =>
            ticked.has(id),
          ),
          docker_ids: byKind("docker_api"),
          worktree_ids: byKind("git_worktree_remove"),
          docker_irreversible_confirmed: dockerConfirm,
          worktree_irreversible_confirmed: worktreeConfirm,
        },
        setCleaningStage,
      );
      // Snapshot plain names before invalidating the scan, so
      // Results still names things the rescan no longer finds.
      setResultNames(
        Object.fromEntries(
          scan.discovery.items.map((i) => [i.id, plainKind(i).name]),
        ),
      );
      setResult(response);
      setScreen("results");
      invalidateAndRescan();
    } catch (e) {
      setError(String(e));
    } finally {
      setCleaningStage(null);
    }
  }, [scan, ticked, dockerConfirm, worktreeConfirm, invalidateAndRescan]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setSelected(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const scanning = stage !== null;
  const scrolled = useScrolled(8);
  const showBackTop = useScrolled(640);
  useRipple();
  // Rubber nav indicator: leading edge stretches to the new tab
  // first, trailing edge springs in after it (see motion.tsx).
  const tabsRef = useRef<HTMLElement>(null);
  const navMarkRef = useRef<HTMLSpanElement>(null);
  useRubberMark(tabsRef, navMarkRef, screen, ".tab.active");
  const goItems = (filter: VerdictFilter) => {
    setVerdictFilter(filter);
    setScreen("items");
  };

  return (
    <div className="shell">
      <header className={`topbar${scrolled ? " scrolled" : ""}`}>
        <div className="brand">
          <BrandMark />
          <div className="brand-text">
            <span className="brand-name">Tidyard</span>
            <span className="brand-tag">Free up space, safely</span>
          </div>
        </div>
        <nav className="tabs" aria-label="Screens" ref={tabsRef}>
          <span className="nav-mark" aria-hidden="true" ref={navMarkRef} />
          {(
            [
              ["home", "Home", "home"],
              ["review", "Review & clean", "clipboard-check"],
              ["cleaned", "Cleaned", "archive-restore"],
              ["history", "History", "history"],
              ["items", "Everything", "list"],
              ["settings", "Settings", "settings"],
            ] as [Screen, string, IconName][]
          ).map(([s, label, icon]) => (
            <button
              key={s}
              className={screen === s ? "tab active" : "tab"}
              aria-current={screen === s ? "page" : undefined}
              onClick={() => setScreen(s)}
            >
              <Icon name={icon} size={17} />
              {label}
            </button>
          ))}
        </nav>
        <div className="topbar-actions">
          <label className="tech-toggle" title="Show paths, exact sizes and technical names">
            <input
              type="checkbox"
              checked={technical}
              onChange={(e) => setTechnical(e.target.checked)}
            />
            <Icon name="code" size={16} /> Technical
          </label>
          {scanning ? (
            <button className="btn" onClick={() => void cancelScan()}>
              <Icon name="x" size={16} /> Stop
            </button>
          ) : (
            <button className="btn primary" onClick={() => void doScan()}>
              <Icon name="radar" size={17} /> Check my disk
            </button>
          )}
        </div>
        {scanning && (
          <div className="scan-progress" aria-hidden="true">
            <span />
          </div>
        )}
      </header>

      {!isTauri && (
        <div className="demo-strip">
          <span className="dot" aria-hidden="true" />
          Demo data, browser preview only — open the desktop app to check this computer
        </div>
      )}
      {error && (
        <div className="banner error" role="alert">
          Something went wrong while checking: {error}
        </div>
      )}
      {scan?.history_warning && (
        <div className="banner warn" role="status">
          {scan.history_warning}
        </div>
      )}
      {scan?.budget.alert && (
        <div className="banner warn" role="status">
          <Icon name="alert" size={16} /> {scan.budget.reasons.join(" ")}
        </div>
      )}

      <main className="main" ref={mainRef}>
        {!scan && scanning && <ScanningState stage={stage} />}
        {!scan && !scanning && screen !== "settings" && screen !== "cleaned" && screen !== "history" && (
          <EmptyState onScan={() => void doScan()} error={error} />
        )}
        {scan && screen === "home" && (
          <Home
            scan={scan}
            technical={technical}
            scanning={scanning}
            onProof={setSelected}
            onGroup={goItems}
            onPlan={() => setScreen("review")}
          />
        )}
        {scan && screen === "items" && (
          <Items
            items={scan.discovery.items}
            technical={technical}
            selected={selected}
            onSelect={setSelected}
            verdictFilter={verdictFilter}
            setVerdictFilter={setVerdictFilter}
          />
        )}
        {scan && screen === "review" && (
          <Review
            scan={scan}
            technical={technical}
            ticked={ticked}
            setTicked={setTicked}
            dockerConfirm={dockerConfirm}
            setDockerConfirm={setDockerConfirm}
            worktreeConfirm={worktreeConfirm}
            setWorktreeConfirm={setWorktreeConfirm}
            cleaningStage={cleaningStage}
            onClean={() => void doClean()}
            onCancelClean={() => void cancelCleanup()}
            onBack={() => setScreen("home")}
            onProof={setSelected}
          />
        )}
        {screen === "results" && result && (
          <Results
            result={result}
            names={resultNames}
            technical={technical}
            onCleaned={() => setScreen("cleaned")}
            onHistory={() => setScreen("history")}
            onHome={() => setScreen("home")}
          />
        )}
        {screen === "cleaned" && (
          <CleanedItems technical={technical} onChanged={invalidateAndRescan} />
        )}
        {screen === "history" && <History technical={technical} />}
        {screen === "settings" && (
          <Settings
            technical={technical}
            includeDocker={includeDocker}
            setIncludeDocker={(v) => {
              // A different next check invalidates ticks approved
              // against the old one.
              setIncludeDocker(v);
              setTicked(new Set());
              setDockerConfirm(false);
              setWorktreeConfirm(false);
            }}
            onSaved={invalidateAndRescan}
          />
        )}
      </main>

      {showBackTop && (
        <button type="button" className="back-top" aria-label="Back to top"
          onClick={() => window.scrollTo({ top: 0, behavior: "smooth" })}>
          <Icon name="chevron-down" size={20} className="flip" />
        </button>
      )}
      <footer className="app-foot">
        <Icon name="shield-check" size={15} /> Only what you approve. Files can be put back; the rest is labelled.
      </footer>

      {selected && (
        <ProofDrawer item={selected} technical={technical} onClose={() => setSelected(null)} />
      )}
    </div>
  );
}

function ScanningState({ stage }: { stage: string | null }) {
  const activeIndex = STAGES.findIndex(([key]) => key === stage);
  return (
    <div className="state-screen">
      <div className="state-card">
        <h1 className="state-title"><Icon name="radar" size={30} className="spin-slow" /> Checking your disk</h1>
        <ol className="stage-list">
          {STAGES.map(([key, label], i) => (
            <li key={key} className={i < activeIndex ? "done" : i === activeIndex ? "active" : ""}>
              <span className="stage-tick" aria-hidden="true">
                {i < activeIndex ? <Icon name="check" size={15} /> : ""}
              </span>
              {label}
            </li>
          ))}
        </ol>
        <p className="state-note"><Icon name="lock" size={16} /> Read-only. Nothing cleaned, nothing leaves this computer.</p>
        <div className="skeleton" aria-hidden="true"><span /><span /><span /></div>
      </div>
    </div>
  );
}

function EmptyState({ onScan, error }: { onScan: () => void; error: string | null }) {
  return (
    <div className="state-screen">
      <div className="state-card">
        <h1 className="state-title">Let&apos;s see what&apos;s filling your disk</h1>
        <p className="state-note">
          {error
            ? "The last check did not finish. Try again when the computer is ready."
            : "AI tools leave a lot behind. Tidyard sorts it: safe, check, keep."}
        </p>
        <button className="btn primary big" onClick={onScan}>
          <Icon name="radar" size={19} /> Check my disk
        </button>
        <p className="state-note small"><Icon name="undo" size={15} /> Only what you approve. Files can be put back.</p>
      </div>
    </div>
  );
}

/* ---------- Home ---------- */

function Home({
  scan,
  technical,
  scanning,
  onProof,
  onGroup,
  onPlan,
}: {
  scan: ScanResponse;
  technical: boolean;
  scanning: boolean;
  onProof: (item: Item) => void;
  onGroup: (filter: VerdictFilter) => void;
  onPlan: () => void;
}) {
  const { discovery, plan, disk, report } = scan;
  const diff = report?.diff ?? null;

  const groups = VERDICTS.map((verdict) => {
    const rows = discovery.items.filter((i) => i.verdict === verdict && i.counts_toward_totals);
    return {
      verdict,
      count: rows.length,
      bytes:
        verdict === "REMOVE"
          ? rows.reduce((s, i) => s + (i.reclaimable_bytes ?? 0), 0)
          : rows.reduce((s, i) => s + i.allocated_bytes, 0),
      allocated: rows.reduce((s, i) => s + i.allocated_bytes, 0),
    };
  });
  const safeBytes = plan.totals.est_bytes;
  const accounted = discovery.totals.allocated_bytes;
  // Split the headline honestly: reversible filesystem cleaning
  // vs Docker / extra copies that cannot be put back (and are
  // never pre-ticked). One blended number would over-promise.
  const split = (kind: string) => {
    const rows = plan.actions.filter((a) => a.action_kind === kind);
    return { count: rows.length, bytes: rows.reduce((sum, a) => sum + a.est_bytes, 0) };
  };
  const reversible = split("quarantine_move");
  const dockerPart = split("docker_api");
  const copyPart = split("git_worktree_remove");
  const cannotPutBack = dockerPart.bytes + copyPart.bytes;

  const freePct = disk && disk.total_bytes > 0 ? disk.available_bytes / disk.total_bytes : null;
  const headline =
    freePct === null
      ? "Here is what Tidyard found"
      : freePct < 0.08
        ? "Your disk is almost full"
        : freePct < 0.2
          ? "Your disk is getting full"
          : "Your disk has room — here is what is using it";

  const categories = [...discovery.category_totals]
    .filter((c) => c.allocated_bytes > 0)
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes)
    .slice(0, 7);
  const maxCat = Math.max(1, ...categories.map((c) => c.allocated_bytes));

  const biggest = [...discovery.items]
    .filter((i) => i.counts_toward_totals)
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes)
    .slice(0, 5);

  return (
    <div className="screen home">
      <h1 className="headline">{headline}</h1>
      <p className="headline-sub stat-chips">
        <span className="stat-chip"><Icon name="list" size={15} /> {discovery.totals.items} things</span>
        {disk && (
          <span className="stat-chip"><Icon name="hard-drive" size={15} /> {gb(disk.available_bytes)} free / {gb(disk.total_bytes)}</span>
        )}
        {diff && diff.delta_allocated_bytes !== 0 && (
          <span className="stat-chip"><Icon name="history" size={15} /> {signedGb(diff.delta_allocated_bytes)} since last check</span>
        )}
        {scanning && <span className="stat-chip"><Icon name="refresh" size={15} className="spin-slow" /> Checking…</span>}
      </p>

      <Reveal>
      <section
        className="safe-card cursor-glow"
        onMouseMove={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          e.currentTarget.style.setProperty("--mx", `${e.clientX - r.left}px`);
          e.currentTarget.style.setProperty("--my", `${e.clientY - r.top}px`);
        }}
        aria-label={`Safe to clean: about ${gb(safeBytes)} in ${plan.totals.actions} things. ${gb(reversible.bytes)} can be put back for ${scan.cleanup.retention_days} days. ${gb(cannotPutBack)} cannot be put back.`}
      >
        {disk && (
          <div className="donut-wrap">
            <DiskDonut used={disk.total_bytes - disk.available_bytes} total={disk.total_bytes} safe={safeBytes} />
            <span className="donut-center">{gb(disk.available_bytes)}<small>free</small></span>
          </div>
        )}
        <div className="safe-main">
          <span className="safe-label"><Icon name="shield-check" size={17} /> Can be safely cleaned</span>
          <CountUpGb bytes={safeBytes} className="safe-number" />
          <span className="safe-sub">
            {plan.totals.actions} things · nothing cleaned yet
            <InfoTip label="How cleaning works" text="You review and approve first, always. Files wait in Cleaned so you can put them back." />
          </span>
          <span className="safe-split">
            {reversible.count > 0 && (
              <span className="split-chip ok"><Icon name="undo" size={15} /> {gb(reversible.bytes)} put-back · {scan.cleanup.retention_days} days · {reversible.count}</span>
            )}
            {cannotPutBack > 0 && (
              <span className="split-chip warn"><Icon name="alert" size={15} /> {gb(cannotPutBack)} no undo
                {dockerPart.count > 0 && ` · Docker ${gb(dockerPart.bytes)} (${dockerPart.count})`}
                {copyPart.count > 0 && ` · copies ${gb(copyPart.bytes)} (${copyPart.count})`}
                <InfoTip label="About no-undo items" text="Never ticked for you. Each group needs its own confirm. Project branches always stay." />
              </span>
            )}
          </span>
        </div>
        <button className="btn primary big" onClick={onPlan}>
          <Icon name="sparkles" size={19} className="cta-icon" /> Review &amp; clean
        </button>
      </section>
      </Reveal>

      <div className="group-row" role="group" aria-label="Results by group">
        {groups.map(({ verdict, count, bytes }, gi) => (
          <Reveal key={verdict} delay={gi * 60} className="reveal-cell">
          <button
            type="button"
            className={`group-card g-${verdict === "REMOVE" ? "safe" : verdict === "KEEP-ACTIVE" ? "keep" : "check"}`}
            aria-label={`${VERDICT_PLAIN[verdict].label}: ${count} things, ${gb(bytes)}. See them.`}
            onClick={() => onGroup(verdict)}
          >
            <span className="group-head">
              <VerdictPill verdict={verdict} />
              <CountUpGb bytes={bytes} className="group-size" />
            </span>
            <span className="group-count">
              <Icon name={VERDICT_ICON[verdict]} size={22} className="group-icon" />
              {count} {count === 1 ? "thing" : "things"}
              <InfoTip label={`What ${VERDICT_PLAIN[verdict].label} means`} text={VERDICT_PLAIN[verdict].blurb} />
            </span>
            <span className="group-link">See them <Icon name="chevron-right" size={16} /></span>
          </button>
          </Reveal>
        ))}
      </div>

      <div className="home-grid">
        <Reveal as="section" className="panel">
          <h2><Icon name="layers" size={19} /> What&apos;s taking space</h2>
          <div className="share-bar" aria-hidden="true">
            {groups.map(({ verdict, allocated }) => (
              <span
                key={verdict}
                className={`share-seg s-${verdict === "REMOVE" ? "safe" : verdict === "KEEP-ACTIVE" ? "keep" : "check"}`}
                style={{ width: `${accounted ? (allocated / accounted) * 100 : 0}%` }}
              />
            ))}
          </div>
          <div className="share-legend">
            {groups.map(({ verdict, allocated }) => (
              <span key={verdict}>
                <span
                  className={`legend-dot s-${verdict === "REMOVE" ? "safe" : verdict === "KEEP-ACTIVE" ? "keep" : "check"}`}
                  aria-hidden="true"
                />
                {VERDICT_PLAIN[verdict].short} {gb(allocated)}
              </span>
            ))}
          </div>
          <div className="cat-list">
            {categories.map((c, ci) => (
              <div className="cat-row stagger-in" key={c.category} style={{ animationDelay: `${ci * 50}ms` }}>
                <span className="cat-name">
                  <span className="cat-chip"><Icon name={categoryIcon(c.category)} size={16} /></span>
                  {plainCategory(c.category, c.label)}
                  {technical && <span className="tech-name">{c.label}</span>}
                </span>
                <span className="cat-track" aria-hidden="true">
                  <span
                    className="cat-fill"
                    style={{ width: `${Math.max(2, (c.allocated_bytes / maxCat) * 100)}%` }}
                  />
                  {c.reclaimable_bytes > 0 && (
                    <span
                      className="cat-safe"
                      style={{ width: `${Math.max(2, (c.reclaimable_bytes / maxCat) * 100)}%` }}
                    />
                  )}
                </span>
                <span className="cat-size">
                  {gb(c.allocated_bytes)}
                  {c.reclaimable_bytes > 0 && (
                    <span className="safe-text"> · {gb(c.reclaimable_bytes)} safe</span>
                  )}
                </span>
              </div>
            ))}
          </div>
          {technical && (
            <p className="panel-note">{humanize(accounted)} allocated · {humanize(discovery.totals.apparent_bytes)} apparent</p>
          )}
        </Reveal>

        <Reveal as="section" className="panel" delay={70}>
          <h2><Icon name="box" size={19} /> Biggest things</h2>
          <ol className="big-list">
            {biggest.map((item, bi) => {
              const kind = plainKind(item);
              return (
                <li key={item.id} className="stagger-in" style={{ animationDelay: `${bi * 50}ms` }}>
                  <button
                    type="button"
                    className="big-row"
                    aria-label={`${kind.name}, ${gb(item.allocated_bytes)}, ${VERDICT_PLAIN[item.verdict].label}. Why?`}
                    onClick={() => onProof(item)}
                  >
                    <span className="cat-chip big-chip"><Icon name={categoryIcon(item.category)} size={19} /></span>
                    <span className="big-main">
                      <span className="big-name">{kind.name}</span>
                    </span>
                    <span className="big-side">
                      <span className="big-size">{gb(item.allocated_bytes)}</span>
                      <VerdictPill verdict={item.verdict} />
                    </span>
                  </button>
                </li>
              );
            })}
          </ol>
          <button type="button" className="btn quiet" onClick={() => onGroup("ALL")}>
            Everything <Icon name="chevron-right" size={16} />
          </button>
        </Reveal>
      </div>

      {(discovery.errors.length > 0 || discovery.notes.length > 0) && (
        <div className="scan-notes">
          {[...discovery.errors, ...discovery.notes].map((n) => (
            <p key={n}>{n}</p>
          ))}
        </div>
      )}
      <div className="foot-note">
        <Icon name="clock" size={14} /> {(discovery.elapsed_ms / 1000).toFixed(0)}s
        {technical && <> · {discovery.roots_scanned.join(", ")}</>}
        {report?.latest && <> · last check {dateLabel(report.latest.finished_at_unix)}</>}
      </div>
    </div>
  );
}

/* ---------- Everything found ---------- */

function Items({
  items,
  technical,
  selected,
  onSelect,
  verdictFilter,
  setVerdictFilter,
}: {
  items: Item[];
  technical: boolean;
  selected: Item | null;
  onSelect: (item: Item | null) => void;
  verdictFilter: VerdictFilter;
  setVerdictFilter: (f: VerdictFilter) => void;
}) {
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("biggest");
  const [focusIndex, setFocusIndex] = useState(0);
  // Same rubber stretch as the nav, on the verdict filter chips.
  const chipRowRef = useRef<HTMLDivElement>(null);
  const chipMarkRef = useRef<HTMLSpanElement>(null);
  useRubberMark(chipRowRef, chipMarkRef, verdictFilter, ".chip.active");

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const rows = items.filter((i) => {
      if (verdictFilter !== "ALL" && i.verdict !== verdictFilter) return false;
      if (!q) return true;
      const kind = plainKind(i);
      return (
        kind.name.toLowerCase().includes(q) ||
        kind.explain.toLowerCase().includes(q) ||
        kind.tech.toLowerCase().includes(q) ||
        i.path_or_ref.toLowerCase().includes(q) ||
        (i.project ?? "").toLowerCase().includes(q) ||
        (i.agent ?? "").toLowerCase().includes(q)
      );
    });
    const by: Record<SortKey, (a: Item, b: Item) => number> = {
      biggest: (a, b) => b.allocated_bytes - a.allocated_bytes,
      cleanable: (a, b) => (b.reclaimable_bytes ?? 0) - (a.reclaimable_bytes ?? 0),
      oldest: (a, b) => (a.last_used_at_unix ?? 0) - (b.last_used_at_unix ?? 0),
      name: (a, b) => plainKind(a).name.localeCompare(plainKind(b).name),
    };
    return [...rows].sort(by[sort]);
  }, [items, query, verdictFilter, sort]);

  useEffect(() => setFocusIndex(0), [query, verdictFilter, sort]);

  const parentRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: filtered.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 72,
    overscan: 10,
  });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName)) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        setFocusIndex((idx) => {
          const next = Math.min(
            filtered.length - 1,
            Math.max(0, idx + (e.key === "ArrowDown" ? 1 : -1)),
          );
          virtualizer.scrollToIndex(next, { align: "auto" });
          return next;
        });
      } else if (e.key === "Enter" && filtered[focusIndex]) {
        onSelect(filtered[focusIndex]);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [filtered, focusIndex, onSelect, virtualizer]);

  const chip = (filter: VerdictFilter) => {
    const rows = filter === "ALL" ? items : items.filter((i) => i.verdict === filter);
    const bytes = rows
      .filter((i) => i.counts_toward_totals)
      .reduce((s, i) => s + i.allocated_bytes, 0);
    return (
      <button
        key={filter}
        type="button"
        className={verdictFilter === filter ? "chip active" : "chip"}
        onClick={() => setVerdictFilter(filter)}
        aria-pressed={verdictFilter === filter}
      >
        <Icon name={filter === "ALL" ? "layers" : VERDICT_ICON[filter]} size={15} />
        {filter === "ALL" ? "Everything" : VERDICT_PLAIN[filter].label}
        <span className="chip-meta">
          {rows.length} · {gb(bytes)}
        </span>
      </button>
    );
  };

  return (
    <div className="screen">
      <h1 className="page-title"><Icon name="list" size={28} /> Everything found</h1>
      <div className="toolbar">
        <div className="chip-row" ref={chipRowRef}>
          <span className="chip-mark" aria-hidden="true" ref={chipMarkRef} />
          {chip("ALL")}
          {VERDICTS.map((v) => chip(v))}
        </div>
        <input
          className="search"
          placeholder="Search…"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label="Search"
        />
        <select value={sort} onChange={(e) => setSort(e.target.value as SortKey)} aria-label="Sort">
          <option value="biggest">Biggest first</option>
          <option value="cleanable">Most can be cleaned</option>
          <option value="oldest">Oldest first</option>
          <option value="name">Name A–Z</option>
        </select>
        <span className="count">
          {filtered.length} of {items.length}
        </span>
      </div>

      <div className="list-shell">
        <div className="list-body" ref={parentRef} role="listbox" aria-label="Everything found">
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {virtualizer.getVirtualItems().map((row) => {
              const item = filtered[row.index];
              const kind = plainKind(item);
              const isSelected = selected?.id === item.id;
              const isFocused = focusIndex === row.index;
              return (
                <button
                  key={`${verdictFilter}|${query}|${sort}|${item.id}`}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  aria-label={`${kind.name}, ${gb(item.allocated_bytes)}, ${VERDICT_PLAIN[item.verdict].label}${item.reclaimable_bytes ? `, about ${gb(item.reclaimable_bytes)} can go` : ""}`}
                  className={`item-row${isSelected ? " selected" : ""}${isFocused ? " focused" : ""}${row.index < 14 ? " row-in" : ""}`}
                  style={{ transform: `translateY(${row.start}px)`, animationDelay: `${Math.min(row.index, 13) * 35}ms` }}
                  onClick={() => {
                    setFocusIndex(row.index);
                    onSelect(item);
                  }}
                >
                  <span className="cat-chip"><Icon name={categoryIcon(item.category)} size={18} /></span>
                  <span className="item-main">
                    <span className="item-name">{kind.name}</span>
                    <span className="item-explain">
                      <Icon name="clock" size={13} /> {lastUsedPlain(item.last_used_at_unix)}
                      {technical && <span className="tech-name"> {kind.tech}</span>}
                    </span>
                  </span>
                  <span className="item-side">
                    <span className="item-size">{gb(item.allocated_bytes)}</span>
                    {item.reclaimable_bytes !== null && item.reclaimable_bytes > 0 && (
                      <span className="item-safe">{gb(item.reclaimable_bytes)} can go</span>
                    )}
                  </span>
                  <VerdictPill verdict={item.verdict} />
                  <Icon name="chevron-right" size={18} className="chevron" />
                </button>
              );
            })}
          </div>
          {filtered.length === 0 && (
            <div className="empty">
              <Icon name="search" size={22} /> Nothing matches.
            </div>
          )}
        </div>
      </div>
      <div className="foot-note">
        <Icon name="info" size={14} /> “Can go” is an estimate. Unsure = Check first, never Safe.
      </div>
    </div>
  );
}

/* ---------- Why drawer (overlay — never squeezes the list) ---------- */

function ProofDrawer({
  item,
  technical,
  onClose,
}: {
  item: Item;
  technical: boolean;
  onClose: () => void;
}) {
  const [showTech, setShowTech] = useState(technical);
  const [closing, setClosing] = useState(false);
  const closeRef = useRef<HTMLButtonElement>(null);
  const requestClose = () => {
    if (closing) return;
    setClosing(true);
    window.setTimeout(onClose, 240);
  };
  useEffect(() => setShowTech(technical), [technical, item.id]);
  // Focus management: focus lands in the drawer on open and
  // returns to whatever opened it on close.
  useEffect(() => {
    const previouslyFocused = document.activeElement as HTMLElement | null;
    closeRef.current?.focus();
    return () => previouslyFocused?.focus?.();
  }, []);
  const kind = plainKind(item);
  const title =
    item.verdict === "REMOVE"
      ? "Why is this safe to clean?"
      : item.verdict === "NEEDS-DECISION"
        ? "Why check first?"
        : "Why keep this?";

  return (
    <>
      <div className={`drawer-scrim${closing ? " closing" : ""}`} onClick={requestClose} aria-hidden="true" />
      <aside
        className={`drawer${closing ? " closing" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={`${title} ${kind.name}, ${gb(item.allocated_bytes)}`}
      >
        <div className="drawer-head">
          <VerdictPill verdict={item.verdict} />
          <button
            className="btn quiet"
            ref={closeRef}
            onClick={requestClose}
            aria-label={`Close why ${kind.name} is ${VERDICT_PLAIN[item.verdict].label}`}
          >
            <Icon name="x" size={18} />
          </button>
        </div>
        <h2 className="drawer-title">
          <span className="cat-chip big-chip"><Icon name={categoryIcon(item.category)} size={20} /></span>
          {kind.name}
          <InfoTip label={`What ${kind.name} is`} text={kind.explain} />
        </h2>
        <div className="drawer-size">
          <span className="drawer-size-num">{gb(item.allocated_bytes)}</span>
          <span className="drawer-size-sub">
            on your disk · {lastUsedPlain(item.last_used_at_unix)}
            {item.reclaimable_bytes !== null && item.reclaimable_bytes > 0 && (
              <> · about {gb(item.reclaimable_bytes)} would come back</>
            )}
          </span>
        </div>

        <h3>{title}</h3>
        <ul className="why-list">
          {[...new Set(item.reasons.map((r) => plainReason(r, item)))].map((line, li) => (
            <li key={line} className="stagger-in" style={{ animationDelay: `${90 + li * 55}ms` }}><span className="why-icon"><Icon name={item.verdict === "REMOVE" ? "check" : item.verdict === "KEEP-ACTIVE" ? "lock" : "eye"} size={15} /></span>{line}</li>
          ))}
          {item.evidence
            .filter((e) => !e.name.toLowerCase().includes("process"))
            .map((e, idx) => (
              <li key={`${e.name}-${idx}`} className={e.status === "pass" ? "why-ok" : "why-warn"}>
                <span className="why-icon"><Icon name={e.status === "pass" ? "check" : "alert"} size={15} /></span>
                {plainEvidence(e.name, e.status, e.detail)}
              </li>
            ))}
          {item.reasons.length === 0 && item.evidence.length === 0 && (
            <li><span className="why-icon"><Icon name="info" size={15} /></span>No checks recorded.</li>
          )}
        </ul>
        <p className="drawer-foot">
          <Icon name={VERDICT_ICON[item.verdict]} size={16} />{" "}
          {item.verdict === "REMOVE"
            ? "Every check passed."
            : item.verdict === "NEEDS-DECISION"
              ? "Not proven safe — your call."
              : "Left alone."}
        </p>

        <button
          type="button"
          className="btn quiet tech-expander"
          onClick={() => setShowTech((v) => !v)}
          aria-expanded={showTech}
        >
          <Icon name="code" size={16} /> Technical <Icon name={showTech ? "chevron-down" : "chevron-right"} size={15} />
        </button>
        {showTech && (
          <div className="tech-box">
            <table className="ledger">
              <tbody>
                <tr>
                  <td className="row-label">Technical name</td>
                  <td>{kind.tech}</td>
                </tr>
                <tr>
                  <td className="row-label">Path / reference</td>
                  <td className="mono break">{item.path_or_ref}</td>
                </tr>
                <tr>
                  <td className="row-label">Verdict code</td>
                  <td className="mono">{item.verdict}</td>
                </tr>
                <tr>
                  <td className="row-label">Allocated / apparent</td>
                  <td>
                    {humanize(item.allocated_bytes)} / {humanize(item.apparent_bytes)}
                  </td>
                </tr>
                <tr>
                  <td className="row-label">Reclaimable estimate</td>
                  <td>
                    {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
                  </td>
                </tr>
                {item.project && (
                  <tr>
                    <td className="row-label">Project</td>
                    <td>{item.project}</td>
                  </tr>
                )}
                {item.agent && (
                  <tr>
                    <td className="row-label">Agent</td>
                    <td>{item.agent}</td>
                  </tr>
                )}
              </tbody>
            </table>
            <h4>Checks, exactly as recorded</h4>
            <table className="ledger">
              <tbody>
                {item.evidence.map((e, idx) => (
                  <tr key={`${e.name}-${idx}`}>
                    <td className="ev-cell">
                      <span className={`ev-status ev-${e.status}`}>{e.status}</span>
                    </td>
                    <td>
                      <div className="ev-name mono">{e.name}</div>
                      <div className="ev-detail">{e.detail}</div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            <h4>Reasons, exactly as recorded</h4>
            <ul className="reasons">
              {item.reasons.map((r) => (
                <li key={r}>{r}</li>
              ))}
            </ul>
          </div>
        )}
      </aside>
    </>
  );
}

/* ---------- Review & clean (Phase 5) ---------- */

const CLEAN_STAGES: Record<string, string> = {
  "checking-again": "Checking everything again, just to be sure…",
  "cleaning-files": "Cleaning files you can put back…",
  "removing-copies": "Removing extra project copies…",
  "deleting-docker": "Deleting Docker things for good…",
  done: "Done",
};

function TickRow({
  item,
  estBytes,
  ticked,
  onToggle,
  technical,
  onProof,
  note,
}: {
  item: Item;
  estBytes: number;
  ticked: boolean | null; // null = not tickable
  onToggle?: (on: boolean) => void;
  technical: boolean;
  onProof: (item: Item) => void;
  note?: string;
}) {
  const kind = plainKind(item);
  const reason = [...new Set(item.reasons.map((r) => plainReason(r, item)))].join(" · ");
  return (
    <li className={`tick-row${ticked ? " ticked" : ""}${ticked === null ? " not-tickable" : ""}`}>
      {ticked !== null ? (
        <label className="tick-wrap">
          <input
            type="checkbox"
            className="tick-box"
            checked={ticked}
            onChange={(e) => onToggle?.(e.target.checked)}
            aria-label={`Clean ${kind.name}, ${gb(estBytes)}, ${VERDICT_PLAIN[item.verdict].label}`}
          />
          <span className="tick-draw" aria-hidden="true"><DrawCheck size={17} /></span>
        </label>
      ) : (
        <span className="tick-lock" aria-hidden="true">
          <Icon name="lock" size={18} />
        </span>
      )}
      <span className="cat-chip"><Icon name={categoryIcon(item.category)} size={18} /></span>
      <div className="tick-body">
        <div className="tick-head">
          <button
            type="button"
            className="tick-name"
            aria-label={`Why is ${kind.name} (${gb(estBytes)}) ${VERDICT_PLAIN[item.verdict].label}?`}
            onClick={() => onProof(item)}
          >
            {kind.name}
          </button>
          <span className="tick-size">{gb(estBytes)}</span>
        </div>
        <div className="tick-meta">
          {reason} <span className="tick-age"><Icon name="clock" size={13} /> {lastUsedPlain(item.last_used_at_unix)}</span>
        </div>
        {note && <div className="tick-note">{note}</div>}
        {technical && (
          <div className="tech-line mono break">
            {item.id}
            <br />
            {kind.tech}
          </div>
        )}
      </div>
    </li>
  );
}

function ReviewGroup({
  title,
  blurb,
  tone,
  icon,
  children,
  action,
}: {
  title: string;
  blurb: string;
  tone: "safe" | "check" | "docker" | "worktree" | "keep";
  icon?: IconName;
  children: React.ReactNode;
  action?: React.ReactNode;
}) {
  return (
    <Reveal as="section" className={`review-group tone-${tone}`}>
      <header className="review-group-head">
        <div className="review-group-title">
          <span className={`tone-chip tone-${tone}`}><Icon name={icon ?? (tone === "safe" ? "shield-check" : tone === "check" ? "eye" : tone === "docker" ? "container" : tone === "worktree" ? "git-branch" : "lock")} size={19} /></span>
          <h2>{title}</h2>
          <InfoTip label={`About: ${title}`} text={blurb} />
        </div>
        {action}
      </header>
      <ul className="tick-list">{children}</ul>
    </Reveal>
  );
}

function Review({
  scan,
  technical,
  ticked,
  setTicked,
  dockerConfirm,
  setDockerConfirm,
  worktreeConfirm,
  setWorktreeConfirm,
  cleaningStage,
  onClean,
  onCancelClean,
  onBack,
  onProof,
}: {
  scan: ScanResponse;
  technical: boolean;
  ticked: Set<string>;
  setTicked: (next: Set<string>) => void;
  dockerConfirm: boolean;
  setDockerConfirm: (v: boolean) => void;
  worktreeConfirm: boolean;
  setWorktreeConfirm: (v: boolean) => void;
  cleaningStage: string | null;
  onClean: () => void;
  onCancelClean: () => void;
  onBack: () => void;
  onProof: (item: Item) => void;
}) {
  const { plan, discovery, cleanup } = scan;
  const itemById = useMemo(
    () => new Map(discovery.items.map((i) => [i.id, i])),
    [discovery.items],
  );
  const offered = useMemo(
    () => new Set(cleanup.check_first_offered_ids),
    [cleanup.check_first_offered_ids],
  );
  const fsSafe = plan.actions.filter((a) => a.action_kind === "quarantine_move");
  const dockerSafe = plan.actions.filter((a) => a.action_kind === "docker_api");
  const worktreeSafe = plan.actions.filter((a) => a.action_kind === "git_worktree_remove");
  const checkItems = discovery.items
    .filter((i) => i.verdict === "NEEDS-DECISION" && i.counts_toward_totals)
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes);
  const keepItems = discovery.items
    .filter((i) => i.verdict === "KEEP-ACTIVE" && i.counts_toward_totals)
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes);

  // Confirm binding (M1/M2): a separate irreversible confirm
  // covers exactly the set ticked when it was given. Adding any
  // Docker / extra-copy tick afterwards clears that confirm, so
  // it must be given again for the new set; unticking all of a
  // group clears it too. Unticking one of several keeps it.
  const toggle = (id: string, on: boolean) => {
    const next = new Set(ticked);
    if (on) next.add(id);
    else next.delete(id);
    setTicked(next);
    if (dockerSafe.some((a) => a.item_id === id)) {
      if (on || !dockerSafe.some((a) => next.has(a.item_id))) setDockerConfirm(false);
    }
    if (worktreeSafe.some((a) => a.item_id === id)) {
      if (on || !worktreeSafe.some((a) => next.has(a.item_id))) setWorktreeConfirm(false);
    }
  };
  const setGroup = (ids: string[], on: boolean) => {
    const next = new Set(ticked);
    let added = false;
    for (const id of ids) {
      if (on) {
        if (!next.has(id)) added = true;
        next.add(id);
      } else next.delete(id);
    }
    setTicked(next);
    if (ids.some((id) => dockerSafe.some((a) => a.item_id === id))) {
      if ((on && added) || !dockerSafe.some((a) => next.has(a.item_id))) {
        setDockerConfirm(false);
      }
    }
    if (ids.some((id) => worktreeSafe.some((a) => a.item_id === id))) {
      if ((on && added) || !worktreeSafe.some((a) => next.has(a.item_id))) {
        setWorktreeConfirm(false);
      }
    }
  };

  const tickedFs = fsSafe.filter((a) => ticked.has(a.item_id));
  const tickedDocker = dockerSafe.filter((a) => ticked.has(a.item_id));
  const tickedWorktree = worktreeSafe.filter((a) => ticked.has(a.item_id));
  const tickedCheck = checkItems.filter((i) => offered.has(i.id) && ticked.has(i.id));
  const reversibleBytes =
    tickedFs.reduce((s, a) => s + a.est_bytes, 0) +
    tickedCheck.reduce((s, i) => s + (i.reclaimable_bytes ?? i.allocated_bytes), 0);
  const dockerBytes = tickedDocker.reduce((s, a) => s + a.est_bytes, 0);
  const worktreeBytes = tickedWorktree.reduce((s, a) => s + a.est_bytes, 0);
  const totalCount =
    tickedFs.length + tickedCheck.length + tickedDocker.length + tickedWorktree.length;
  const totalBytes = reversibleBytes + dockerBytes + worktreeBytes;
  const cleaning = cleaningStage !== null;
  const cleanDisabled =
    cleaning ||
    totalCount === 0 ||
    !cleanup.reclaim_enabled ||
    (tickedDocker.length > 0 && !dockerConfirm) ||
    (tickedWorktree.length > 0 && !worktreeConfirm);

  const checkNote = (item: Item): string => {
    if (offered.has(item.id))
      return `Your tick only · put-back ${cleanup.retention_days} days · re-checked before cleaning.`;
    if (item.category.startsWith("docker"))
      return "Never deleted — only proven Safe Docker items can be.";
    if (item.category === "worktree")
      return "Not proven finished + saved online — stays.";
    if (item.category === "agent_state")
      return "Your AI history — never cleaned.";
    if (item.category === "package_cache" && item.path_or_ref.toLowerCase().includes("pnpm"))
      return "Shared by all projects — never cleaned.";
    if (!cleanup.allow_check_first_quarantine)
      return "Check-first cleaning is off (Settings).";
    return "Never cleaned — shared or unproven.";
  };

  const actionRow = (action: PlanAction) => {
    const item = itemById.get(action.item_id);
    if (!item) return null;
    return (
      <TickRow
        key={action.item_id}
        item={item}
        estBytes={action.est_bytes}
        ticked={ticked.has(action.item_id)}
        onToggle={(on) => toggle(action.item_id, on)}
        technical={technical}
        onProof={onProof}
      />
    );
  };

  if (cleaning) {
    return (
      <div className="screen">
        <div className="state-card cleaning-card">
          <h1 className="state-title"><Icon name="sparkles" size={30} className="pulse-soft" /> Cleaning…</h1>
          <p className="cleaning-stage" role="status">
            {CLEAN_STAGES[cleaningStage] ?? "Working…"}
          </p>
          <div className="cleaning-bar" aria-hidden="true">
            <span />
          </div>
          <p className="state-note"><Icon name="shield-check" size={16} /> Re-checking each thing. Changed = skipped.</p>
          <button className="btn big" onClick={onCancelClean}>
            <Icon name="x" size={17} /> Stop after this part
          </button>
          <p className="state-note small">
            Stopping takes effect between parts, so nothing is ever half-cleaned.
            {!isTauri && " Demo simulation — nothing on this computer is being touched."}
          </p>
        </div>
      </div>
    );
  }

  return (
    <div className="screen review">
      <h1 className="page-title"><Icon name="clipboard-check" size={28} /> Review &amp; clean</h1>
      <p className="page-sub short-sub">
        <Icon name="shield-check" size={16} /> Only put-back files are pre-ticked.
        <InfoTip label="How review works" text="Docker and extra copies cannot be put back: unticked, each needs its own confirm. Tidyard re-checks everything right before cleaning." />
      </p>
      {!cleanup.reclaim_enabled && (
        <div className="banner warn review-banner">
          <Icon name="lock" size={16} /> Cleaning is off in Settings.
        </div>
      )}
      {!isTauri && (
        <div className="banner warn review-banner">
          <Icon name="eye" size={16} /> Demo simulation — nothing here is touched.
        </div>
      )}

      {fsSafe.length > 0 && (
        <ReviewGroup
          title="Safe · put-back"
          blurb={`These move to Cleaned items first. You can put any of them back for ${cleanup.retention_days} days; the space comes back for good after that, or when you delete them there.`}
          tone="safe"
          action={
            <span className="group-actions">
              <button
                type="button"
                className="btn quiet"
                aria-label="Tick all safe files that can be put back"
                onClick={() => setGroup(fsSafe.map((a) => a.item_id), true)}
              >
                Tick all
              </button>
              <button
                type="button"
                className="btn quiet"
                aria-label="Untick all safe files that can be put back"
                onClick={() => setGroup(fsSafe.map((a) => a.item_id), false)}
              >
                Untick all
              </button>
            </span>
          }
        >
          {fsSafe.map(actionRow)}
        </ReviewGroup>
      )}

      {checkItems.length > 0 && (
        <ReviewGroup
          title="Check first"
          blurb="Might matter to you. Never ticked for you, and Tidyard never touches these without you deciding."
          tone="check"
        >
          {checkItems.map((item) => (
            <TickRow
              key={item.id}
              item={item}
              estBytes={item.reclaimable_bytes ?? item.allocated_bytes}
              ticked={offered.has(item.id) ? ticked.has(item.id) : null}
              onToggle={(on) => toggle(item.id, on)}
              technical={technical}
              onProof={onProof}
              note={checkNote(item)}
            />
          ))}
        </ReviewGroup>
      )}

      {worktreeSafe.length > 0 && (
        <ReviewGroup
          title="Extra copies · no undo"
          blurb="Removing an extra project copy deletes that copy for good — there is no undo and no quarantine for it, so nothing here is ticked for you. The work itself is saved online and the branch stays, so the copy can be made again from the branch. Build folders inside the copy are deleted for good and will need to be rebuilt or downloaded again. Tick only what you accept losing, then confirm separately below."
          tone="worktree"
          action={
            <span className="group-actions">
              <button
                type="button"
                className="btn quiet"
                aria-label="Tick all extra project copies"
                onClick={() => setGroup(worktreeSafe.map((a) => a.item_id), true)}
              >
                Tick all
              </button>
              <button
                type="button"
                className="btn quiet"
                aria-label="Untick all extra project copies"
                onClick={() => setGroup(worktreeSafe.map((a) => a.item_id), false)}
              >
                Untick all
              </button>
            </span>
          }
        >
          {worktreeSafe.map(actionRow)}
        </ReviewGroup>
      )}

      {dockerSafe.length > 0 && (
        <ReviewGroup
          title="Docker · no undo"
          blurb="Docker cleaning is deleted for good. There is no undo and no Cleaned items waiting room for it, so nothing here is ticked for you. Tick only what you accept losing, then confirm separately below. Saved app data with a name is never deleted by Tidyard."
          tone="docker"
          action={
            <span className="group-actions">
              <button
                type="button"
                className="btn quiet"
                aria-label="Tick all Docker things"
                onClick={() => setGroup(dockerSafe.map((a) => a.item_id), true)}
              >
                Tick all
              </button>
              <button
                type="button"
                className="btn quiet"
                aria-label="Untick all Docker things"
                onClick={() => setGroup(dockerSafe.map((a) => a.item_id), false)}
              >
                Untick all
              </button>
            </span>
          }
        >
          {dockerSafe.map(actionRow)}
        </ReviewGroup>
      )}

      {keepItems.length > 0 && (
        <ReviewGroup
          title="In use — keep"
          blurb="An app is using these, or they hold work that is not saved elsewhere. Tidyard leaves them alone."
          tone="keep"
        >
          {keepItems.slice(0, 12).map((item) => (
            <TickRow
              key={item.id}
              item={item}
              estBytes={item.allocated_bytes}
              ticked={null}
              technical={technical}
              onProof={onProof}
            />
          ))}
          {keepItems.length > 12 && (
            <li className="tick-more">…and {keepItems.length - 12} more, in Everything found.</li>
          )}
        </ReviewGroup>
      )}

      {plan.actions.length === 0 && (
        <div className="empty">
          <Icon name="shield-check" size={22} /> Nothing proven safe right now.
        </div>
      )}

      <div className="confirm-footer">
        <div className="confirm-summary" role="status">
          <strong>
            {totalCount === 0
              ? "Nothing ticked"
              : <>Clean {totalCount} thing{totalCount === 1 ? "" : "s"} · about <CountUpGb bytes={totalBytes} /></>}
          </strong>
          <span>
            {reversibleBytes > 0 &&
              `${gb(reversibleBytes)} can be put back for ${cleanup.retention_days} days`}
            {reversibleBytes > 0 && (dockerBytes > 0 || worktreeBytes > 0) && " · "}
            {dockerBytes > 0 && `${gb(dockerBytes)} Docker cannot be put back`}
            {dockerBytes > 0 && worktreeBytes > 0 && " · "}
            {worktreeBytes > 0 &&
              `${gb(worktreeBytes)} extra copies removed for good (branches stay)`}
            {totalCount === 0 && "Tick something above to clean it."}
          </span>
        </div>
        {tickedWorktree.length > 0 && (
          <label className="docker-confirm">
            <input
              type="checkbox"
              checked={worktreeConfirm}
              onChange={(e) => setWorktreeConfirm(e.target.checked)}
              aria-label={`Confirm removing ${tickedWorktree.length} extra project copies, ${gb(worktreeBytes)}, for good`}
            />
            <span>
              I understand the {tickedWorktree.length} ticked extra project cop
              {tickedWorktree.length === 1 ? "y" : "ies"} ({gb(worktreeBytes)}) will be
              removed for good — there is no undo for the copy. The branches stay.
            </span>
          </label>
        )}
        {tickedDocker.length > 0 && (
          <label className="docker-confirm">
            <input
              type="checkbox"
              checked={dockerConfirm}
              onChange={(e) => setDockerConfirm(e.target.checked)}
              aria-label={`Confirm deleting ${tickedDocker.length} Docker things, ${gb(dockerBytes)}, for good`}
            />
            <span>
              I understand the {tickedDocker.length} ticked Docker thing
              {tickedDocker.length === 1 ? "" : "s"} ({gb(dockerBytes)}) cannot be put back —
              there is no undo.
            </span>
          </label>
        )}
        <div className="confirm-actions">
          <button type="button" className="btn big" onClick={onBack}>
            Not now
          </button>
          <button
            type="button"
            className="btn primary big"
            disabled={cleanDisabled}
            onClick={onClean}
          >
            <Icon name="sparkles" size={19} /> {totalCount === 0 ? "Clean" : `Clean ${totalCount} · ${gb(totalBytes)}`}
          </button>
        </div>
      </div>
      <p className="panel-note"><Icon name="info" size={14} /> Estimates. Changed since check = skipped, never forced.</p>
    </div>
  );
}

/* ---------- Results ---------- */

function OutcomeRow({
  title,
  status,
  plainReason,
  bytes,
  technical,
  techLines,
  warnings = [],
}: {
  title: string;
  status: string;
  plainReason: string;
  bytes: number;
  technical: boolean;
  techLines: string[];
  warnings?: string[];
}) {
  const done = ["quarantined", "deleted", "removed", "already-gone"].includes(status);
  return (
    <li className="outcome-row">
      <span className={done ? "outcome-mark done" : "outcome-mark skipped"} aria-hidden="true">
        <Icon name={done ? "check" : "x"} size={16} />
      </span>
      <div className="tick-body">
        <div className="tick-head">
          <span className="outcome-name">{title}</span>
          <span className="tick-size">{bytes > 0 ? gb(bytes) : ""}</span>
        </div>
        <div className="tick-meta">{plainReason}</div>
        {warnings.map((warning) => (
          <div key={warning} className="tick-note" role="status">
            Note: {warning}
          </div>
        ))}
        {technical && (
          <div className="tech-line mono break">
            status: {status}
            {techLines.map((line) => (
              <span key={line}>
                <br />
                {line}
              </span>
            ))}
          </div>
        )}
      </div>
    </li>
  );
}

function Results({
  result,
  names,
  technical,
  onCleaned,
  onHistory,
  onHome,
}: {
  result: CleanupResponse;
  names: Record<string, string>;
  technical: boolean;
  onCleaned: () => void;
  onHistory: () => void;
  onHome: () => void;
}) {
  const { summary } = result;
  const nameFor = (id: string, fallback: string) => names[id] ?? fallback;
  const skippedCount = summary.skipped_count + summary.failed_count;
  return (
    <div className="screen">
      <h1 className="page-title">
        {summary.cleaned_count > 0
          ? <><span className="success-check"><DrawCheck size={26} /></span> Done</>
          : <><Icon name="info" size={28} /> Nothing was cleaned</>}
      </h1>
      <p className="page-sub">
        {summary.cleaned_count > 0 && (
          <>
            Cleaned {summary.cleaned_count} thing{summary.cleaned_count === 1 ? "" : "s"}.{" "}
          </>
        )}
        {summary.reversible_bytes > 0 && (
          <>
            <Icon name="undo" size={15} /> {gb(summary.reversible_bytes)} put-back · {summary.retention_days} days.{" "}
          </>
        )}
        {summary.irreversible_est_bytes > 0 && (
          <><Icon name="trash" size={15} /> {gb(summary.irreversible_est_bytes)} deleted for good. </>
        )}
        {summary.docker_measured_bytes !== null && summary.docker_measured_bytes > 0 && (
          <>Docker measured {gb(summary.docker_measured_bytes)} actually reclaimed. </>
        )}
        {skippedCount > 0 && (
          <>
            {skippedCount} skipped — nothing forced.
          </>
        )}
        {result.cancelled && <> You stopped it partway; the rest was left alone.</>}
        {!isTauri && <> Demo simulation — nothing on this computer was touched.</>}
      </p>

      {result.filesystem && result.filesystem.outcomes.length > 0 && (
        <section className="review-group tone-safe">
          <header className="review-group-head">
            <div>
              <h2><Icon name="undo" size={18} /> Put-back files</h2>
              <p>Waiting in Cleaned items for {summary.retention_days} days.</p>
            </div>
          </header>
          <ul className="tick-list">
            {result.filesystem.outcomes.map((o) => (
              <OutcomeRow
                key={o.item_id}
                title={nameFor(o.item_id, o.path)}
                status={o.status}
                plainReason={o.plain_reason}
                bytes={o.allocated_bytes}
                technical={technical}
                warnings={o.warnings}
                techLines={[o.item_id, o.path, ...o.reasons]}
              />
            ))}
          </ul>
        </section>
      )}
      {result.worktrees && result.worktrees.outcomes.length > 0 && (
        <section className="review-group tone-worktree">
          <header className="review-group-head">
            <div>
              <h2><Icon name="git-branch" size={18} /> Extra copies</h2>
              <p>The copies are gone; the branches stay.</p>
            </div>
          </header>
          <ul className="tick-list">
            {result.worktrees.outcomes.map((o) => (
              <OutcomeRow
                key={o.item_id}
                title={nameFor(o.item_id, o.path)}
                status={o.status}
                plainReason={
                  o.branch
                    ? `${o.plain_reason} Branch '${o.branch}' stays.`
                    : o.plain_reason
                }
                bytes={o.est_bytes}
                technical={technical}
                warnings={o.warnings}
                techLines={[o.item_id, o.path, o.command ?? "", ...o.reasons].filter(Boolean)}
              />
            ))}
          </ul>
        </section>
      )}
      {result.docker && result.docker.outcomes.length > 0 && (
        <section className="review-group tone-docker">
          <header className="review-group-head">
            <div>
              <h2><Icon name="container" size={18} /> Docker · deleted</h2>
              <p>These cannot be put back.</p>
            </div>
          </header>
          <ul className="tick-list">
            {result.docker.outcomes.map((o) => (
              <OutcomeRow
                key={o.item_id}
                title={nameFor(o.item_id, o.display_label)}
                status={o.status}
                plainReason={o.plain_reason}
                bytes={o.est_bytes}
                technical={technical}
                warnings={o.warnings}
                techLines={[o.item_id, o.request ?? "", ...o.reasons].filter(Boolean)}
              />
            ))}
          </ul>
          {result.docker.notes.map((note) => (
            <p key={note} className="panel-note">
              {note}
            </p>
          ))}
        </section>
      )}
      {result.not_cleaned.length > 0 && (
        <section className="review-group tone-keep">
          <header className="review-group-head">
            <div>
              <h2><Icon name="lock" size={18} /> Left alone</h2>
              <p>Ticked, but Tidyard could not prove it was still safe — so it skipped them.</p>
            </div>
          </header>
          <ul className="tick-list">
            {result.not_cleaned.map((n) => (
              <OutcomeRow
                key={`${n.group}-${n.item_id}`}
                title={nameFor(n.item_id, n.item_id)}
                status={n.status}
                plainReason={n.plain_reason}
                bytes={0}
                technical={technical}
                techLines={[n.item_id]}
              />
            ))}
          </ul>
        </section>
      )}
      {result.notes.map((note) => (
        <p key={note} className="panel-note">
          {note}
        </p>
      ))}
      <div className="confirm-actions results-actions">
        <button type="button" className="btn primary big" onClick={onCleaned}>
          <Icon name="archive-restore" size={18} /> Cleaned
        </button>
        <button type="button" className="btn big" onClick={onHistory}>
          <Icon name="history" size={18} /> History
        </button>
        <button type="button" className="btn big" onClick={onHome}>
          <Icon name="home" size={18} /> Home
        </button>
      </div>
    </div>
  );
}

/* ---------- Cleaned items ---------- */

function CleanedItems({
  technical,
  onChanged,
}: {
  technical: boolean;
  onChanged: () => void;
}) {
  const [data, setData] = useState<CleanedItemsResponse | null>(null);
  const [message, setMessage] = useState<{ text: string; warnings: string[] } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [conflictUid, setConflictUid] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [now, setNow] = useState(() => Math.floor(Date.now() / 1000));
  const confirmRef = useRef<HTMLDivElement>(null);

  const load = useCallback(async () => {
    try {
      const response = await listCleanedItems();
      setData(response);
      setNow(response.now_unix);
    } catch (e) {
      setMessage({ text: String(e), warnings: [] });
    }
  }, []);
  useEffect(() => {
    void load();
    const timer = setInterval(() => setNow(Math.floor(Date.now() / 1000)), 60000);
    return () => clearInterval(timer);
  }, [load]);

  // Focus the inline confirm when it appears, so keyboard users
  // are not left hunting for the choice they just triggered.
  useEffect(() => {
    if (confirmDelete || conflictUid) {
      confirmRef.current
        ?.querySelector<HTMLButtonElement>("button")
        ?.focus();
    }
  }, [confirmDelete, conflictUid]);

  const putBack = async (uid: string, keepBoth: boolean) => {
    setBusy(uid);
    setMessage(null);
    try {
      const response = await restoreCleanedItem(uid, keepBoth, true);
      // plain_message carries the actual location (original place
      // or beside-the-new-one keep-both path); warnings are shown,
      // never swallowed.
      setMessage({ text: response.plain_message, warnings: response.warnings });
      setConflictUid(response.status === "conflict" ? uid : null);
      await load();
      if (response.status === "restored") onChanged();
    } catch (e) {
      setMessage({ text: String(e), warnings: [] });
    } finally {
      setBusy(null);
    }
  };
  const putBackBatch = async (uids: string[]) => {
    const warnings: string[] = [];
    let restored = 0;
    for (const uid of uids) {
      setBusy(uid);
      const response = await restoreCleanedItem(uid, false, true);
      warnings.push(...response.warnings);
      if (response.status !== "restored") {
        setMessage({
          text: `${restored > 0 ? `Put back ${restored} thing${restored === 1 ? "" : "s"}. ` : ""}${response.plain_message}`,
          warnings,
        });
        setConflictUid(response.status === "conflict" ? uid : null);
        break;
      }
      restored += 1;
      setMessage({ text: "Put back everything from that clean.", warnings });
    }
    setBusy(null);
    await load();
    if (restored > 0) onChanged();
  };
  const deleteNow = async (uid: string) => {
    setBusy(uid);
    setMessage(null);
    try {
      // The inline confirm above is the separate explicit
      // confirm; the backend enforces the flag too.
      const response = await deleteCleanedItemNow(uid, true);
      setMessage({ text: response.plain_message, warnings: response.warnings });
      setConfirmDelete(null);
      await load();
      if (response.status === "deleted") onChanged();
    } catch (e) {
      setMessage({ text: String(e), warnings: [] });
    } finally {
      setBusy(null);
    }
  };

  if (!data)
    return (
      <div className="empty" role="status">
        Loading Cleaned items… {message?.text}
      </div>
    );
  const batches = new Map<string, QuarantinedItem[]>();
  for (const item of data.items) {
    const rows = batches.get(item.batch_id) ?? [];
    rows.push(item);
    batches.set(item.batch_id, rows);
  }
  const totalBytes = data.items.reduce((s, i) => s + i.allocated_bytes, 0);

  return (
    <div className="screen">
      <h1 className="page-title"><Icon name="archive-restore" size={28} /> Cleaned items</h1>
      <p className="page-sub short-sub">
        <Icon name="undo" size={16} /> Put-back window: {data.retention_days} days. Not a backup.
        {!isTauri && " Demo data."}
      </p>
      {message && (
        <div className="banner warn review-banner" role="status" aria-live="polite">
          <p style={{ margin: 0 }}>{message.text}</p>
          {message.warnings.map((warning) => (
            <p key={warning} style={{ margin: "6px 0 0" }}>
              Note: {warning}
            </p>
          ))}
        </div>
      )}
      {data.notes.map((note) => (
        <p key={note} className="panel-note">
          {note}
        </p>
      ))}
      {data.problems.map((problem) => (
        <div key={problem.path} className="banner error review-banner" role="alert">
          A cleaned item could not be read ({problem.path}): {problem.message}. Tidyard left
          it alone.
        </div>
      ))}
      {data.items.length === 0 && (
        <div className="empty">
          <Icon name="archive" size={22} /> Nothing cleaned yet.
        </div>
      )}
      {data.items.length > 0 && (
        <p className="page-sub">
          {data.items.length} thing{data.items.length === 1 ? "" : "s"} · {gb(totalBytes)} waiting
        </p>
      )}
      {[...batches.entries()].map(([batchId, items]) => (
        <section key={batchId} className="review-group tone-safe">
          <header className="review-group-head">
            <div>
              <h2>
                Cleaned {dateTimePlain(Math.max(...items.map((i) => i.moved_at_unix)))}
              </h2>
              <p>
                {items.length} thing{items.length === 1 ? "" : "s"} ·{" "}
                {gb(items.reduce((s, i) => s + i.allocated_bytes, 0))}
              </p>
            </div>
            {items.length > 1 && (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                aria-label={`Put back everything from this clean, ${items.length} things, ${gb(items.reduce((s, i) => s + i.allocated_bytes, 0))}`}
                onClick={() => void putBackBatch(items.map((i) => i.uid))}
              >
                <Icon name="undo" size={16} /> Put back all
              </button>
            )}
          </header>
          <ul className="tick-list">
            {items.map((item) => {
              const damaged = item.payload_status === "damaged";
              const name = plainCleanedCategory(item.category);
              return (
                <li key={item.uid} className="tick-row">
                  <span className="cat-chip"><Icon name={categoryIcon(item.category)} size={18} /></span>
                  <div className="tick-body">
                    <div className="tick-head">
                      <span className="outcome-name">{name}</span>
                      <span className="tick-size">{gb(item.allocated_bytes)}</span>
                    </div>
                    <div className="tick-meta break">From {item.original_path}</div>
                    <div className="tick-meta">
                      Cleaned {dateTimePlain(item.moved_at_unix)} ·{" "}
                      <strong>{countdownPlain(item.expires_at_unix, now)}</strong> (until{" "}
                      {dateTimePlain(item.expires_at_unix)})
                    </div>
                    {damaged && (
                      <div className="tick-note">
                        This cleaned item is damaged and cannot be put back safely. You can
                        still delete it for good; the space it actually holds comes back,
                        which may be less than the size shown.
                      </div>
                    )}
                    {item.payload_status === "unverified" && (
                      <div className="tick-note">
                        Tidyard could not fully verify this older cleaned item.
                      </div>
                    )}
                    {item.hardlink_files > 0 && (
                      <div className="tick-note">
                        Some of its files are still linked from elsewhere, so deleting it
                        may free less than {gb(item.allocated_bytes)} — possibly nothing.
                      </div>
                    )}
                    {item.warnings.map((warning) => (
                      <div key={warning} className="tick-note">
                        Note: {warning}
                      </div>
                    ))}
                    {technical && (
                      <div className="tech-line mono break">
                        uid {item.uid} · batch {item.batch_id}
                        <br />
                        {item.item_id}
                        <br />
                        payload {item.payload_path} · {item.payload_status} ·{" "}
                        {humanize(item.apparent_bytes)} apparent /{" "}
                        {humanize(item.allocated_bytes)} allocated
                      </div>
                    )}
                    {conflictUid === item.uid ? (
                      <div className="inline-confirm" ref={confirmRef} role="group" aria-label={`Keep both choice for ${name}`}>
                        <p>
                          Something new is already at {item.original_path}. Put this back
                          beside it, keeping both? It will go to a new folder next to it
                          named like{" "}
                          <span className="mono break">
                            {item.original_path}.tidyard-restored-…
                          </span>{" "}
                          — the new one stays untouched, and apps looking at the original
                          place will still see the new one, not this copy. You can rename
                          it yourself afterwards if you want it back in charge.
                        </p>
                        <span className="group-actions">
                          <button
                            type="button"
                            className="btn primary"
                            disabled={busy !== null}
                            aria-label={`Keep both: put ${name}, ${gb(item.allocated_bytes)}, back beside the new one`}
                            onClick={() => void putBack(item.uid, true)}
                          >
                            Keep both — put it back beside it
                          </button>
                          <button
                            type="button"
                            className="btn"
                            aria-label={`Cancel putting back ${name}`}
                            onClick={() => setConflictUid(null)}
                          >
                            Cancel
                          </button>
                        </span>
                      </div>
                    ) : confirmDelete === item.uid ? (
                      <div className="inline-confirm danger" ref={confirmRef} role="group" aria-label={`Delete for good choice for ${name}`}>
                        <p>
                          Delete this for good now? It cannot be put back afterwards.{" "}
                          {damaged
                            ? `It is damaged, so the space back may be less than the ${gb(item.allocated_bytes)} shown.`
                            : item.hardlink_files > 0
                              ? `Its files are still linked from elsewhere, so this may free less than ${gb(item.allocated_bytes)} — possibly 0 bytes.`
                              : `The ${gb(item.allocated_bytes)} space comes back straight away.`}
                        </p>
                        <span className="group-actions">
                          <button
                            type="button"
                            className="btn danger"
                            disabled={busy !== null}
                            aria-label={`Yes, delete ${name}, ${gb(item.allocated_bytes)}, for good`}
                            onClick={() => void deleteNow(item.uid)}
                          >
                            <Icon name="trash" size={16} /> Yes, delete for good
                          </button>
                          <button
                            type="button"
                            className="btn"
                            aria-label={`Keep ${name} for now`}
                            onClick={() => setConfirmDelete(null)}
                          >
                            Keep it for now
                          </button>
                        </span>
                      </div>
                    ) : (
                      <span className="group-actions cleaned-actions">
                        <button
                          type="button"
                          className="btn primary"
                          disabled={busy !== null || damaged}
                          aria-label={`Put back ${name}, ${gb(item.allocated_bytes)}, to ${item.original_path}`}
                          onClick={() => void putBack(item.uid, false)}
                        >
                          <Icon name="undo" size={16} /> Put back
                        </button>
                        <button
                          type="button"
                          className="btn"
                          disabled={busy !== null}
                          aria-label={`Delete ${name}, ${gb(item.allocated_bytes)}, for good now`}
                          onClick={() => setConfirmDelete(item.uid)}
                        >
                          <Icon name="trash" size={16} /> Delete now
                        </button>
                      </span>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      ))}
      {technical && (
        <p className="panel-note mono break">Quarantine store: {data.quarantine_root}</p>
      )}
    </div>
  );
}

/* ---------- History ---------- */

const HISTORY_PAGE = 200;

function History({ technical }: { technical: boolean }) {
  const [data, setData] = useState<AuditHistoryResponse | null>(null);
  const [limit, setLimit] = useState(HISTORY_PAGE);
  const [message, setMessage] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<number | null>(null);
  const [exporting, setExporting] = useState(false);

  useEffect(() => {
    let live = true;
    getAuditHistory(limit)
      .then((response) => {
        if (live) setData(response);
      })
      .catch((e) => {
        if (live) setMessage(String(e));
      });
    return () => {
      live = false;
    };
  }, [limit]);

  if (!data)
    return (
      <div className="empty" role="status">
        Loading history… {message}
      </div>
    );
  const visible = data.entries.filter((e) => technical || !e.technical_only);
  const days = new Map<string, typeof visible>();
  for (const entry of visible) {
    const label = dayLabel(entry.row.at_unix);
    const rows = days.get(label) ?? [];
    rows.push(entry);
    days.set(label, rows);
  }
  // Export is always the full history (limit 0 = every row),
  // never just the capped page on screen.
  const exportJson = async () => {
    setExporting(true);
    try {
      const full = await getAuditHistory(0);
      const blob = new Blob([JSON.stringify(full, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = "tidyard-history.json";
      link.click();
      URL.revokeObjectURL(url);
      setMessage(`Exported all ${full.total} history entries.`);
    } catch (e) {
      setMessage(String(e));
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="screen">
      <h1 className="page-title"><Icon name="history" size={28} /> History</h1>
      <p className="page-sub short-sub">
        Cleaned, skipped, put back, deleted — newest first.
        {!isTauri && " Demo data."}
      </p>
      <div className="toolbar">
        <button
          type="button"
          className="btn"
          disabled={exporting}
          aria-label={`Export full history, all ${data.total} entries, as JSON`}
          onClick={() => void exportJson()}
        >
          <Icon name="download" size={16} /> Export JSON
        </button>
        <span className="count" role="status">
          Showing {data.entries.length} of {data.total} entr{data.total === 1 ? "y" : "ies"}
          {data.has_more ? " — older entries are not shown yet" : ""}
          {!technical && data.entries.length > visible.length
            ? ` · ${data.entries.length - visible.length} technical bookkeeping entries hidden (turn on Technical details to see them)`
            : ""}
        </span>
      </div>
      {message && (
        <div className="banner warn review-banner" role="status" aria-live="polite">
          {message}
        </div>
      )}
      {visible.length === 0 && (
        <div className="empty">
          <Icon name="history" size={22} /> Nothing yet.
        </div>
      )}
      {[...days.entries()].map(([label, entries]) => (
        <section key={label} className="history-day">
          <h2>{label}</h2>
          <ul className="tick-list">
            {entries.map((entry) => (
              <li key={entry.row.id} className="tick-row">
                <div className="tick-body">
                  <div className="tick-head">
                    <span className="outcome-name">{entry.plain_title}</span>
                    <span className="tick-meta">{dateTimePlain(entry.row.at_unix)}</span>
                  </div>
                  <div className="tick-meta break">{entry.plain_target}</div>
                  {entry.plain_reason && (
                    <div className="tick-meta">{entry.plain_reason}</div>
                  )}
                  {(technical || expanded === entry.row.id) && (
                    <div className="tech-line mono break">
                      action {entry.row.action} · result {entry.row.result ?? "—"} · verdict{" "}
                      {entry.row.verdict_at_action ?? "—"}
                      {entry.row.bytes_freed !== null &&
                        ` · bytes_freed ${entry.row.bytes_freed}`}
                      <br />
                      target {entry.row.target}
                      {entry.row.detail_json && (
                        <>
                          <br />
                          {entry.row.detail_json}
                        </>
                      )}
                    </div>
                  )}
                  {!technical && (
                    <button
                      type="button"
                      className="btn quiet tech-expander"
                      aria-expanded={expanded === entry.row.id}
                      aria-label={`${expanded === entry.row.id ? "Hide" : "Show"} technical details for ${entry.plain_title}`}
                      onClick={() =>
                        setExpanded(expanded === entry.row.id ? null : entry.row.id)
                      }
                    >
                      <Icon name="code" size={15} /> Technical
                    </button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {data.has_more && (
        <button
          type="button"
          className="btn big"
          aria-label={`Load more history, showing ${data.entries.length} of ${data.total} entries`}
          onClick={() => setLimit((current) => current + HISTORY_PAGE)}
        >
          <Icon name="chevron-down" size={17} /> Load more ({data.total - data.entries.length} older{" "}
          {data.total - data.entries.length === 1 ? "entry" : "entries"})
        </button>
      )}
    </div>
  );
}

/* ---------- Settings ---------- */

function Settings({
  technical,
  includeDocker,
  setIncludeDocker,
  onSaved,
}: {
  technical: boolean;
  includeDocker: boolean;
  setIncludeDocker: (v: boolean) => void;
  onSaved: () => void;
}) {
  const [loaded, setLoaded] = useState<ConfigResponse | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [rootsText, setRootsText] = useState("");
  const [quarantineDirText, setQuarantineDirText] = useState("");
  const [budgetGb, setBudgetGb] = useState("");
  const [freeFloorGb, setFreeFloorGb] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const [vhdxReport, setVhdxReport] = useState<VhdxReport | null>(null);
  const [vhdxAdminTick, setVhdxAdminTick] = useState(false);
  const [vhdxPrepared, setVhdxPrepared] = useState<PreparedVhdxScript | null>(null);
  const [vhdxMessage, setVhdxMessage] = useState<string | null>(null);
  const [autostartInfo, setAutostartInfo] = useState<AutostartInfo | null>(null);
  const [updateCheck, setUpdateCheck] = useState<UpdateCheck | null>(null);
  const [updateChecking, setUpdateChecking] = useState(false);
  const doctorRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    getConfig()
      .then((r) => {
        setLoaded(r);
        setConfig(r.config);
        setRootsText(r.config.roots.join("\n"));
        setQuarantineDirText(r.config.quarantine_dir ?? "");
        setBudgetGb(
          r.config.reclaimable_budget_bytes !== null
            ? String(Math.round((r.config.reclaimable_budget_bytes / 1e9) * 10) / 10)
            : "",
        );
        setFreeFloorGb(String(Math.round((r.config.free_space_floor_bytes / 1e9) * 10) / 10));
      })
      .catch((e) => setMessage(String(e)));
    getAutostartInfo()
      .then(setAutostartInfo)
      .catch(() => setAutostartInfo(null));
  }, []);

  useEffect(() => {
    if (doctorReport) {
      doctorRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }, [doctorReport]);

  if (!config || !loaded) return <div className="empty">Loading settings… {message}</div>;

  const toggle = (key: keyof Config["categories"]) =>
    setConfig({ ...config, categories: { ...config.categories, [key]: !config.categories[key] } });

  const save = async () => {
    const budget = budgetGb.trim() === "" ? null : Math.round(parseFloat(budgetGb) * 1e9);
    if (budget !== null && (!Number.isFinite(budget) || budget < 0)) {
      setMessage("That limit needs to be a number of GB, or left empty.");
      return;
    }
    const freeFloor = freeFloorGb.trim() === "" ? 0 : Math.round(parseFloat(freeFloorGb) * 1e9);
    if (!Number.isFinite(freeFloor) || freeFloor < 0) {
      setMessage("The free-space floor needs to be a number of GB (0 turns it off).");
      return;
    }
    const next: Config = {
      ...config,
      roots: rootsText
        .split("\n")
        .map((r) => r.trim())
        .filter(Boolean),
      reclaimable_budget_bytes: budget,
      free_space_floor_bytes: freeFloor,
      quarantine_dir: quarantineDirText.trim() === "" ? null : quarantineDirText.trim(),
    };
    try {
      const saved = await saveConfig(next);
      setLoaded(saved);
      setConfig(saved.config);
      getAutostartInfo()
        .then(setAutostartInfo)
        .catch(() => setAutostartInfo(null));
      setMessage(
        saved.warning ??
          "Saved. Tidyard is checking your disk again with the new settings — any ticks from before were cleared, so nothing is cleaned under old settings.",
      );
      onSaved();
    } catch (e) {
      setMessage(String(e));
    }
  };

  const lookFor: { key: keyof Config["categories"]; label: string; hint: string }[] = [
    { key: "projects", label: "My project folders", hint: "the folders listed above" },
    { key: "agent_state", label: "AI agent history", hint: "Claude, Codex, Cursor and similar" },
    { key: "package_caches", label: "Downloaded libraries", hint: "things apps download again when needed" },
    { key: "local_ci", label: "Test-runner files", hint: "from running automated tests here" },
    { key: "docker", label: "Docker app copies and data", hint: "app copies, saved data, build leftovers" },
  ];

  const doctorPlain = (name: string) =>
    (
      {
        git: "Project history tool (git)",
        home: "Your home folder",
        config: "Settings file",
        roots: "Folders to check",
        "history data dir": "Where past checks are remembered",
        docker: "Docker",
      } as Record<string, string>
    )[name] ?? name;

  return (
    <div className="screen">
      <h1 className="page-title"><Icon name="settings" size={28} /> Settings</h1>
      <p className="page-sub short-sub">
        Careful by default.
        {technical && (
          <>
            {" "}
            Config file <code>{loaded.path}</code>
            {loaded.exists ? "" : " (not created yet)"}
          </>
        )}
      </p>

      <div className="settings-grid">
        <section className="panel settings-section">
          <h2><Icon name="folder" size={19} /> Folders to check</h2>
          <p className="section-sub">
            Where your projects live, one folder per line. Tidyard also checks the usual places AI
            tools and apps use.
          </p>
          <label className="field">
            <span>Project folders</span>
            <textarea rows={4} value={rootsText} onChange={(e) => setRootsText(e.target.value)} />
          </label>
          <div className="toggle-list">
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.stay_on_device}
                onChange={(e) => setConfig({ ...config, stay_on_device: e.target.checked })}
              />
              <span className="toggle-label">Stay on this drive</span>
              <span className="toggle-hint">do not wander into plugged-in or network drives</span>
            </label>
          </div>
        </section>

        <section className="panel settings-section">
          <h2><Icon name="shield-check" size={19} /> How careful</h2>
          <p className="section-sub">
            Tidyard only calls something “Safe to clean” when it can prove it. These settings make
            it more or less patient, never less careful.
          </p>
          <div className="grid2">
            <label className="field">
              <span>Only suggest cleaning things unused for at least (days)</span>
              <input
                type="number"
                min={0}
                value={config.min_age_days}
                onChange={(e) => setConfig({ ...config, min_age_days: Number(e.target.value) })}
              />
            </label>
            <label className="field">
              <span>Warn me if everything Tidyard could clean passes (GB, empty = never)</span>
              <input
                type="number"
                min={0}
                step="0.5"
                value={budgetGb}
                onChange={(e) => setBudgetGb(e.target.value)}
              />
            </label>
            <label className="field">
              <span>Remember this many past checks</span>
              <input
                type="number"
                min={1}
                value={config.history_retention}
                onChange={(e) =>
                  setConfig({ ...config, history_retention: Number(e.target.value) })
                }
              />
            </label>
          </div>
          <div className="toggle-list">
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.history_enabled}
                onChange={(e) => setConfig({ ...config, history_enabled: e.target.checked })}
              />
              <span className="toggle-label">Remember past checks</span>
              <span className="toggle-hint">so Tidyard can show what grew since last time</span>
            </label>
          </div>
        </section>

        <section className="panel settings-section">
          <h2><Icon name="search" size={19} /> What to look for</h2>
          <p className="section-sub">Turn off anything you do not use.</p>
          <div className="toggle-list">
            <label className="toggle-row">
              <input type="checkbox" checked={includeDocker} onChange={(e) => setIncludeDocker(e.target.checked)} />
              <span className="toggle-label">Include Docker in the next check</span>
              <span className="toggle-hint">turn off if you do not use Docker</span>
            </label>
            {lookFor.map(({ key, label, hint }) => (
              <label className="toggle-row" key={key}>
                <input
                  type="checkbox"
                  checked={config.categories[key]}
                  onChange={() => toggle(key)}
                />
                <span className="toggle-label">{label}</span>
                <span className="toggle-hint">{hint}</span>
              </label>
            ))}
          </div>
        </section>

        <section className="panel settings-section">
          <h2><Icon name="sparkles" size={19} /> Cleaning &amp; put-back</h2>
          <p className="section-sub">
            Cleaned files wait in Cleaned items so you can put them back. Docker things and
            extra project copies cannot be put back: they are never ticked for you, and
            each group needs its own separate confirm before cleaning. Saving settings
            clears any ticks and checks the disk again.
          </p>
          <div className="grid2">
            <label className="field">
              <span>Keep cleaned items so they can be put back for (days, 1–90)</span>
              <input
                type="number"
                min={1}
                max={90}
                value={config.quarantine_retention_days}
                onChange={(e) =>
                  setConfig({ ...config, quarantine_retention_days: Number(e.target.value) })
                }
              />
            </label>
            <label className="field">
              <span>Where cleaned items wait (empty = Tidyard's default place)</span>
              <input
                type="text"
                value={quarantineDirText}
                onChange={(e) => setQuarantineDirText(e.target.value)}
                placeholder="Default"
              />
            </label>
          </div>
          <div className="toggle-list">
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.reclaim_enabled}
                onChange={(e) => setConfig({ ...config, reclaim_enabled: e.target.checked })}
              />
              <span className="toggle-label">Allow cleaning</span>
              <span className="toggle-hint">
                turn off and Tidyard refuses to clean, put back or delete anything
              </span>
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.recent_activity_blocks_remove}
                onChange={(e) =>
                  setConfig({ ...config, recent_activity_blocks_remove: e.target.checked })
                }
              />
              <span className="toggle-label">Check first if something was active recently</span>
              <span className="toggle-hint">
                off by default. When on, anything whose files changed in the last
                hour — or where an AI agent session for that project was active in
                the last hour — becomes Check first instead of Safe to clean, and
                is skipped if it becomes active while cleaning. Tidyard only
                checks session file times, never what is inside them. When off,
                recent activity is shown as a note and changes nothing.
              </span>
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.allow_check_first_quarantine}
                onChange={(e) =>
                  setConfig({ ...config, allow_check_first_quarantine: e.target.checked })
                }
              />
              <span className="toggle-label">Let me tick Check-first files myself</span>
              <span className="toggle-hint">
                only files, one by one, never ticked for you, always into Cleaned items so
                they can be put back. Docker things and extra project copies are never
                included in this — they keep their own separate confirms. Off by default.
              </span>
            </label>
          </div>
        </section>

        <section className="panel settings-section">
          <h2><Icon name="calendar" size={19} /> Schedule &amp; alerts</h2>
          <p className="section-sub">
            Tidyard can check your disk on a schedule and warn you before it fills up.
            Each scheduled check reports, and it also deletes for good any cleaned
            items whose put-back window has ended ({config.quarantine_retention_days}{" "}
            days) — even when automatic cleaning below is off — unless cleaning is
            turned off entirely. Tidyard notifies you when it deletes expired items.
            Cleaning new safe leftovers automatically is separate and off unless you
            turn it on below. Registering the schedule is done with the Tidyard command line
            for now: <code>tidyard schedule install</code> shows exactly what would be
            registered first, <code>tidyard schedule status</code> shows whether it is on,
            and <code>tidyard schedule uninstall</code> turns it off. Save these settings
            first, then run the install command.
          </p>
          <div className="grid2">
            <label className="field">
              <span>Check how often</span>
              <select
                value={config.scheduled_check_cadence}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    scheduled_check_cadence: e.target.value as Config["scheduled_check_cadence"],
                  })
                }
              >
                <option value="weekly">Every week</option>
                <option value="daily">Every day</option>
              </select>
            </label>
            <label className="field">
              <span>On which day (weekly checks)</span>
              <select
                value={config.scheduled_check_weekday}
                disabled={config.scheduled_check_cadence === "daily"}
                onChange={(e) =>
                  setConfig({ ...config, scheduled_check_weekday: e.target.value })
                }
              >
                {["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"].map(
                  (day) => (
                    <option key={day} value={day}>
                      {day[0].toUpperCase() + day.slice(1)}
                    </option>
                  ),
                )}
              </select>
            </label>
            <label className="field">
              <span>At what time</span>
              <input
                type="time"
                value={config.scheduled_check_time}
                onChange={(e) => setConfig({ ...config, scheduled_check_time: e.target.value })}
              />
            </label>
            <label className="field">
              <span>Warn me when free space drops below (GB, 0 = off)</span>
              <input
                type="number"
                min={0}
                step="1"
                value={freeFloorGb}
                onChange={(e) => setFreeFloorGb(e.target.value)}
              />
            </label>
            <label className="field">
              <span>…or below this much of the disk (%, 0 = off)</span>
              <input
                type="number"
                min={0}
                max={100}
                value={config.free_space_floor_percent}
                onChange={(e) =>
                  setConfig({ ...config, free_space_floor_percent: Number(e.target.value) })
                }
              />
            </label>
          </div>
          <div className="toggle-list">
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.notifications_enabled}
                onChange={(e) =>
                  setConfig({ ...config, notifications_enabled: e.target.checked })
                }
              />
              <span className="toggle-label">Notify me when a scheduled check finds a problem</span>
              <span className="toggle-hint">
                you are notified about alerts, expired items deleted for good, automatic
                cleaning runs and housekeeping problems; the notification only opens
                Tidyard to review — nothing is ever cleaned from the notification itself
              </span>
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.auto_clean_enabled}
                onChange={(e) =>
                  setConfig({ ...config, auto_clean_enabled: e.target.checked })
                }
              />
              <span className="toggle-label">Clean safe leftovers automatically</span>
              <span className="toggle-hint">
                off by default. When on, each scheduled check moves only proven
                Safe-to-clean files to Cleaned items, where you can put them back for{" "}
                {config.quarantine_retention_days} days. Docker things, extra project
                copies and Check-first items are never included, and Tidyard notifies you
                after every run. It only happens on scheduled checks, never when you open
                Tidyard yourself.
              </span>
            </label>
          </div>
          {config.auto_clean_enabled && (
            <p className="section-sub" role="status">
              Automatic cleaning is ON. Save settings, then make sure the schedule is
              registered (<code>tidyard schedule status</code>) — without a schedule,
              nothing runs automatically.
            </p>
          )}
        </section>

        <section className="panel settings-section">
          <h2><Icon name="bell" size={19} /> Tray &amp; updates</h2>
          <p className="section-sub">
            The tray icon (near the clock) shows your last check and whether scheduled
            checks are on, with shortcuts to open Tidyard, check your disk, or see Cleaned
            items. It never checks or cleans anything by itself.
          </p>
          <div className="toggle-list">
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.show_tray_icon}
                onChange={(e) => setConfig({ ...config, show_tray_icon: e.target.checked })}
              />
              <span className="toggle-label">Show the tray icon</span>
              <span className="toggle-hint">
                while Tidyard is running. Turning this off also turns off
                close-to-tray below, so Tidyard can never be hidden with no way back.
              </span>
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.close_to_tray}
                disabled={!config.show_tray_icon}
                onChange={(e) => setConfig({ ...config, close_to_tray: e.target.checked })}
              />
              <span className="toggle-label">Closing the window hides Tidyard to the tray</span>
              <span className="toggle-hint">
                off by default: closing quits Tidyard. When on, Tidyard keeps running
                quietly in the tray — open it from there, or quit from the tray menu.
                {!config.show_tray_icon && " Turn the tray icon on first."}
              </span>
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={config.start_at_login}
                onChange={(e) => setConfig({ ...config, start_at_login: e.target.checked })}
              />
              <span className="toggle-label">Start Tidyard when I sign in</span>
              <span className="toggle-hint">
                off by default. Saving registers it for your user account only (no
                administrator needed). It only opens the window; scheduled checks stay
                as you set them above.
              </span>
            </label>
          </div>
          {autostartInfo && (
            <p className="section-sub" role="status">
              {autostartInfo.plain_summary}
            </p>
          )}
          <p className="section-sub">
            Tidyard never checks for updates in the background and never downloads or
            installs anything by itself. This button asks GitHub Releases for the latest
            published version, only when you click it.
          </p>
          <button
            className="btn"
            disabled={updateChecking}
            onClick={() => {
              setUpdateChecking(true);
              checkForUpdates()
                .then(setUpdateCheck)
                .catch((e) =>
                  setUpdateCheck({
                    status: "check_failed",
                    current_version: "",
                    latest_version: null,
                    published_at: null,
                    releases_url: "https://github.com/mzubairsiraj/tidyard/releases",
                    plain_summary: `Could not check for updates: ${String(e)}`,
                  }),
                )
                .finally(() => setUpdateChecking(false));
            }}
          >
            <Icon name="refresh" size={16} className={updateChecking ? "spin-slow" : undefined} /> {updateChecking ? "Checking…" : "Check for updates"}
          </button>
          {updateCheck && (
            <p className="section-sub" role="status">
              {updateCheck.plain_summary}
            </p>
          )}
        </section>

        <section className="panel settings-section">
          <h2><Icon name="heart-pulse" size={19} /> Health check</h2>
          <p className="section-sub">
            Quick read-only checks that Tidyard can see what it needs: your folders, settings, and
            Docker if you use it.
          </p>
          <button
            className="btn"
            onClick={() =>
              runDoctor()
                .then(setDoctorReport)
                .catch((e) => setMessage(String(e)))
            }
          >
            <Icon name="heart-pulse" size={17} /> Run health check
          </button>
          <div ref={doctorRef}>
            {doctorReport && (
              <>
                <p className="doctor-summary">
                  {doctorReport.healthy
                    ? "All good — Tidyard can see what it needs."
                    : "Something needs attention below. Tidyard still only reads, so nothing is at risk."}
                </p>
                <table className="ledger doctor-ledger">
                  <tbody>
                    {doctorReport.checks.map((c) => (
                      <tr key={c.name}>
                        <td className="ev-cell">
                          <span
                            className={`ev-status ev-${c.status === "ok" ? "pass" : c.status === "warn" ? "unknown" : "fail"}`}
                          >
                            {c.status === "ok" ? "good" : c.status === "warn" ? "note" : "problem"}
                          </span>
                        </td>
                        <td>
                          <div className="ev-name">{doctorPlain(c.name)}</div>
                          <div className="ev-detail">{c.detail}</div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </>
            )}
          </div>
        </section>

        <section className="panel settings-section">
          <h2><Icon name="container" size={19} /> Docker / Linux disk file</h2>
          <p className="section-sub">
            Docker and Linux (WSL) keep their files inside one big disk file on Windows.
            Cleaning inside Docker frees space in there, but the file itself only shrinks
            when it is compacted — a separate step that needs an administrator PowerShell.
            Tidyard explains and prepares the exact steps; it never runs them and never
            asks for administrator rights itself.
          </p>
          <button
            className="btn"
            onClick={() =>
              getVhdxReport()
                .then((r) => {
                  setVhdxReport(r);
                  setVhdxPrepared(null);
                  // A fresh check is a fresh set: the tick must
                  // be given again for what is now shown (M3).
                  setVhdxAdminTick(false);
                  setVhdxMessage(null);
                })
                .catch((e) => {
                  setVhdxAdminTick(false);
                  setVhdxMessage(String(e));
                })
            }
          >
            <Icon name="hard-drive" size={17} /> Check disk files
          </button>
          {vhdxMessage && (
            <p className="section-sub" role="status">
              {vhdxMessage}
            </p>
          )}
          {vhdxReport && (
            <>
              {vhdxReport.files.length === 0 ? (
                <p className="section-sub">
                  No Docker/Linux disk files found in the usual places.
                </p>
              ) : (
                <table className="ledger doctor-ledger">
                  <tbody>
                    {vhdxReport.files.map((f) => (
                      <tr key={f.path}>
                        <td>
                          <div className="ev-name">
                            {f.label} — {gb(f.size_bytes)}
                          </div>
                          <div className="ev-detail">{f.plain_explanation}</div>
                          {technical && <div className="ev-detail">{f.path}</div>}
                          {technical && f.found_via && (
                            <div className="ev-detail">
                              Found through {f.found_via}; the path above is
                              the real file a script would name.
                            </div>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <table className="ledger doctor-ledger">
                <tbody>
                  {vhdxReport.checks.map((c) => (
                    <tr key={c.id}>
                      <td className="ev-cell">
                        <span
                          className={`ev-status ev-${c.status === "ok" ? "pass" : c.status === "blocker" ? "fail" : "unknown"}`}
                        >
                          {c.status === "ok" ? "good" : c.status === "blocker" ? "stop" : "note"}
                        </span>
                      </td>
                      <td>
                        <div className="ev-detail">{c.plain}</div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {vhdxReport.files.length > 0 && !vhdxPrepared && (
                <>
                  <label className="toggle-row">
                    <input
                      type="checkbox"
                      checked={vhdxAdminTick}
                      onChange={(e) => setVhdxAdminTick(e.target.checked)}
                    />
                    <span>
                      I understand Tidyard only writes a script file, and I will quit
                      Docker Desktop, back up anything that matters, then read and run
                      the script myself as administrator.
                    </span>
                  </label>
                  <button
                    className="btn"
                    disabled={!vhdxAdminTick}
                    onClick={() =>
                      prepareVhdxCompact(
                        vhdxAdminTick,
                        vhdxReport.files.map((f) => f.path),
                      )
                        .then((p) => {
                          setVhdxPrepared(p);
                          setVhdxAdminTick(false);
                          setVhdxMessage(null);
                        })
                        .catch((e) => {
                          // Consumed tick: a refusal (including a
                          // changed file set) needs a fresh check
                          // and a fresh tick.
                          setVhdxAdminTick(false);
                          setVhdxMessage(String(e));
                        })
                    }
                  >
                    <Icon name="file" size={16} /> Prepare script
                  </button>
                </>
              )}
              {vhdxPrepared && (
                <>
                  <p className="section-sub" role="status">
                    {vhdxPrepared.plain_summary}
                  </p>
                  <p className="section-sub">
                    The script covers exactly these disk files:
                  </p>
                  <table className="ledger doctor-ledger">
                    <tbody>
                      {vhdxPrepared.files.map((f) => (
                        <tr key={f.path}>
                          <td>
                            <div className="ev-name">
                              {f.label} — {gb(f.size_bytes)}
                            </div>
                            <div className="ev-detail">{f.path}</div>
                            {f.found_via && (
                              <div className="ev-detail">
                                Found through {f.found_via}
                              </div>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  <p className="section-sub">
                    Script: {vhdxPrepared.script_path}
                    <br />
                    SHA-256: {vhdxPrepared.script_sha256} — check it with
                    Get-FileHash before running the script as administrator.
                    <br />
                    Run it yourself: {vhdxPrepared.run_command}
                  </p>
                  <ol className="section-sub">
                    {vhdxPrepared.steps.map((s) => (
                      <li key={s}>{s}</li>
                    ))}
                  </ol>
                </>
              )}
              {vhdxReport.notes.map((n) => (
                <p className="section-sub" key={n}>
                  {n}
                </p>
              ))}
            </>
          )}
        </section>
      </div>

      <div className="settings-save">
        <button className="btn primary big" onClick={() => void save()}>
          <Icon name="check" size={18} /> Save settings
        </button>
        {message && (
          <span className="save-message" role="status" aria-live="polite">
            {message}
          </span>
        )}
      </div>
    </div>
  );
}
