import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { cancelScan, getConfig, isTauri, runDoctor, runScan, saveConfig } from "./api";
import { ageLabel, dateLabel, humanize, signedHumanize } from "./format";
import type { Config, ConfigResponse, DoctorReport, Item, ScanResponse, Verdict } from "./types";

type Screen = "dashboard" | "items" | "plan" | "settings";
type SortKey = "allocated" | "apparent" | "reclaimable" | "age" | "path";

const VERDICTS: Verdict[] = ["REMOVE", "NEEDS-DECISION", "KEEP-ACTIVE"];

function VerdictBadge({ verdict }: { verdict: Verdict }) {
  const cls =
    verdict === "REMOVE" ? "badge remove" : verdict === "KEEP-ACTIVE" ? "badge keep" : "badge needs";
  return <span className={cls}>{verdict}</span>;
}

export default function App() {
  const [screen, setScreen] = useState<Screen>("dashboard");
  const [scan, setScan] = useState<ScanResponse | null>(null);
  const [stage, setStage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Item | null>(null);
  const [includeDocker, setIncludeDocker] = useState(true);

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

  const scanning = stage !== null;

  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">🌿</div>
          <div>
            <div className="brand-name">Tidyard</div>
            <div className="brand-tag">Tidy your dev yard</div>
          </div>
        </div>
        <nav>
          {(["dashboard", "items", "plan", "settings"] as Screen[]).map((s) => (
            <button
              key={s}
              className={screen === s ? "nav active" : "nav"}
              onClick={() => setScreen(s)}
            >
              {s === "dashboard" ? "Dashboard" : s === "items" ? "Items" : s === "plan" ? "Reclaim plan" : "Settings"}
            </button>
          ))}
        </nav>
        <div className="sidebar-foot">
          <label className="check">
            <input
              type="checkbox"
              checked={includeDocker}
              onChange={(e) => setIncludeDocker(e.target.checked)}
            />
            Include Docker
          </label>
          {scanning ? (
            <>
              <div className="stage">Scanning… {stage}</div>
              <button className="btn ghost" onClick={() => void cancelScan()}>
                Cancel
              </button>
            </>
          ) : (
            <button className="btn primary" onClick={() => void doScan()}>
              Scan now
            </button>
          )}
          <div className="readonly-note">Read-only · deletes nothing</div>
        </div>
      </aside>

      <main className="main">
        {!isTauri && (
          <div className="banner demo">
            Demo data — run inside Tauri (<code>npm run tauri dev</code>) for a live scan of this
            machine.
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

        {!scan && !error && <div className="empty">Scanning your dev yard…</div>}
        {scan && screen === "dashboard" && (
          <Dashboard scan={scan} onOpenItems={() => setScreen("items")} />
        )}
        {scan && screen === "items" && (
          <Items items={scan.discovery.items} selected={selected} onSelect={setSelected} />
        )}
        {scan && screen === "plan" && <PlanView scan={scan} />}
        {screen === "settings" && <Settings />}
      </main>

      {selected && (
        <ItemDetail item={selected} onClose={() => setSelected(null)} />
      )}
    </div>
  );
}

function Dashboard({ scan, onOpenItems }: { scan: ScanResponse; onOpenItems: () => void }) {
  const { discovery, plan, disk, report } = scan;
  const maxCat = Math.max(1, ...discovery.category_totals.map((c) => c.allocated_bytes));
  const diff = report?.diff ?? null;
  return (
    <div>
      <h1>Dashboard</h1>
      <div className="cards">
        <div className="card">
          <div className="card-label">Accounted (allocated)</div>
          <div className="card-value">{humanize(discovery.totals.allocated_bytes)}</div>
          <div className="card-sub">
            {discovery.totals.items} items · apparent {humanize(discovery.totals.apparent_bytes)}
          </div>
        </div>
        <div className="card accent">
          <div className="card-label">Reclaimable (estimate)</div>
          <div className="card-value">{humanize(plan.totals.est_bytes)}</div>
          <div className="card-sub">{plan.totals.actions} planned actions · dry-run only</div>
        </div>
        <div className="card">
          <div className="card-label">Free space</div>
          <div className="card-value">
            {disk ? humanize(disk.available_bytes) : "—"}
          </div>
          <div className="card-sub">
            {disk
              ? `of ${humanize(disk.total_bytes)} on ${disk.path}`
              : "not available on this platform yet"}
          </div>
        </div>
        <div className="card">
          <div className="card-label">Growth since last scan</div>
          <div className="card-value">
            {diff ? signedHumanize(diff.delta_allocated_bytes) : "—"}
          </div>
          <div className="card-sub">
            {report
              ? `${report.scan_count} scans recorded`
              : "history unavailable"}
          </div>
        </div>
      </div>

      <h2>By category</h2>
      <div className="bars">
        {discovery.category_totals.map((c) => (
          <div className="bar-row" key={c.category}>
            <div className="bar-label">{c.label}</div>
            <div className="bar-track">
              <div
                className="bar-fill"
                style={{ width: `${Math.max(1, (c.allocated_bytes / maxCat) * 100)}%` }}
              />
            </div>
            <div className="bar-value">
              {humanize(c.allocated_bytes)}
              {c.reclaimable_bytes > 0 && (
                <span className="reclaimable"> · {humanize(c.reclaimable_bytes)} reclaimable</span>
              )}
            </div>
          </div>
        ))}
        {discovery.category_totals.length === 0 && (
          <div className="empty">Nothing accounted yet — add roots in Settings, then scan.</div>
        )}
      </div>

      {diff && diff.top_movers.length > 0 && (
        <>
          <h2>Top movers since last scan</h2>
          <table className="table">
            <tbody>
              {diff.top_movers.map((m) => (
                <tr key={m.item_id}>
                  <td className="mono">{m.path_or_ref}</td>
                  <td>{m.category_label}</td>
                  <td className="num">{signedHumanize(m.delta_allocated_bytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}

      {discovery.errors.length > 0 && (
        <>
          <h2>Scan notes</h2>
          <ul className="notes">
            {discovery.errors.map((e) => (
              <li key={e}>{e}</li>
            ))}
          </ul>
        </>
      )}
      <button className="btn ghost" onClick={onOpenItems}>
        Inspect items →
      </button>
      <div className="foot-note">
        Roots: {discovery.roots_scanned.join(", ") || "(known locations only)"} · scanned in{" "}
        {discovery.elapsed_ms} ms
        {report?.latest && <> · last scan {dateLabel(report.latest.finished_at_unix)}</>}
      </div>
    </div>
  );
}

function Items({
  items,
  selected,
  onSelect,
}: {
  items: Item[];
  selected: Item | null;
  onSelect: (item: Item | null) => void;
}) {
  const [query, setQuery] = useState("");
  const [verdictFilter, setVerdictFilter] = useState<Verdict | "ALL">("ALL");
  const [sort, setSort] = useState<SortKey>("allocated");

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

  const parentRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: filtered.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 44,
    overscan: 12,
  });

  return (
    <div>
      <h1>Items</h1>
      <div className="toolbar">
        <input
          className="search"
          placeholder="Search path, category, project, agent…"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <select
          value={verdictFilter}
          onChange={(e) => setVerdictFilter(e.target.value as Verdict | "ALL")}
        >
          <option value="ALL">All verdicts</option>
          {VERDICTS.map((v) => (
            <option key={v} value={v}>
              {v}
            </option>
          ))}
        </select>
        <select value={sort} onChange={(e) => setSort(e.target.value as SortKey)}>
          <option value="allocated">Largest allocated</option>
          <option value="apparent">Largest apparent</option>
          <option value="reclaimable">Largest reclaimable</option>
          <option value="age">Oldest first</option>
          <option value="path">Path A–Z</option>
        </select>
        <span className="count">
          {filtered.length} of {items.length} items
        </span>
      </div>

      <div className="thead">
        <span className="col-path">Path / ref</span>
        <span className="col-cat">Category</span>
        <span className="col-num">Allocated</span>
        <span className="col-num">Reclaimable*</span>
        <span className="col-age">Last used</span>
        <span className="col-verdict">Verdict</span>
      </div>
      <div className="tbody" ref={parentRef}>
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {virtualizer.getVirtualItems().map((row) => {
            const item = filtered[row.index];
            return (
              <div
                key={item.id}
                className={selected?.id === item.id ? "trow selected" : "trow"}
                style={{ transform: `translateY(${row.start}px)` }}
                onClick={() => onSelect(item)}
              >
                <span className="col-path mono" title={item.path_or_ref}>
                  {item.path_or_ref}
                  {!item.counts_toward_totals && <span className="container-tag"> container</span>}
                </span>
                <span className="col-cat">{item.category_label}</span>
                <span className="col-num">{humanize(item.allocated_bytes)}</span>
                <span className="col-num">
                  {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
                </span>
                <span className="col-age">{ageLabel(item.last_used_at_unix)}</span>
                <span className="col-verdict">
                  <VerdictBadge verdict={item.verdict} />
                </span>
              </div>
            );
          })}
        </div>
        {filtered.length === 0 && <div className="empty">No items match.</div>}
      </div>
      <div className="foot-note">* Reclaimable is always an estimate. Click a row for the proof panel.</div>
    </div>
  );
}

function ItemDetail({ item, onClose }: { item: Item; onClose: () => void }) {
  return (
    <aside className="detail">
      <button className="btn ghost close" onClick={onClose}>
        ✕
      </button>
      <h2 className="mono detail-path">{item.path_or_ref}</h2>
      <div className="detail-meta">
        <VerdictBadge verdict={item.verdict} />
        <span>{item.category_label}</span>
        {item.project && <span>project: {item.project}</span>}
        {item.agent && <span>agent: {item.agent}</span>}
      </div>
      <table className="table">
        <tbody>
          <tr>
            <td>Apparent</td>
            <td className="num">{humanize(item.apparent_bytes)}</td>
          </tr>
          <tr>
            <td>Allocated</td>
            <td className="num">{humanize(item.allocated_bytes)}</td>
          </tr>
          <tr>
            <td>Reclaimable (estimate)</td>
            <td className="num">
              {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
            </td>
          </tr>
          <tr>
            <td>Last used</td>
            <td className="num">{ageLabel(item.last_used_at_unix)}</td>
          </tr>
        </tbody>
      </table>
      <h3>Why this verdict</h3>
      {item.reasons.length === 0 && <p className="muted">No reasons recorded.</p>}
      <ul className="reasons">
        {item.reasons.map((r) => (
          <li key={r}>{r}</li>
        ))}
      </ul>
      <h3>Evidence</h3>
      {item.evidence.length === 0 && <p className="muted">No evidence recorded.</p>}
      <table className="table">
        <tbody>
          {item.evidence.map((e, idx) => (
            <tr key={`${e.name}-${idx}`}>
              <td>
                <span className={`ev ev-${e.status}`}>{e.status}</span> {e.name}
              </td>
              <td>{e.detail}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </aside>
  );
}

function PlanView({ scan }: { scan: ScanResponse }) {
  const { plan } = scan;
  return (
    <div>
      <h1>Reclaim plan</h1>
      <div className="banner dry">
        DRY RUN — nothing is deleted in v0.1. These are the exact actions a future reclaim would
        take, safest first, each re-checked against fresh proof before running.
      </div>
      <div className="cards">
        <div className="card accent">
          <div className="card-label">Estimated reclaimable</div>
          <div className="card-value">{humanize(plan.totals.est_bytes)}</div>
          <div className="card-sub">
            {plan.totals.actions} actions
            {plan.totals.covered_items > 0 &&
              ` · ${plan.totals.covered_items} covered items not double-counted`}
          </div>
        </div>
      </div>
      {plan.actions.length === 0 && (
        <div className="empty">No REMOVE items — nothing is provably safe to reclaim right now.</div>
      )}
      <ol className="actions">
        {plan.actions.map((a) => (
          <li key={a.item_id} className="action">
            <div className="action-head">
              <span className="action-order">#{a.order}</span>
              <span className="mono">{a.path_or_ref}</span>
              <span className="action-est">{humanize(a.est_bytes)} est.</span>
            </div>
            <div className="action-meta">
              {a.category_label}
              {a.project && <> · {a.project}</>} · {a.reasons.join("; ")}
            </div>
            <code className="command">would run: {a.command}</code>
          </li>
        ))}
      </ol>
      <h2>Caveats</h2>
      <ul className="notes">
        {plan.caveats.map((c) => (
          <li key={c}>{c}</li>
        ))}
      </ul>
    </div>
  );
}

function Settings() {
  const [loaded, setLoaded] = useState<ConfigResponse | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [rootsText, setRootsText] = useState("");
  const [budgetGiB, setBudgetGiB] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);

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

  return (
    <div>
      <h1>Settings</h1>
      <p className="muted">
        Config file: <code>{loaded.path}</code> {loaded.exists ? "" : "(not created yet — saving creates it)"}
      </p>
      <label className="field">
        <span>Project roots (one per line)</span>
        <textarea rows={4} value={rootsText} onChange={(e) => setRootsText(e.target.value)} />
      </label>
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
      <div className="toggles">
        <label className="check">
          <input type="checkbox" checked={config.stay_on_device} onChange={(e) => setConfig({ ...config, stay_on_device: e.target.checked })} />
          Stay on same filesystem
        </label>
        <label className="check">
          <input type="checkbox" checked={config.history_enabled} onChange={(e) => setConfig({ ...config, history_enabled: e.target.checked })} />
          Record scan history
        </label>
        {(Object.keys(config.categories) as (keyof Config["categories"])[]).map((key) => (
          <label className="check" key={key}>
            <input type="checkbox" checked={config.categories[key]} onChange={() => toggle(key)} />
            {key.replace("_", " ")}
          </label>
        ))}
      </div>
      <button className="btn primary" onClick={() => void save()}>
        Save settings
      </button>
      {message && <div className="banner info">{message}</div>}

      <h2>Doctor</h2>
      <button
        className="btn ghost"
        onClick={() => runDoctor().then(setDoctorReport).catch((e) => setMessage(String(e)))}
      >
        Run diagnostics
      </button>
      {doctorReport && (
        <table className="table">
          <tbody>
            {doctorReport.checks.map((c) => (
              <tr key={c.name}>
                <td>
                  <span className={`ev ev-${c.status === "ok" ? "pass" : c.status === "warn" ? "unknown" : "fail"}`}>
                    {c.status}
                  </span>{" "}
                  {c.name}
                </td>
                <td>{c.detail}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
