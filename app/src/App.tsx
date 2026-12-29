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
    verdict === "REMOVE" ? "stamp remove" : verdict === "KEEP-ACTIVE" ? "stamp keep" : "stamp needs";
  return (
    <span className={cls}>
      <span className="tick" />
      {verdict}
    </span>
  );
}

function BrandMark() {
  // A surveyed plot: boundary lines and one marked corner. Flat, one colour.
  return (
    <svg className="brand-mark" width="28" height="28" viewBox="0 0 28 28" aria-hidden="true">
      <path d="M4 24V8l10-4 10 6v14" fill="none" stroke="#ededed" strokeWidth="1.5" strokeLinejoin="round" />
      <path d="M4 24h20M14 4v20" fill="none" stroke="#85858b" strokeWidth="1.5" />
      <rect x="21" y="21" width="4" height="4" fill="#f43f5e" />
    </svg>
  );
}

const NAV_ICONS: Record<Screen, React.ReactNode> = {
  dashboard: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <path d="M2 14V6M6 14V2M10 14V9M14 14V4" strokeLinecap="round" />
    </svg>
  ),
  items: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <path d="M5.5 4h8M5.5 8h8M5.5 12h8" strokeLinecap="round" />
      <circle cx="2.5" cy="4" r="0.5" fill="currentColor" />
      <circle cx="2.5" cy="8" r="0.5" fill="currentColor" />
      <circle cx="2.5" cy="12" r="0.5" fill="currentColor" />
    </svg>
  ),
  plan: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <rect x="2.5" y="2.5" width="11" height="11" rx="2" />
      <path d="M5.5 8.5l2 2 3.5-4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  ),
  settings: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <path d="M2 5h7M12 5h2M2 11h3M8 11h6" strokeLinecap="round" />
      <circle cx="10.5" cy="5" r="1.8" />
      <circle cx="6.5" cy="11" r="1.8" />
    </svg>
  ),
};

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
          <BrandMark />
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
              {NAV_ICONS[s]}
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
              <div className="stage">Scanning — {stage}</div>
              <button className="btn" onClick={() => void cancelScan()}>
                Cancel
              </button>
            </>
          ) : (
            <button className="btn primary" onClick={() => void doScan()}>
              Scan
            </button>
          )}
          <div className="readonly-note">Read-only. Tidyard deletes nothing.</div>
        </div>
      </aside>

      <main className="main">
        {!isTauri && (
          <div className="demo-strip">
            <span className="dot" />
            <span>
              Demo data, browser preview only. Open the desktop app
              (<code>npm run tauri dev</code>) for a live scan of this machine
            </span>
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

        {!scan && !error && <div className="empty">Scanning…</div>}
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
    <div className="screen">
      <h1>Dashboard</h1>
      <p className="page-sub">
        Where the disk went, and what is provably safe to reclaim. Nothing is deleted.
      </p>
      <div className="figures">
        <div className="figure">
          <div className="figure-label">Accounted, allocated</div>
          <div className="figure-value">{humanize(discovery.totals.allocated_bytes)}</div>
          <div className="figure-sub">
            {discovery.totals.items} items · {humanize(discovery.totals.apparent_bytes)} apparent
          </div>
        </div>
        <div className="figure">
          <div className="figure-label">Reclaimable, estimate</div>
          <div className="figure-value reclaim">{humanize(plan.totals.est_bytes)}</div>
          <div className="figure-sub">{plan.totals.actions} planned actions, dry-run</div>
        </div>
        <div className="figure">
          <div className="figure-label">Free space</div>
          <div className="figure-value">{disk ? humanize(disk.available_bytes) : "—"}</div>
          <div className="figure-sub">
            {disk ? `of ${humanize(disk.total_bytes)} on ${disk.path}` : "not available on this platform yet"}
          </div>
        </div>
        <div className="figure">
          <div className="figure-label">Growth since last scan</div>
          <div className="figure-value">{diff ? signedHumanize(diff.delta_allocated_bytes) : "—"}</div>
          <div className="figure-sub">
            {report ? `${report.scan_count} scans recorded` : "history unavailable"}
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
              {c.reclaimable_bytes > 0 && (
                <div
                  className="bar-reclaim"
                  style={{ width: `${Math.max(1, (c.reclaimable_bytes / maxCat) * 100)}%` }}
                />
              )}
            </div>
            <div className="bar-value">
              <span className="amount">{humanize(c.allocated_bytes)}</span>
              {c.reclaimable_bytes > 0 && (
                <span className="reclaimable"> · {humanize(c.reclaimable_bytes)} reclaimable</span>
              )}
            </div>
          </div>
        ))}
        {discovery.category_totals.length === 0 && (
          <div className="empty">Nothing accounted yet. Add roots in Settings, then scan.</div>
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
      <div style={{ marginTop: 24 }}>
        <button className="btn" onClick={onOpenItems}>
          Inspect items
        </button>
      </div>
      <div className="foot-note">
        Roots: {discovery.roots_scanned.join(", ") || "known locations only"} · scanned in{" "}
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
    estimateSize: () => 40,
    overscan: 12,
  });

  return (
    <div className="screen">
      <h1>Items</h1>
      <p className="page-sub">Every accounted item with its verdict. Select a row to see the proof.</p>
      <div className="toolbar">
        <input
          className="search"
          placeholder="Search"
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
        <span className="col-num">Reclaimable est.</span>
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
      <div className="foot-note">Reclaimable is always an estimate. Unknown is never REMOVE.</div>
    </div>
  );
}

