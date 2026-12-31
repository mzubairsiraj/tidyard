import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { cancelScan, getConfig, isTauri, runDoctor, runScan, saveConfig } from "./api";
import { ageLabel, dateLabel, humanize, signedHumanize } from "./format";
import type { Config, ConfigResponse, DoctorReport, Item, ScanResponse, Verdict } from "./types";

type Screen = "yard" | "items" | "plan" | "settings";
type SortKey = "allocated" | "apparent" | "reclaimable" | "age" | "path";
type VerdictFilter = Verdict | "ALL";

const VERDICTS: Verdict[] = ["REMOVE", "NEEDS-DECISION", "KEEP-ACTIVE"];
const VERDICT_WORD: Record<Verdict, string> = {
  REMOVE: "Remove",
  "NEEDS-DECISION": "Needs decision",
  "KEEP-ACTIVE": "Keep active",
};
const STAGES = [
  ["loading-config", "Loading config"],
  ["discovering", "Surveying roots, caches and Docker"],
  ["planning", "Classifying and drafting the reclaim plan"],
  ["recording-history", "Recording scan history"],
] as const;

function Stamp({ verdict }: { verdict: Verdict }) {
  const cls = verdict === "REMOVE" ? "stamp remove" : verdict === "KEEP-ACTIVE" ? "stamp keep" : "stamp needs";
  return (
    <span className={cls}>
      <span className="tick" aria-hidden="true" />
      {verdict}
    </span>
  );
}

function BrandMark() {
  // The yard in miniature: three plots, one of them marked reclaimable.
  return (
    <svg className="brand-mark" width="30" height="30" viewBox="0 0 30 30" aria-hidden="true">
      <rect x="1.5" y="1.5" width="27" height="27" fill="none" stroke="currentColor" strokeWidth="1.5" />
      <path d="M1.5 12h16M17.5 1.5V12M10 12v16.5M10 20h18.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
      <rect x="19" y="3.5" width="7.5" height="6.5" fill="#f43f5e" />
    </svg>
  );
}

function shortName(path: string): string {
  const clean = path.replace(/…$/, "");
  const parts = clean.split(/[\\/:]/).filter(Boolean);
  const last = parts[parts.length - 1] ?? path;
  if (last === "node_modules" && parts.length > 1) return `${parts[parts.length - 2]} node_modules`;
  if (last === "target" && parts.length > 1) return `${parts[parts.length - 2]} target`;
  if (last === ".next" && parts.length > 1) return `${parts[parts.length - 2]} .next`;
  if (last === "store" && parts.length > 1) return `${parts[parts.length - 2]} store`;
  if (last === "cache" && parts.length > 1) return `${parts[parts.length - 2].replace(/^\./, "")} cache`;
  if (last.includes(":") && parts.length > 1) return `${parts[parts.length - 2]}:${last.split(":").pop()}`;
  return last;
}

