# Phase 2 — Unified item model, discovery, config: results

Date: 2026-12-25 · Environment: Linux VM, rustc 1.101.0 stable.
**Windows paths/process check are documented best-effort, not yet run
(Phase 7).** Read-only throughout: no deletion, no mutating git/Docker
calls, transcript/`.env` contents never read.

## What was built

### Item model (`crates/tidyard-core/src/item.rs`)
One row per accountable thing: `id`, `category`, `path_or_ref`,
`project`/`agent` hints, `apparent_bytes` / `allocated_bytes` /
`reclaimable_bytes` (Option, always labelled estimate), `verdict`
(shared `Verdict` enum, moved here from `docker.rs`; re-exported for
compatibility), `reasons[]`, `evidence[]` (shared `Evidence` type;
git `Check` is now an alias), `last_used_at_unix`, and
`counts_toward_totals` (false for worktree containers so their bytes —
already counted via leaf dirs — never double-count).

Mapping functions convert spike outputs without re-deciding anything:
`items_from_scan` (category items, `NEEDS-DECISION` — a label is not a
safety proof), `items_from_docker` (verdicts carried over; named volumes
never reclaimable; top-N truncation noted), `items_from_worktrees`
(verdicts + evidence carried over; reclaimable = allocated only for
REMOVE).

### Discovery (`discovery.rs`)
`discover(DiscoveryOptions { home, os, config, include_docker, … })` —
home/OS injectable for tests. Sources:
- **Configured roots**: scanned once; outermost known heavy dirs become
  leaf items, remainder becomes per-project `other` items, so category
  totals sum exactly to scan totals. Git repos under roots contribute
  worktree container items.
- **Known locations** per OS (table below), existence-checked, missing
  skipped silently, overlaps with scanned roots deduplicated by
  canonical path (noted, not double-counted).
- **Docker** optional; unreachable daemon ⇒ error note, not failure.
- **Process check** applied to all filesystem items (below).
Per-source problems land in `errors`; discovery never fails as a whole.

| Source | Linux (tested) | macOS (documented) | Windows (documented, Phase 7) |
|---|---|---|---|
| Claude / Codex / Cursor / Aider | `~/.claude` `~/.codex` `~/.cursor` `~/.aider` | same | `%USERPROFILE%\.claude` etc. |
| Cursor config | `~/.config/Cursor` | `~/Library/Application Support/Cursor` | `%APPDATA%\Cursor` |
| Copilot | `~/.config/github-copilot` | — | — |
| npm cache | `~/.npm` | `~/.npm` | `%LOCALAPPDATA%\npm-cache`, `~/.npm` |
| pnpm store | `~/.local/share/pnpm/store`, `~/.pnpm-store` | `~/Library/pnpm/store` | `%LOCALAPPDATA%\pnpm\store` |
| uv cache | `~/.cache/uv` | `~/.cache/uv` | `%LOCALAPPDATA%\uv\cache` |
| cargo registry | `~/.cargo/registry` | same | same |
| Playwright | `~/.cache/ms-playwright` | `~/Library/Caches/ms-playwright` | `%LOCALAPPDATA%\ms-playwright` |
| act cache | `~/.cache/act`, `~/.act` | same | `%LOCALAPPDATA%\act`, `~/.cache/act` |

### Config (`config.rs`)
TOML, `schema_version = 1`, unknown fields rejected. Zero-config
defaults; missing default file ⇒ defaults; present-but-invalid ⇒ clear
error, never ignored/panic. Location: `$TIDYARD_CONFIG`, else Windows
`%APPDATA%\tidyard\config.toml`, macOS
`~/Library/Application Support/tidyard/config.toml`, Linux
`$XDG_CONFIG_HOME/tidyard/config.toml` or `~/.config/tidyard/config.toml`
(hand-rolled resolution, no `dirs` dependency).

```toml
schema_version = 1
roots = ["~/projects"]     # ~ expanded against home
min_age_days = 30          # Phase 3 classifier input; age evidence now
stay_on_device = false
[categories]               # projects/agent_state/package_caches/local_ci/docker
docker = true
```

### Stay-on-device + process check
- `ScanOptions.stay_on_device` wired to the walker's
  `same_file_system` (Unix device check; Windows best-effort, Phase 7).
- `process.rs`: Unix reads `/proc/<pid>/cwd` (no new dependency,
  permission errors tolerated). Cwd inside an item ⇒ `KEEP-ACTIVE`.
  Windows returns Unknown ⇒ any `REMOVE` filesystem item is downgraded
  to `NEEDS-DECISION` (never false-safe).

### CLI
- `tidyard scan <path>` — Spike 1 report; `--json` now also includes
  unified `items`.
- `tidyard scan --discover [--config FILE] [--no-docker]` — one item
  list over roots + known locations + Docker. No path + configured
  roots ⇒ discovery; no path + no roots ⇒ current directory (compat).
- `tidyard config show [--config FILE] [--json]` / `tidyard config path`.

## Dependency added
`toml` 0.8.23 (MIT OR Apache-2.0) + transitive `toml_edit`,
`toml_datetime`, `serde_spanned`, `winnow` (MIT), `indexmap`,
`equivalent`, `hashbrown`, `toml_write` — all verified permissive via
`cargo metadata`. No other new dependencies (process check is `/proc`).

## Acceptance evidence
- **43 tests pass** (27 pre-existing + 16 new: item mapping/totals,
  config round-trip/partial/invalid/paths, process cwd/unknown-downgrade/
  own-cwd, fixture-yard discovery, overlap dedup, missing root,
  known-locations per OS, config file loading, Docker mapping,
  stay-on-device). Clippy `-D warnings` clean, fmt clean.
- Fixture yard (2 projects, one a real git repo; `.claude`, uv,
  Playwright, npm, act): single item list, exact apparent category
  totals (node_modules 13,000 B / 2 items, target 5,000, agent state
  2,000, package cache 11,000, local CI 7,000), grand totals = sum of
  leaf category totals, worktree container excluded, reclaimable 0
  (nothing filesystem-side is REMOVE before Phase 3).
- Live CLI: `config path/show`, `scan --discover` human + JSON over a
  fixture home, explicit-path scan JSON includes `items`, missing
  explicit config ⇒ `error: config file not found`, exit 1.

## Caveats
- Windows known-location/config paths and process check untested
  (Phase 7 on Muhammad's machine); macOS paths documented only.
- Filesystem items are `NEEDS-DECISION` until the Phase 3 classifier;
  age evidence is recorded but does not yet change verdicts.
- Docker items map the report's top-N per type, not every object.
- `last_used_at_unix` is dir mtime / last-commit time — a hint, not
  true last-use. Cargo-deny still configured, not executed (Phase 8 CI).
