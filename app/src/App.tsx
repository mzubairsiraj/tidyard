import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { cancelScan, getConfig, isTauri, runDoctor, runScan, saveConfig } from "./api";
import { dateLabel, humanize } from "./format";
import {
  gb,
  lastUsedPlain,
  plainCategory,
  plainEvidence,
  plainKind,
  plainReason,
  signedGb,
  VERDICT_PLAIN,
} from "./plain";
import type { Config, ConfigResponse, DoctorReport, Item, ScanResponse, Verdict } from "./types";

// Round 3: simple first. The main audience is normal people who use AI
// agents and whose disk filled up — not only developers. Plain words,
// one big answer, three groups (Safe to clean / Check first / In use —
// keep), technical detail behind a toggle that defaults off.

type Screen = "home" | "items" | "plan" | "settings";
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
      <span className="pill-dot" aria-hidden="true" />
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

export default function App() {
  const [screen, setScreen] = useState<Screen>("home");
  const [scan, setScan] = useState<ScanResponse | null>(null);
  const [stage, setStage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Item | null>(null);
  const [includeDocker, setIncludeDocker] = useState(true);
  const [verdictFilter, setVerdictFilter] = useState<VerdictFilter>("ALL");
  const [technical, setTechnical] = useState(false);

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

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setSelected(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const scanning = stage !== null;
  const goItems = (filter: VerdictFilter) => {
    setVerdictFilter(filter);
    setScreen("items");
  };

  return (
    <div className="shell">
      <header className="topbar">
        <div className="brand">
          <BrandMark />
          <div className="brand-text">
            <span className="brand-name">Tidyard</span>
            <span className="brand-tag">Free up space, safely</span>
          </div>
        </div>
        <nav className="tabs" aria-label="Screens">
          {(
            [
              ["home", "Home"],
              ["items", "Everything found"],
              ["plan", "Cleanup plan"],
              ["settings", "Settings"],
            ] as [Screen, string][]
          ).map(([s, label]) => (
            <button key={s} className={screen === s ? "tab active" : "tab"} onClick={() => setScreen(s)}>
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
            Technical details
          </label>
          {scanning ? (
            <button className="btn" onClick={() => void cancelScan()}>
              Stop checking
            </button>
          ) : (
            <button className="btn primary" onClick={() => void doScan()}>
              Check my disk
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
        <div className="banner error">
          Something went wrong while checking: {error}
        </div>
      )}
      {scan?.history_warning && <div className="banner warn">{scan.history_warning}</div>}
      {scan?.over_budget && (
        <div className="banner warn">
          The safe-to-clean amount ({gb(scan.plan.totals.est_bytes)}) is above the limit you set
          in Settings{scan.budget_bytes !== null ? ` (${gb(scan.budget_bytes)})` : ""}.
        </div>
      )}

      <main className="main">
        {!scan && scanning && <ScanningState stage={stage} />}
        {!scan && !scanning && screen !== "settings" && (
          <EmptyState onScan={() => void doScan()} error={error} />
        )}
        {scan && screen === "home" && (
          <Home
            scan={scan}
            technical={technical}
            scanning={scanning}
            onProof={setSelected}
            onGroup={goItems}
            onPlan={() => setScreen("plan")}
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
        {scan && screen === "plan" && <PlanView scan={scan} technical={technical} />}
        {screen === "settings" && <Settings technical={technical} includeDocker={includeDocker} setIncludeDocker={setIncludeDocker} />}
      </main>

      <footer className="app-foot">
        Tidyard only looks — it deletes nothing. Anything it suggests, you approve first.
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
        <h1 className="state-title">Checking your disk</h1>
        <ol className="stage-list">
          {STAGES.map(([key, label], i) => (
            <li key={key} className={i < activeIndex ? "done" : i === activeIndex ? "active" : ""}>
              <span className="stage-tick" aria-hidden="true">
                {i < activeIndex ? "✓" : ""}
              </span>
              {label}
            </li>
          ))}
        </ol>
        <p className="state-note">
          This only reads. Nothing is deleted, and nothing leaves this computer.
        </p>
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
            : "AI tools, app builders and downloads leave a lot behind. Tidyard finds it, sorts it into “safe to clean”, “check first” and “in use”, and explains why — in plain words."}
        </p>
        <button className="btn primary big" onClick={onScan}>
          Check my disk
        </button>
        <p className="state-note small">Tidyard only looks. It deletes nothing.</p>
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
      <p className="headline-sub">
        Tidyard checked {discovery.totals.items} things
        {disk && (
          <>
            {" "}
            · {gb(disk.available_bytes)} free of {gb(disk.total_bytes)}
          </>
        )}
        {diff && diff.delta_allocated_bytes !== 0 && (
          <> · {signedGb(diff.delta_allocated_bytes)} since the last check</>
        )}
        {scanning && <> · checking again now…</>}
      </p>

      <section className="safe-card" aria-label="Safe to clean">
        <div className="safe-main">
          <span className="safe-label">Can be safely cleaned</span>
          <span className="safe-number">{gb(safeBytes)}</span>
          <span className="safe-sub">
            {plan.totals.actions} things, checked one by one. Nothing is deleted yet — you
            approve first, always.
          </span>
        </div>
        <button className="btn primary big" onClick={onPlan}>
          See what can be cleaned
        </button>
      </section>

      <div className="group-row" role="group" aria-label="Results by group">
        {groups.map(({ verdict, count, bytes }) => (
          <button
            key={verdict}
            type="button"
            className={`group-card g-${verdict === "REMOVE" ? "safe" : verdict === "KEEP-ACTIVE" ? "keep" : "check"}`}
            onClick={() => onGroup(verdict)}
          >
            <span className="group-head">
              <VerdictPill verdict={verdict} />
              <span className="group-size">{gb(bytes)}</span>
            </span>
            <span className="group-count">
              {count} {count === 1 ? "thing" : "things"}
            </span>
            <span className="group-blurb">{VERDICT_PLAIN[verdict].blurb}</span>
            <span className="group-link">See them →</span>
          </button>
        ))}
      </div>

      <div className="home-grid">
        <section className="panel">
          <h2>What&apos;s taking the space</h2>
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
                {VERDICT_PLAIN[verdict].label} {gb(allocated)} on disk
              </span>
            ))}
          </div>
          <div className="cat-list">
            {categories.map((c) => (
              <div className="cat-row" key={c.category}>
                <span className="cat-name">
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
          <p className="panel-note">
            Pink part of each bar = safe to clean. Sizes are what is really on the disk
            {technical && <> ({humanize(accounted)} allocated, {humanize(discovery.totals.apparent_bytes)} apparent)</>}.
          </p>
        </section>

        <section className="panel">
          <h2>Biggest things found</h2>
          <ol className="big-list">
            {biggest.map((item) => {
              const kind = plainKind(item);
              return (
                <li key={item.id}>
                  <button type="button" className="big-row" onClick={() => onProof(item)}>
                    <span className="big-main">
                      <span className="big-name">{kind.name}</span>
                      <span className="big-explain">{kind.explain}</span>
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
            See everything found →
          </button>
        </section>
      </div>

      {(discovery.errors.length > 0 || discovery.notes.length > 0) && (
        <div className="scan-notes">
          {[...discovery.errors, ...discovery.notes].map((n) => (
            <p key={n}>{n}</p>
          ))}
        </div>
      )}
      <div className="foot-note">
        Checked {discovery.roots_scanned.join(", ") || "the usual places AI tools and apps use"} in{" "}
        {(discovery.elapsed_ms / 1000).toFixed(0)} seconds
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
        {filter === "ALL" ? "Everything" : VERDICT_PLAIN[filter].label}
        <span className="chip-meta">
          {rows.length} · {gb(bytes)}
        </span>
      </button>
    );
  };

  return (
    <div className="screen">
      <h1 className="page-title">Everything found</h1>
      <p className="page-sub">
        Tap anything to see why Tidyard put it in its group. Nothing here is deleted.
      </p>
      <div className="toolbar">
        <div className="chip-row">
          {chip("ALL")}
          {VERDICTS.map((v) => chip(v))}
        </div>
        <input
          className="search"
          placeholder="Search, e.g. Codex, build, project name"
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
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  className={`item-row${isSelected ? " selected" : ""}${isFocused ? " focused" : ""}`}
                  style={{ transform: `translateY(${row.start}px)` }}
                  onClick={() => {
                    setFocusIndex(row.index);
                    onSelect(item);
                  }}
                >
                  <span className="item-main">
                    <span className="item-name">{kind.name}</span>
                    <span className="item-explain">
                      {kind.explain} · {lastUsedPlain(item.last_used_at_unix)}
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
                  <span className="chevron" aria-hidden="true">
                    ›
                  </span>
                </button>
              );
            })}
          </div>
          {filtered.length === 0 && (
            <div className="empty">
              Nothing matches that search. Try a shorter word, or tap “Everything” above.
            </div>
          )}
        </div>
      </div>
      <div className="foot-note">
        “Can go” is an estimate. If Tidyard is not sure, it says “Check first” — never “Safe”.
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
  useEffect(() => setShowTech(technical), [technical, item.id]);
  const kind = plainKind(item);
  const title =
    item.verdict === "REMOVE"
      ? "Why is this safe to clean?"
      : item.verdict === "NEEDS-DECISION"
        ? "Why check first?"
        : "Why keep this?";

  return (
    <>
      <div className="drawer-scrim" onClick={onClose} aria-hidden="true" />
      <aside className="drawer" aria-label={`${title} ${kind.name}`}>
        <div className="drawer-head">
          <VerdictPill verdict={item.verdict} />
          <button className="btn quiet" onClick={onClose} aria-label="Close">
            <svg width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" strokeLinecap="round" />
            </svg>
          </button>
        </div>
        <h2 className="drawer-title">{kind.name}</h2>
        <p className="drawer-explain">{kind.explain}</p>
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
          {[...new Set(item.reasons.map((r) => plainReason(r, item)))].map((line) => (
            <li key={line}>{line}</li>
          ))}
          {item.evidence
            .filter((e) => !e.name.toLowerCase().includes("process"))
            .map((e, idx) => (
              <li key={`${e.name}-${idx}`} className={e.status === "pass" ? "why-ok" : "why-warn"}>
                {plainEvidence(e.name, e.status, e.detail)}
              </li>
            ))}
          {item.reasons.length === 0 && item.evidence.length === 0 && (
            <li>No checks recorded for this one.</li>
          )}
        </ul>
        <p className="drawer-foot">
          {item.verdict === "REMOVE"
            ? "Every check passed. If even one check were unsure, this would say “Check first” instead."
            : item.verdict === "NEEDS-DECISION"
              ? "Tidyard could not prove this is safe, so it asks you. Nothing happens without your decision."
              : "Tidyard leaves this alone. Cleaning it could break an app or lose work."}
        </p>

        <button
          type="button"
          className="btn quiet tech-expander"
          onClick={() => setShowTech((v) => !v)}
          aria-expanded={showTech}
        >
          {showTech ? "Hide technical details" : "Show technical details"}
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

/* ---------- Cleanup plan ---------- */

function PlanView({ scan, technical }: { scan: ScanResponse; technical: boolean }) {
  const { plan } = scan;
  const [showTech, setShowTech] = useState(technical);
  useEffect(() => setShowTech(technical), [technical]);

  const groups = useMemo(() => {
    const byLabel = new Map<string, typeof plan.actions>();
    for (const action of plan.actions) {
      const plain = plainCategory(action.category, action.category_label);
      const rows = byLabel.get(plain) ?? [];
      rows.push(action);
      byLabel.set(plain, rows);
    }
    return [...byLabel.entries()].map(([label, actions]) => ({
      label,
      actions,
      subtotal: actions.reduce((s, a) => s + a.est_bytes, 0),
    }));
  }, [plan.actions]);

  const itemById = useMemo(
    () => new Map(scan.discovery.items.map((i) => [i.id, i])),
    [scan.discovery.items],
  );

  return (
    <div className="screen">
      <h1 className="page-title">Here&apos;s what would be cleaned</h1>
      <p className="page-sub">
        Nothing is deleted yet. This version of Tidyard deletes nothing at all — it shows you the
        list first, so you can decide with proof.
      </p>

      <section className="safe-card">
        <div className="safe-main">
          <span className="safe-label">You would get back about</span>
          <span className="safe-number">{gb(plan.totals.est_bytes)}</span>
          <span className="safe-sub">
            from {plan.totals.actions} things, safest first. “Check first” and “In use” things are
            never on this list.
          </span>
        </div>
      </section>

      {plan.actions.length === 0 && (
        <div className="empty">
          Nothing is proven safe to clean right now. That means Tidyard is being careful, not that
          it found nothing.
        </div>
      )}

      {groups.map((group) => (
        <section key={group.label} className="plan-group">
          <header className="plan-group-head">
            <h2>{group.label}</h2>
            <span className="group-meta">
              {group.actions.length} {group.actions.length === 1 ? "thing" : "things"} ·{" "}
              {gb(group.subtotal)}
            </span>
          </header>
          <ol className="actions">
            {group.actions.map((a) => {
              const item = itemById.get(a.item_id);
              const kind = item ? plainKind(item) : null;
              return (
                <li key={a.item_id} className="action">
                  <span className="action-check" aria-hidden="true">
                    ✓
                  </span>
                  <div className="action-body">
                    <div className="action-head">
                      <span className="action-name">{kind ? kind.name : a.path_or_ref}</span>
                      <span className="action-est">{gb(a.est_bytes)}</span>
                    </div>
                    <div className="action-meta">
                      {a.reasons.map((r) => plainReason(r, item)).join(" · ")}
                    </div>
                    {showTech && <code className="command">would run: {a.command}</code>}
                  </div>
                </li>
              );
            })}
          </ol>
        </section>
      ))}

      <button
        type="button"
        className="btn quiet tech-expander"
        onClick={() => setShowTech((v) => !v)}
        aria-expanded={showTech}
      >
        {showTech ? "Hide technical details" : "Show technical details"}
      </button>
      {showTech && (
        <div className="tech-box">
          <h4>Good to know</h4>
          <ul className="notes">
            {plan.caveats.map((c) => (
              <li key={c}>{c}</li>
            ))}
          </ul>
        </div>
      )}
      {!showTech && (
        <p className="panel-note">
          Sizes are honest estimates — the exact space back can differ a little. Saved app data
          and your AI history are never on this list.
        </p>
      )}
    </div>
  );
}

/* ---------- Settings ---------- */

function Settings({ technical, includeDocker, setIncludeDocker }: { technical: boolean; includeDocker: boolean; setIncludeDocker: (v: boolean) => void }) {
  const [loaded, setLoaded] = useState<ConfigResponse | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [rootsText, setRootsText] = useState("");
  const [budgetGb, setBudgetGb] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const doctorRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    getConfig()
      .then((r) => {
        setLoaded(r);
        setConfig(r.config);
        setRootsText(r.config.roots.join("\n"));
        setBudgetGb(
          r.config.reclaimable_budget_bytes !== null
            ? String(Math.round((r.config.reclaimable_budget_bytes / 1e9) * 10) / 10)
            : "",
        );
      })
      .catch((e) => setMessage(String(e)));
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
    const next: Config = {
      ...config,
      roots: rootsText
        .split("\n")
        .map((r) => r.trim())
        .filter(Boolean),
      reclaimable_budget_bytes: budget,
    };
    try {
      const saved = await saveConfig(next);
      setLoaded(saved);
      setConfig(saved.config);
      setMessage("Saved. Tap “Check my disk” to use the new settings.");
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
      <h1 className="page-title">Settings</h1>
      <p className="page-sub">
        Most people never need to change these. Tidyard is careful by default.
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
          <h2>Folders to check</h2>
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
          <h2>How careful to be</h2>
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
              <span>Warn me if safe-to-clean passes (GB, empty = never)</span>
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
          <h2>What to look for</h2>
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
          <h2>Health check</h2>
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
            Run health check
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
      </div>

      <div className="settings-save">
        <button className="btn primary big" onClick={() => void save()}>
          Save settings
        </button>
        {message && <span className="save-message">{message}</span>}
      </div>
    </div>
  );
}