function ItemDetail({ item, onClose }: { item: Item; onClose: () => void }) {
  return (
    <aside className="detail">
      <button className="btn quiet close" onClick={onClose} aria-label="Close proof panel">
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d="M4 4l8 8M12 4l-8 8" strokeLinecap="round" />
        </svg>
      </button>
      <div className="detail-kicker">Proof</div>
      <h2 className="mono detail-path">{item.path_or_ref}</h2>
      <div className="detail-meta">
        <VerdictBadge verdict={item.verdict} />
        <span>{item.category_label}</span>
        {item.project && <span>project: {item.project}</span>}
        {item.agent && <span>agent: {item.agent}</span>}
      </div>
      <table className="ledger">
        <tbody>
          <tr>
            <td className="row-label">Apparent</td>
            <td className="num">{humanize(item.apparent_bytes)}</td>
          </tr>
          <tr>
            <td className="row-label">Allocated</td>
            <td className="num">{humanize(item.allocated_bytes)}</td>
          </tr>
          <tr>
            <td className="row-label">Reclaimable (estimate)</td>
            <td className="num">
              {item.reclaimable_bytes !== null ? humanize(item.reclaimable_bytes) : "—"}
            </td>
          </tr>
          <tr>
            <td className="row-label">Last used</td>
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
      <table className="ledger">
        <tbody>
          {item.evidence.map((e, idx) => (
            <tr key={`${e.name}-${idx}`}>
              <td style={{ width: 72 }}>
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
    </aside>
  );
}

function PlanView({ scan }: { scan: ScanResponse }) {
  const { plan } = scan;
  return (
    <div className="screen">
      <h1>Reclaim plan</h1>
      <p className="page-sub">Dry run. Nothing is deleted in v0.1.</p>
      <div className="plan-head">
        <div>
          <div className="figure-label">Estimated reclaimable</div>
          <div className="plan-total">{humanize(plan.totals.est_bytes)}</div>
        </div>
        <p className="plan-note">
          {plan.totals.actions} actions, safest first
          {plan.totals.covered_items > 0 &&
            `, ${plan.totals.covered_items} covered items not double-counted`}
          . Each action is re-checked against fresh proof before it would run.
        </p>
      </div>
      {plan.actions.length === 0 && (
        <div className="empty">No REMOVE items. Nothing is provably safe to reclaim right now.</div>
      )}
      <ol className="actions">
        {plan.actions.map((a) => (
          <li key={a.item_id} className="action">
            <div className="action-head">
              <span className="action-order mono">{a.order}.</span>
              <span className="mono action-path">{a.path_or_ref}</span>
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

  const categoryHints: Record<keyof Config["categories"], string> = {
    projects: "roots you configure above",
    agent_state: "Claude, Codex, Cursor and similar state",
    package_caches: "npm, pnpm, uv, cargo, Playwright",
    local_ci: "act cache and runner images",
    docker: "images, containers, volumes, build cache",
  };

  return (
    <div className="screen">
      <h1>Settings</h1>
      <p className="page-sub">
        Config file <code>{loaded.path}</code>
        {loaded.exists ? "" : " — not created yet, saving creates it"}
      </p>

      <section className="settings-section">
        <h2>Roots</h2>
        <p className="section-sub">Project folders to scan, one per line. Known agent and cache locations are always discovered.</p>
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
        <p className="section-sub">Age and budget rules the classifier applies. Unknown is never REMOVE, whatever these say.</p>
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

      <div style={{ marginTop: 24 }}>
        <button className="btn primary" onClick={() => void save()}>
          Save settings
        </button>
      </div>
      {message && <div className="banner info" style={{ marginTop: 16 }}>{message}</div>}

      <section className="settings-section">
        <h2>Doctor</h2>
        <p className="section-sub">Read-only checks: git, config, roots, history directory, Docker.</p>
        <button
          className="btn"
          onClick={() => runDoctor().then(setDoctorReport).catch((e) => setMessage(String(e)))}
        >
          Run diagnostics
        </button>
        {doctorReport && (
          <table className="ledger" style={{ marginTop: 16 }}>
            <tbody>
              {doctorReport.checks.map((c) => (
                <tr key={c.name}>
                  <td style={{ width: 72 }}>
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
      </section>
    </div>
  );
}
