# Spike 2 — Docker read-only accounting results

Date: 2026-12-25 · Environment: Linux VM (no Docker daemon — see below),
rustc 1.101.0 stable. **Read-only:** the code contains no prune/delete/
remove call, not even behind a flag; the only requests ever sent are
`GET /version` and `GET /system/df` (asserted in the mock-daemon test).

## What was built

- `crates/tidyard-core/src/docker.rs` — Engine API client + report builder.
  - Endpoint resolution honours `DOCKER_HOST` (`unix://`, `npipe://`,
    `tcp://`, `http://`); defaults `unix:///var/run/docker.sock` (Unix)
    and `npipe:////./pipe/docker_engine` (Windows, cfg-gated). TLS
    (`https://`) and `ssh://` are reported as unsupported, never silently
    downgraded.
  - `DockerReport` (serde, JSON-ready for the GUI): daemon version/API/
    OS/arch, per-type totals (total / active / size / reclaimable) for
    images, containers, volumes, build cache, top-N items per type, and
    caveats. Image size headline is Docker's `LayersSize`; reclaimable
    figures are Docker's estimate and labelled as such (shared layers
    mean actual freed bytes can differ).
  - Safety labels per MVP §3.3: in-use images/containers/volumes/cache =
    `KEEP-ACTIVE`; dangling images, stopped containers, anonymous
    unreferenced volumes, unused build cache = `REMOVE` candidates
    (label only); tagged-but-unused images and **named volumes (never
    auto-deleted — excluded from reclaimable totals even when
    unreferenced)** = `NEEDS-DECISION`; anything Docker didn't report
    (usage = -1/missing) = `NEEDS-DECISION`, unknown = unsafe.
- CLI: `tidyard docker [--json] [--top N]`. Unreachable daemon exits
  non-zero with a clear message naming the socket tried — no panic:
  `error: Docker not reachable at unix:///var/run/docker.sock (No such
  file or directory (os error 2)). Is Docker Desktop / the Docker daemon
  running?` (exit 1, verified live in this VM).

## Transport choice: raw HTTP, not bollard (yet)

Bollard 0.22.0 (Apache-2.0, verified on crates.io) was evaluated first,
per the MVP bill of materials. Its default features pull ~70 crates
(tokio, hyper, hyperlocal, hyper-named-pipe, url/idna/icu, …) and force
an async runtime into the core — for what is, in v0.1, two GET requests.
The raw synchronous HTTP/1.1 client (unix socket / Windows named pipe
opened as a file / TCP; Content-Length + chunked framing) adds **zero
new dependencies** — `serde_json` (MIT OR Apache-2.0) moved from
dev-dependencies to dependencies; it was already in the tree via the
CLI. Core stays synchronous for CLI and GUI, and the client is trivially
testable against a mock socket. Revisit bollard in v0.2 if prune actions
or streaming endpoints make the async machinery pay for itself.

## Tests

`cargo test --workspace`: **15 tests pass** (7 pre-existing + 8 new in
`crates/tidyard-core/tests/docker.rs`). `cargo clippy --workspace
--all-targets -- -D warnings`: clean. `cargo fmt` applied.

New coverage, all daemon-free:
- Fixture parsing/aggregation against hand-written
  `tests/fixtures/version.json` + `system-df.json` in the documented
  Engine API shape (3 images / 3 containers / 3 volumes / 3 cache
  records, incl. a 5 GB unreferenced *named* volume that must not count
  as reclaimable — and doesn't).
- Safety-label matrix for every item type; unknown-usage (-1/missing)
  degrades to `NEEDS-DECISION`, never `REMOVE`.
- Top-N truncation/sorting (totals still cover everything), JSON shape.
- `DOCKER_HOST` resolution incl. unsupported-scheme errors.
- Unreachable-daemon error path (clear message, socket named).
- **Mock daemon end-to-end:** fixtures served over a real unix socket
  (`/version` Content-Length-framed, `/system/df` chunked); the client
  report matches the fixture totals, and the test asserts every request
  sent was a `GET`.

A manual run of the release binary against the same mock (via
`DOCKER_HOST=unix:///tmp/…`) produced the expected table — Images
3.9 GiB / 1.3 GiB reclaimable, Volumes 5.7 GiB / 190.7 MiB reclaimable
(named-volume bytes excluded), etc. — and valid `--json`.

## Live-check outcome: no Docker in this VM

`docker` CLI is not installed and `/var/run/docker.sock` does not exist
here, so there was **no live daemon to check against**. Docker was not
installed and sudo was not used, per instructions. The mock-socket test
proves the client path end-to-end on Linux; what remains unverified is
a real daemon's response quirks and, most importantly, Windows.

## Still needed: Windows / Docker Desktop validation

Muhammad's machine is the real test (Windows-first product):

1. Named-pipe transport (`//./pipe/docker_engine` opened as a file) is
   compile-plausible cfg-gated code, **never run**. Docker Desktop must
   be running; if the pipe open fails or hangs, that's the first bug to
   fix (possible follow-ups: `WaitNamedPipeW` retry, overlapped I/O
   timeouts — std `File` has no read timeout on pipes).
2. Numbers must be compared against `docker system df` and
   `docker system df -v` on the same daemon; expect small explained
   differences (image reclaimable here = unique bytes of unused images;
   `docker image prune` without `-a` takes only the dangling subset).
3. WSL2/Docker Desktop note (also in every report's caveats): reclaiming
   inside Docker does **not** shrink the host `vhdx` — the VM disk keeps
   its high-water mark until a separate, consented compaction (v0.2
   guided workflow). Accounting inside the VM and bytes on the Windows
   disk are different numbers; the GUI must show both honestly.
4. Contexts: `DOCKER_HOST` is honoured, but Docker *contexts*
   (`docker context use …`, `~/.docker/config.json`) are not read yet —
   a user on a non-default context would silently get the default
   daemon. Add context resolution before v0.1.

## Commands for Muhammad (Windows, Docker Desktop running)

```powershell
cd tidyard
cargo build --release -p tidyard-cli
.\target\release\tidyard.exe docker            # human-readable report
.\target\release\tidyard.exe docker --json     # machine-readable
.\target\release\tidyard.exe docker --top 10
docker system df                               # compare totals
docker system df -v                            # compare per-item detail
cargo test --workspace
```

If `tidyard docker` says "not reachable" while `docker system df`
works, check `echo $env:DOCKER_HOST` and `docker context ls` — a
non-default context is the likely cause (see gap 4 above).
