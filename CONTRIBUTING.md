# Contributing to Tidyard

Thanks for helping tidy the yard.

## Ground rules (non-negotiable)

- **Unknown is never REMOVE.** A failed or unknown check downgrades a
  verdict to NEEDS-DECISION, never upgrades it.
- **Named Docker volumes, `.env`/ignored files and unpushed work are
  never auto-remove candidates**, at any version.
- **No safety logic in the frontend.** All classification lives in
  `tidyard-core`; the GUI/CLI are thin faces.
- **Read-only until v0.2.** No delete/prune/remove code paths in v0.1;
  the plan shows would-run commands as display strings only.
- **Permissive dependencies only** (MIT/Apache-2.0/BSD/ISC/Unlicense/
  Zlib/CC0 class), enforced by `deny.toml` via cargo-deny.
- **Local-only.** No telemetry, no accounts; paths and transcripts
  never leave the machine.

## Development

```sh
cargo test --workspace
./scripts/ci-local.sh        # full local gate (fmt/clippy/test/windows
                             # cross-check/cargo-deny/frontend)
# Windows: .\scripts\ci-local.ps1
cd app && npm install && npm run dev   # frontend w/ labelled demo data
```

GitHub Actions is manual-only right now (minutes exhausted) — please
run the local CI script and mention its summary in your PR.

## Pull requests

- One logical change per PR; tests for new classifier behaviour are
  mandatory (safety invariants are property-tested — keep it that way).
- Update the relevant `docs/phase-*-results.md`-style notes or
  `docs/safety-model.md` when behaviour changes.
- Honest caveats in the PR description: what is untested, on which OS.
