# Tidyard CLI reference

Generated from `tidyard --help` output (Phase 5); regenerate when commands change.

## tidyard  --help

```text
Tidyard accounts for dev-machine storage (Docker, local CI, worktrees, caches) and, in later versions, reclaims only what it can prove safe. Scanning is always read-only.

Usage: tidyard <COMMAND>

Commands:
  scan       Scan (read-only) and report where the space went. With a path: scan that directory. With --discover (or no path and roots configured): unified discovery over configured roots, known agent/cache locations and Docker, as one item list
  plan       Dry-run reclaim plan (read-only): classified items, ordered actions that WOULD run in v0.2, estimated bytes. Deletes nothing
  report     Report from history: latest scan totals (by category/project/ agent) + diff vs the previous scan. Exit code 2 when the reclaimable estimate exceeds the configured budget (reclaimable_budget_bytes; unset = never)
  config     Show effective config or its file path
  doctor     Read-only environment diagnostics: git, Docker reachability, config validity, history data dir, configured roots
  docker     Report Docker disk usage (read-only): images, containers, volumes and build cache, with reclaimable estimates and safety labels. Honours DOCKER_HOST
  worktrees  Classify a repo's git worktrees (read-only): REMOVE only when clean + merged + fully pushed + no ignored files of value. Never fetches; remote state is as of the last fetch
  help       Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version

Examples:
  tidyard scan ~/projects
  tidyard scan --discover --json
  tidyard plan ~/projects
  tidyard report --by project
  tidyard docker
  tidyard worktrees ~/projects/repo
  tidyard doctor

Exit codes: 0 ok · 1 error · 2 reclaimable estimate over configured budget (plan/report).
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