export default function App() {
  const [screen, setScreen] = useState<Screen>("yard");
  const [scan, setScan] = useState<ScanResponse | null>(null);
  const [stage, setStage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Item | null>(null);
  const [includeDocker, setIncludeDocker] = useState(true);
  const [verdictFilter, setVerdictFilter] = useState<VerdictFilter>("ALL");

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
  const openProof = (item: Item) => setSelected(item);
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
            <span className="brand-tag">tidy your dev yard</span>
          </div>
        </div>
        <nav className="tabs" aria-label="Screens">
          {(
            [
              ["yard", "Yard"],
              ["items", "Items"],
              ["plan", "Reclaim plan"],
              ["settings", "Settings"],
            ] as [Screen, string][]
          ).map(([s, label]) => (
            <button key={s} className={screen === s ? "tab active" : "tab"} onClick={() => setScreen(s)}>
              {label}
            </button>
          ))}
        </nav>
        <div className="topbar-actions">
          <label className="docker-toggle">
            <input
              type="checkbox"
              checked={includeDocker}
              onChange={(e) => setIncludeDocker(e.target.checked)}
            />
            Docker
          </label>
          {scanning ? (
            <button className="btn" onClick={() => void cancelScan()}>
              Cancel scan
            </button>
          ) : (
            <button className="btn primary" onClick={() => void doScan()}>
              Scan
            </button>
          )}
        </div>
        {scanning && <div className="scan-progress" aria-hidden="true"><span /></div>}
      </header>

      {!isTauri && (
        <div className="demo-strip">
          <span className="dot" aria-hidden="true" />
          Demo data, browser preview only — open the desktop app for a live scan of this machine
        </div>
      )}
      {error && <div className="banner error">{error}</div>}
      {scan?.history_warning && <div className="banner warn">{scan.history_warning}</div>}
      {scan?.over_budget && (
        <div className="banner warn">
          Reclaimable estimate {humanize(scan.plan.totals.est_bytes)} exceeds your budget{" "}
          {scan.budget_bytes !== null ? humanize(scan.budget_bytes) : ""}.
        </div>
      )}

      <main className="main">
        {!scan && scanning && <ScanningState stage={stage} />}
        {!scan && !scanning && screen !== "settings" && (
          <EmptyState onScan={() => void doScan()} error={error} />
        )}
        {scan && screen === "yard" && (
          <Yard scan={scan} onProof={openProof} onVerdict={goItems} scanning={scanning} stage={stage} />
        )}
        {scan && screen === "items" && (
          <Items
            items={scan.discovery.items}
            selected={selected}
            onSelect={setSelected}
            verdictFilter={verdictFilter}
            setVerdictFilter={setVerdictFilter}
          />
        )}
        {scan && screen === "plan" && <PlanView scan={scan} />}
        {screen === "settings" && <Settings />}
      </main>

      {selected && <ProofDrawer item={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}

function ScanningState({ stage }: { stage: string | null }) {
  const activeIndex = STAGES.findIndex(([key]) => key === stage);
  return (
    <div className="state-screen">
      <div className="state-plot" aria-hidden="true">
        <span className="corner tl" /><span className="corner tr" />
        <span className="corner bl" /><span className="corner br" />
        <div className="state-title">Surveying the yard</div>
        <ol className="stage-list">
          {STAGES.map(([key, label], i) => (
            <li key={key} className={i < activeIndex ? "done" : i === activeIndex ? "active" : ""}>
              <span className="stage-tick" aria-hidden="true" />
              {label}
            </li>
          ))}
        </ol>
        <p className="state-note">Read-only. Nothing is deleted, nothing leaves this machine.</p>
      </div>
    </div>
  );
}

function EmptyState({ onScan, error }: { onScan: () => void; error: string | null }) {
  return (
    <div className="state-screen">
      <div className="state-plot" aria-hidden="true">
        <span className="corner tl" /><span className="corner tr" />
        <span className="corner bl" /><span className="corner br" />
        <div className="state-title">No survey yet</div>
        <p className="state-note">
          {error
            ? "The last scan did not finish. Run it again when the machine is ready."
            : "One scan maps where the disk went — Docker, local CI, worktrees, caches — and stamps what is provably safe to reclaim."}
        </p>
        <button className="btn primary" onClick={onScan}>
          Scan the yard
        </button>
      </div>
    </div>
  );
}

/* ---------- Yard map (proportional plot treemap) ---------- */

interface Rect { x: number; y: number; w: number; h: number }
interface Placed<T> { value: T; rect: Rect }

function squarify<T>(rows: { value: T; size: number }[], rect: Rect): Placed<T>[] {
  const total = rows.reduce((s, r) => s + r.size, 0);
  if (total <= 0 || rect.w <= 0 || rect.h <= 0) return [];
  const scaled = rows
    .filter((r) => r.size > 0)
    .sort((a, b) => b.size - a.size)
    .map((r) => ({ value: r.value, area: (r.size / total) * rect.w * rect.h }));
  const placed: Placed<T>[] = [];
  let { x, y, w, h } = rect;
  let row: typeof scaled = [];

  const worst = (areas: number[], side: number) => {
    const sum = areas.reduce((s, a) => s + a, 0);
    if (sum === 0 || side === 0) return Infinity;
    return Math.max((side * side * Math.max(...areas)) / (sum * sum), (sum * sum) / (side * side * Math.min(...areas)));
  };
  const flush = () => {
    const sum = row.reduce((s, r) => s + r.area, 0);
    if (w >= h) {
      const rowW = sum / h;
      let cy = y;
      for (const r of row) {
        const rh = r.area / rowW;
        placed.push({ value: r.value, rect: { x, y: cy, w: rowW, h: rh } });
        cy += rh;
      }
      x += rowW;
      w -= rowW;
    } else {
      const rowH = sum / w;
      let cx = x;
      for (const r of row) {
        const rw = r.area / rowH;
        placed.push({ value: r.value, rect: { x: cx, y, w: rw, h: rowH } });
        cx += rw;
      }
      y += rowH;
      h -= rowH;
    }
    row = [];
  };

  for (const item of scaled) {
    const side = Math.min(w, h);
    if (row.length === 0 || worst([...row.map((r) => r.area), item.area], side) <= worst(row.map((r) => r.area), side)) {
      row.push(item);
    } else {
      flush();
      row.push(item);
    }
  }
  if (row.length > 0) flush();
  return placed;
}

function YardMap({
  items,
  onProof,
}: {
  items: Item[];
  onProof: (item: Item) => void;
}) {
  const [hovered, setHovered] = useState<Item | null>(null);
  const counted = useMemo(
    () => items.filter((i) => i.counts_toward_totals && i.allocated_bytes > 0),
    [items],
  );
  const districts = useMemo(() => {
    const byCategory = new Map<string, Item[]>();
    for (const item of counted) {
      const rows = byCategory.get(item.category) ?? [];
      rows.push(item);
      byCategory.set(item.category, rows);
    }
    return [...byCategory.entries()].map(([category, rows]) => ({
      category,
      label: rows[0].category_label,
      rows,
      size: rows.reduce((s, i) => s + i.allocated_bytes, 0),
    }));
  }, [counted]);

  const W = 1000;
  const H = 560;
  const placedDistricts = squarify(
    districts.map((d) => ({ value: d, size: d.size })),
    { x: 0, y: 0, w: W, h: H },
  );

  return (
    <div className="yard-map-wrap">
      <div className="yard-map" role="group" aria-label="Yard map: every item is a plot sized by allocated bytes">
        {placedDistricts.map(({ value: district, rect }) => {
          const labelH = rect.h > 64 && rect.w > 120 ? 22 : 0;
          const inner: Rect = {
            x: rect.x + 3,
            y: rect.y + 3 + labelH,
            w: Math.max(0, rect.w - 6),
            h: Math.max(0, rect.h - 6 - labelH),
          };
          const plots = squarify(
            district.rows.map((i) => ({ value: i, size: i.allocated_bytes })),
            inner,
          );
          return (
            <div
              key={district.category}
              className="district"
              style={{
                left: `${(rect.x / W) * 100}%`,
                top: `${(rect.y / H) * 100}%`,
                width: `${(rect.w / W) * 100}%`,
                height: `${(rect.h / H) * 100}%`,
              }}
            >
              {labelH > 0 && (
                <div className="district-label">
                  <span>{district.label.replace("build output (dist/build)", "build output").replace("local CI (act) cache", "local CI cache")}</span>
                  <span className="district-size">{humanize(district.size)}</span>
                </div>
              )}
              {plots.map(({ value: item, rect: r }) => {
                const showLabel = r.w > 92 && r.h > 40;
                const showSize = r.w > 64 && r.h > 30;
                return (
                  <button
                    key={item.id}
                    type="button"
                    className={`plot ${item.verdict === "REMOVE" ? "plot-remove" : item.verdict === "NEEDS-DECISION" ? "plot-needs" : "plot-keep"}${hovered?.id === item.id ? " hovered" : ""}`}
                    style={{
                      left: `${((r.x - rect.x) / rect.w) * 100}%`,
                      top: `${((r.y - rect.y) / rect.h) * 100}%`,
                      width: `${(r.w / rect.w) * 100}%`,
                      height: `${(r.h / rect.h) * 100}%`,
                    }}
                    title={`${item.path_or_ref} — ${humanize(item.allocated_bytes)} allocated — ${item.verdict}`}
                    onMouseEnter={() => setHovered(item)}
                    onMouseLeave={() => setHovered(null)}
                    onFocus={() => setHovered(item)}
                    onBlur={() => setHovered(null)}
                    onClick={() => onProof(item)}
                  >
                    {showLabel && <span className="plot-name">{shortName(item.path_or_ref)}</span>}
                    {showSize && <span className="plot-size">{humanize(item.allocated_bytes)}</span>}
                  </button>
                );
              })}
            </div>
          );
        })}
      </div>
      <div className="map-readout" aria-live="polite">
        {hovered ? (
          <>
            <Stamp verdict={hovered.verdict} />
            <span className="mono readout-path">{hovered.path_or_ref}</span>
            <span className="readout-size">
              {humanize(hovered.allocated_bytes)} allocated
              {hovered.reclaimable_bytes !== null &&
                ` · ${humanize(hovered.reclaimable_bytes)} reclaimable est.`}
            </span>
            <span className="readout-hint">click for proof</span>
          </>
        ) : (
          <span className="readout-idle">
            Every plot is one item, sized by allocated bytes. Rose is provably reclaimable,
            amber needs your decision, grey stays. Hover a plot, click for its proof.
          </span>
        )}
      </div>
    </div>
  );
}

/* ---------- Yard (dashboard) ---------- */

function Yard({
  scan,
  onProof,
  onVerdict,
  scanning,
  stage,
}: {
  scan: ScanResponse;
  onProof: (item: Item) => void;
  onVerdict: (filter: VerdictFilter) => void;
  scanning: boolean;
  stage: string | null;
}) {
  const { discovery, plan, disk, report } = scan;
  const diff = report?.diff ?? null;
  const verdictTotals = VERDICTS.map((verdict) => {
    const rows = discovery.items.filter((i) => i.verdict === verdict && i.counts_toward_totals);
    return {
      verdict,
      count: rows.length,
      bytes: rows.reduce((s, i) => s + i.allocated_bytes, 0),
    };
  });
  const topOffenders = [...discovery.items]
    .filter((i) => i.counts_toward_totals)
    .sort((a, b) => b.allocated_bytes - a.allocated_bytes)
    .slice(0, 6);
  const maxCat = Math.max(1, ...discovery.category_totals.map((c) => c.allocated_bytes));

  return (
    <div className="screen yard-screen">
      <div className="yard-head">
        <h1 className="headline">
          {humanize(discovery.totals.allocated_bytes)} accounted.{" "}
          <span className="headline-reclaim">{humanize(plan.totals.est_bytes)} provably reclaimable.</span>
        </h1>
        <div className="head-figures">
          <div className="head-figure">
            <span className="figure-label">Free on {disk ? disk.path : "disk"}</span>
            <span className="figure-value">{disk ? humanize(disk.available_bytes) : "—"}</span>
            <span className="figure-sub">{disk ? `of ${humanize(disk.total_bytes)}` : "not available here"}</span>
          </div>
          <div className="head-figure">
            <span className="figure-label">Growth since last scan</span>
            <span className="figure-value">{diff ? signedHumanize(diff.delta_allocated_bytes) : "—"}</span>
            <span className="figure-sub">{report ? `${report.scan_count} scans recorded` : "history unavailable"}</span>
          </div>
          <div className="head-figure">
            <span className="figure-label">Apparent vs allocated</span>
            <span className="figure-value">{humanize(discovery.totals.apparent_bytes)}</span>
            <span className="figure-sub">hardlinks counted per link, like Explorer</span>
          </div>
        </div>
      </div>

      <div className="verdict-strip" role="group" aria-label="Filter items by verdict">
        {verdictTotals.map(({ verdict, count, bytes }) => (
          <button key={verdict} type="button" className="verdict-chip" onClick={() => onVerdict(verdict)}>
            <Stamp verdict={verdict} />
            <span className="chip-count">{count} items</span>
            <span className="chip-bytes">{humanize(bytes)}</span>
          </button>
        ))}
        <span className="strip-note">
          {scanning ? `Rescanning — ${stage}` : `${discovery.totals.items} items surveyed · dry-run, nothing deleted`}
        </span>
      </div>

      <div className="yard-grid">
        <YardMap items={discovery.items} onProof={onProof} />
        <aside className="yard-rail">
          <section>
            <h2>Top offenders</h2>
            <ol className="offenders">
              {topOffenders.map((item) => (
                <li key={item.id}>
                  <button type="button" className="offender" onClick={() => onProof(item)}>
                    <span className={`plot-swatch ${item.verdict === "REMOVE" ? "sw-remove" : item.verdict === "NEEDS-DECISION" ? "sw-needs" : "sw-keep"}`} aria-hidden="true" />
                    <span className="offender-name">
                      {shortName(item.path_or_ref)}
                      <span className="offender-cat">{item.category_label}</span>
                    </span>
                    <span className="offender-size">{humanize(item.allocated_bytes)}</span>
                  </button>
                </li>
              ))}
            </ol>
          </section>
          {diff && diff.top_movers.length > 0 && (
            <section>
              <h2>Growing fastest</h2>
              <ul className="movers">
                {diff.top_movers.map((m) => (
                  <li key={m.item_id}>
                    <span className="mover-name mono" title={m.path_or_ref}>{shortName(m.path_or_ref)}</span>
                    <span className="mover-delta">{signedHumanize(m.delta_allocated_bytes)}</span>
                    <span className="mover-cat">{m.category_label} · since last scan</span>
                  </li>
                ))}
              </ul>
            </section>
          )}
          <section>
            <h2>By category</h2>
            <div className="bars">
              {discovery.category_totals.map((c) => (
                <div className="bar-row" key={c.category}>
                  <span className="bar-label">{c.label}</span>
                  <span className="bar-track">
                    <span className="bar-fill" style={{ width: `${Math.max(1.5, (c.allocated_bytes / maxCat) * 100)}%` }} />
                    {c.reclaimable_bytes > 0 && (
                      <span className="bar-reclaim" style={{ width: `${Math.max(1.5, (c.reclaimable_bytes / maxCat) * 100)}%` }} />
                    )}
                  </span>
                  <span className="bar-value">
                    {humanize(c.allocated_bytes)}
                    {c.reclaimable_bytes > 0 && <span className="reclaimable"> · {humanize(c.reclaimable_bytes)} reclaimable</span>}
                  </span>
                </div>
              ))}
            </div>
          </section>
        </aside>
      </div>

      {(discovery.errors.length > 0 || discovery.notes.length > 0) && (
        <div className="scan-notes">
          {[...discovery.errors, ...discovery.notes].map((n) => (
            <p key={n}>{n}</p>
          ))}
        </div>
      )}
      <div className="foot-note">
        Roots: {discovery.roots_scanned.join(", ") || "known locations only"} · surveyed in{" "}
        {(discovery.elapsed_ms / 1000).toFixed(1)} s
        {report?.latest && <> · last scan {dateLabel(report.latest.finished_at_unix)}</>} · read-only,
        Tidyard deletes nothing
      </div>
    </div>
  );
}

/* ---------- Items ---------- */

function Items({
  items,
  selected,
  onSelect,
  verdictFilter,
  setVerdictFilter,
}: {
  items: Item[];
  selected: Item | null;
  onSelect: (item: Item | null) => void;
  verdictFilter: VerdictFilter;
  setVerdictFilter: (f: VerdictFilter) => void;
}) {
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("allocated");
  const [focusIndex, setFocusIndex] = useState(0);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const rows = items.filter((i) => {
      if (verdictFilter !== "ALL" && i.verdict !== verdictFilter) return false;
      if (!q) return true;
      return (
        i.path_or_ref.toLowerCase().includes(q) ||
        i.category_label.toLowerCase().includes(q) ||
        (i.project ?? "").toLowerCase().includes(q) ||
        (i.agent ?? "").toLowerCase().includes(q)
      );
    });
    const by: Record<SortKey, (a: Item, b: Item) => number> = {
      allocated: (a, b) => b.allocated_bytes - a.allocated_bytes,
      apparent: (a, b) => b.apparent_bytes - a.apparent_bytes,
      reclaimable: (a, b) => (b.reclaimable_bytes ?? 0) - (a.reclaimable_bytes ?? 0),
      age: (a, b) => (a.last_used_at_unix ?? 0) - (b.last_used_at_unix ?? 0),
      path: (a, b) => a.path_or_ref.localeCompare(b.path_or_ref),
    };
    return [...rows].sort(by[sort]);
  }, [items, query, verdictFilter, sort]);

  useEffect(() => setFocusIndex(0), [query, verdictFilter, sort]);

  const parentRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: filtered.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 44,
    overscan: 12,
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

  const chip = (filter: VerdictFilter, label: React.ReactNode) => {
    const rows = filter === "ALL" ? items : items.filter((i) => i.verdict === filter);
    const bytes = rows.filter((i) => i.counts_toward_totals).reduce((s, i) => s + i.allocated_bytes, 0);
    return (
      <button
        key={filter}
        type="button"
        className={verdictFilter === filter ? "verdict-chip active" : "verdict-chip"}
        onClick={() => setVerdictFilter(filter)}
        aria-pressed={verdictFilter === filter}
      >
        {label}
        <span className="chip-count">{rows.length}</span>
        <span className="chip-bytes">{humanize(bytes)}</span>
      </button>
    );
  };

  return (
    <div className="screen">
      <h1 className="page-title">Items</h1>
      <p className="page-sub">
        Every surveyed item with its verdict. Arrow keys move, Enter opens the proof, Esc closes it.
      </p>
      <div className="toolbar">
        <div className="chip-row">
          {chip("ALL", <span className="chip-all">All verdicts</span>)}
          {VERDICTS.map((v) => chip(v, <Stamp key={v} verdict={v} />))}
        </div>
        <input
          className="search"
          placeholder="Search path, project, agent"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label="Search items"
        />
        <select value={sort} onChange={(e) => setSort(e.target.value as SortKey)} aria-label="Sort items">
          <option value="allocated">Largest allocated</option>
          <option value="apparent">Largest apparent</option>
          <option value="reclaimable">Largest reclaimable</option>
          <option value="age">Oldest first</option>
          <option value="path">Path A–Z</option>
        </select>
        <span className="count">{filtered.length} of {items.length}</span>
      </div>

      <div className="table-shell">
        <div className="thead" aria-hidden="true">
          <span className="col-path">Path / ref</span>
          <span className="col-cat">Category</span>
          <span className="col-num">Allocated</span>
          <span className="col-num">Reclaimable est.</span>
          <span className="col-age">Last used</span>
          <span className="col-verdict">Verdict</span>
        </div>
        <div className="tbody" ref={parentRef} role="listbox" aria-label="Items">
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {virtualizer.getVirtualItems().map((row) => {
              const item = filtered[row.index];
              const isSelected = selected?.id === item.id;
              const isFocused = focusIndex === row.index;
              return (
                <div
                  key={item.id}
                  role="option"
                  aria-selected={isSelected}
                  className={`trow${isSelected ? " selected" : ""}${isFocused ? " focused" : ""}`}
                  style={{ transform: `translateY(${row.start}px)` }}
                  onClick={() => {
                    setFocusIndex(row.index);
                    onSelect(item);
                  }}
                >
                  <span className="col-path mono" title={item.path_or_ref}>
                    {item.path_or_ref}
                    {!item.counts_toward_totals && <span className="container-tag"> container</span>}
                  </span>
                  <span className="col-cat">{item.category_label}</span>
                  <span className="col-num">{humanize(item.allocated_bytes)}</span>
                  <span className={`col-num${item.reclaimable_bytes ? " reclaimable" : ""}`}>
                    {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
                  </span>
                  <span className="col-age">{ageLabel(item.last_used_at_unix)}</span>
                  <span className="col-verdict"><Stamp verdict={item.verdict} /></span>
                </div>
              );
            })}
          </div>
          {filtered.length === 0 && (
            <div className="empty">
              No items match. Clear the search or pick another verdict — nothing is hidden, the
              filter is just narrow.
            </div>
          )}
        </div>
      </div>
      <div className="foot-note">Reclaimable is always an estimate. Unknown is never REMOVE.</div>
    </div>
  );
}

/* ---------- Proof drawer (overlay — never squeezes the table) ---------- */

function ProofDrawer({ item, onClose }: { item: Item; onClose: () => void }) {
  return (
    <>
      <div className="drawer-scrim" onClick={onClose} aria-hidden="true" />
      <aside className="drawer" aria-label={`Proof for ${item.path_or_ref}`}>
        <div className="drawer-head">
          <span className="drawer-kicker">Proof of verdict</span>
          <button className="btn quiet" onClick={onClose} aria-label="Close proof panel">
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" strokeLinecap="round" />
            </svg>
          </button>
        </div>
        <div className={`drawer-stamp ${item.verdict === "REMOVE" ? "ds-remove" : item.verdict === "NEEDS-DECISION" ? "ds-needs" : "ds-keep"}`}>
          {item.verdict}
        </div>
        <h2 className="mono drawer-path">{item.path_or_ref}</h2>
        <div className="drawer-meta">
          <span>{item.category_label}</span>
          {item.project && <span>project {item.project}</span>}
          {item.agent && <span>agent {item.agent}</span>}
          {!item.counts_toward_totals && <span>container — excluded from totals</span>}
        </div>
        <table className="ledger">
          <tbody>
            <tr><td className="row-label">Allocated on disk</td><td className="num">{humanize(item.allocated_bytes)}</td></tr>
            <tr><td className="row-label">Apparent size</td><td className="num">{humanize(item.apparent_bytes)}</td></tr>
            <tr>
              <td className="row-label">Reclaimable (estimate)</td>
              <td className={`num${item.reclaimable_bytes ? " reclaimable" : ""}`}>
                {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
              </td>
            </tr>
            <tr><td className="row-label">Last used</td><td className="num">{ageLabel(item.last_used_at_unix)}</td></tr>
          </tbody>
        </table>
        <h3>Why {VERDICT_WORD[item.verdict].toLowerCase()}</h3>
        {item.reasons.length === 0 && <p className="muted">No reasons recorded.</p>}
        <ul className="reasons">
          {item.reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
        <h3>Evidence, check by check</h3>
        {item.evidence.length === 0 && <p className="muted">No evidence recorded.</p>}
        <table className="ledger">
          <tbody>
            {item.evidence.map((e, idx) => (
              <tr key={`${e.name}-${idx}`}>
                <td className="ev-cell">
                  <span className={`ev-status ev-${e.status}`}>{e.status}</span>
                </td>
                <td>
                  <div className="ev-name">{e.name}</div>
                  <div className="ev-detail">{e.detail}</div>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="drawer-foot">
          A REMOVE stamp means every check passed. One unknown check and the stamp would read
          NEEDS-DECISION instead.
        </p>
      </aside>
    </>
  );
}

/* ---------- Reclaim plan ---------- */

function PlanView({ scan }: { scan: ScanResponse }) {
  const { plan } = scan;
  const groups = useMemo(() => {
    const out: { label: string; actions: typeof plan.actions; subtotal: number }[] = [];
    for (const action of plan.actions) {
      const last = out[out.length - 1];
      if (last && last.label === action.category_label) {
        last.actions.push(action);
        last.subtotal += action.est_bytes;
      } else {
        out.push({ label: action.category_label, actions: [action], subtotal: action.est_bytes });
      }
    }
    let running = 0;
    return out.map((g) => ({ ...g, running: (running += g.subtotal) }));
  }, [plan.actions]);

  return (
    <div className="screen">
      <h1 className="page-title">Reclaim plan</h1>
      <p className="page-sub">
        Dry run — v0.1 deletes nothing. This is the exact list v0.2 would execute, safest first,
        each action re-checked against fresh proof before it runs.
      </p>
      <div className="plan-summary">
        <div className="plan-total-block">
          <span className="figure-label">Estimated reclaimable</span>
          <span className="plan-total">{humanize(plan.totals.est_bytes)}</span>
          <span className="figure-sub">
            {plan.totals.actions} actions
            {plan.totals.covered_items > 0 &&
              ` · ${plan.totals.covered_items} covered items not double-counted`}
          </span>
        </div>
        <ol className="safest-steps">
          <li><strong>1</strong> Package and CI caches — re-fetchable</li>
          <li><strong>2</strong> Regenerable build dirs — quarantine move, restore window</li>
          <li><strong>3</strong> Docker build cache — one prune call, unshared only</li>
          <li><strong>4</strong> Worktrees last — git removes them, never --force</li>
        </ol>
      </div>

      {plan.actions.length === 0 && (
        <div className="empty">
          No REMOVE items. Nothing is provably safe to reclaim right now — that is the system
          working, not an empty result.
        </div>
      )}

      {groups.map((group) => (
        <section key={group.label} className="plan-group">
          <header className="plan-group-head">
            <h2>{group.label}</h2>
            <span className="group-meta">
              {group.actions.length} actions · {humanize(group.subtotal)} est. · running total{" "}
              <span className="reclaimable">{humanize(group.running)}</span>
            </span>
          </header>
          <div className="running-track" aria-hidden="true">
            <span style={{ width: `${plan.totals.est_bytes ? (group.running / plan.totals.est_bytes) * 100 : 0}%` }} />
          </div>
          <ol className="actions">
            {group.actions.map((a) => (
              <li key={a.item_id} className="action">
                <span className="action-order mono">{a.order}</span>
                <div className="action-body">
                  <div className="action-head">
                    <span className="mono action-path" title={a.path_or_ref}>{a.path_or_ref}</span>
                    <span className="action-est">{humanize(a.est_bytes)} est.</span>
                  </div>
                  <div className="action-meta">
                    {a.project && <>{a.project} · </>}
                    {a.reasons.join("; ")}
                  </div>
                  <code className="command">would run: {a.command}</code>
                </div>
              </li>
            ))}
          </ol>
        </section>
      ))}

      <h2 className="caveats-title">Caveats</h2>
      <ul className="notes">
        {plan.caveats.map((c) => (
          <li key={c}>{c}</li>
        ))}
      </ul>
    </div>
  );
}

/* ---------- Settings ---------- */

function Settings() {
  const [loaded, setLoaded] = useState<ConfigResponse | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [rootsText, setRootsText] = useState("");
  const [budgetGiB, setBudgetGiB] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const doctorRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    getConfig()
      .then((r) => {
        setLoaded(r);
        setConfig(r.config);
        setRootsText(r.config.roots.join("\n"));
        setBudgetGiB(
          r.config.reclaimable_budget_bytes !== null
            ? String(r.config.reclaimable_budget_bytes / 1024 ** 3)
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
    const budget = budgetGiB.trim() === "" ? null : Math.round(parseFloat(budgetGiB) * 1024 ** 3);
    if (budget !== null && (!Number.isFinite(budget) || budget < 0)) {
      setMessage("Budget must be a non-negative number of GiB, or empty.");
      return;
    }
    const next: Config = {
      ...config,
      roots: rootsText.split("\n").map((r) => r.trim()).filter(Boolean),
      reclaimable_budget_bytes: budget,
    };
    try {
      const saved = await saveConfig(next);
      setLoaded(saved);
      setConfig(saved.config);
      setMessage(`Saved to ${saved.path}. Run Scan to apply.`);
    } catch (e) {
      setMessage(String(e));
    }
  };

  const categoryHints: Record<keyof Config["categories"], string> = {
    projects: "roots you configure above",
    agent_state: "Claude, Codex, Cursor and similar state",
    package_caches: "npm, pnpm, uv, cargo, Playwright",
    local_ci: "act cache and runner images",
    docker: "images, containers, volumes, build cache",
  };

  return (
    <div className="screen">
      <h1 className="page-title">Settings</h1>
      <p className="page-sub">
        Config file <code>{loaded.path}</code>
        {loaded.exists ? "" : " — not created yet, saving creates it"}
      </p>

      <div className="settings-grid">
        <section className="settings-section">
          <h2>Roots</h2>
          <p className="section-sub">
            Project folders to survey, one per line. Known agent and cache locations are always
            discovered.
          </p>
          <label className="field">
            <span>Project roots</span>
            <textarea rows={4} value={rootsText} onChange={(e) => setRootsText(e.target.value)} />
          </label>
          <div className="toggle-list">
            <label className="toggle-row">
              <input type="checkbox" checked={config.stay_on_device} onChange={(e) => setConfig({ ...config, stay_on_device: e.target.checked })} />
              <span className="toggle-label">Stay on same filesystem</span>
              <span className="toggle-hint">do not cross into mounted drives</span>
            </label>
          </div>
        </section>

        <section className="settings-section">
          <h2>Policy</h2>
          <p className="section-sub">
            Age and budget rules the classifier applies. Unknown is never REMOVE, whatever these
            say.
          </p>
          <div className="grid2">
            <label className="field">
              <span>Minimum age before reclaim candidate (days)</span>
              <input
                type="number"
                min={0}
                value={config.min_age_days}
                onChange={(e) => setConfig({ ...config, min_age_days: Number(e.target.value) })}
              />
            </label>
            <label className="field">
              <span>Reclaimable budget (GiB, empty = none)</span>
              <input
                type="number"
                min={0}
                step="0.5"
                value={budgetGiB}
                onChange={(e) => setBudgetGiB(e.target.value)}
              />
            </label>
            <label className="field">
              <span>History retention (scans)</span>
              <input
                type="number"
                min={1}
                value={config.history_retention}
                onChange={(e) => setConfig({ ...config, history_retention: Number(e.target.value) })}
              />
            </label>
          </div>
          <div className="toggle-list">
            <label className="toggle-row">
              <input type="checkbox" checked={config.history_enabled} onChange={(e) => setConfig({ ...config, history_enabled: e.target.checked })} />
              <span className="toggle-label">Record scan history</span>
              <span className="toggle-hint">powers growth and top movers</span>
            </label>
          </div>
        </section>

        <section className="settings-section">
          <h2>Categories</h2>
          <p className="section-sub">What discovery looks for.</p>
          <div className="toggle-list">
            {(Object.keys(config.categories) as (keyof Config["categories"])[]).map((key) => (
              <label className="toggle-row" key={key}>
                <input type="checkbox" checked={config.categories[key]} onChange={() => toggle(key)} />
                <span className="toggle-label">{key.replace("_", " ")}</span>
                <span className="toggle-hint">{categoryHints[key]}</span>
              </label>
            ))}
          </div>
        </section>

        <section className="settings-section">
          <h2>Doctor</h2>
          <p className="section-sub">Read-only checks: git, config, roots, history directory, Docker.</p>
          <button
            className="btn"
            onClick={() => runDoctor().then(setDoctorReport).catch((e) => setMessage(String(e)))}
          >
            Run diagnostics
          </button>
          <div ref={doctorRef}>
            {doctorReport && (
              <table className="ledger doctor-ledger">
                <tbody>
                  {doctorReport.checks.map((c) => (
                    <tr key={c.name}>
                      <td className="ev-cell">
                        <span className={`ev-status ev-${c.status === "ok" ? "pass" : c.status === "warn" ? "unknown" : "fail"}`}>
                          {c.status}
                        </span>
                      </td>
                      <td>
                        <div className="ev-name">{c.name}</div>
                        <div className="ev-detail">{c.detail}</div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </section>
      </div>

      <div className="settings-save">
        <button className="btn primary" onClick={() => void save()}>
          Save settings
        </button>
        {message && <span className="save-message">{message}</span>}
      </div>
    </div>
  );
}
