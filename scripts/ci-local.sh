#!/usr/bin/env bash
# Tidyard local CI — mirrors .github/workflows/ci.yml so the full gate can
# run without GitHub Actions minutes. Exit non-zero if any check fails.
# Optional checks (windows target, frontend, cargo-deny) SKIP with a clear
# message when their toolchain is absent; a skip is not a pass.
set -u
cd "$(dirname "$0")/.."
PASS=(); FAIL=(); SKIP=()
run() { local name="$1"; shift; echo; echo "=== $name ==="; if "$@"; then PASS+=("$name"); else FAIL+=("$name"); fi; }
skip() { echo; echo "=== $1: SKIP ($2) ==="; SKIP+=("$1"); }

run "cargo fmt --check" cargo fmt --all -- --check
run "cargo clippy (workspace, all-targets, -D warnings)" cargo clippy --workspace --all-targets -- -D warnings
run "cargo test --workspace" cargo test --workspace

if rustup target list --installed 2>/dev/null | grep -qx x86_64-pc-windows-gnu; then
  run "cargo clippy (windows-gnu, -D warnings)" cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu -- -D warnings
  run "cargo check (windows-gnu)" cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
else
  skip "windows-gnu check" "target not installed: rustup target add x86_64-pc-windows-gnu"
fi

if command -v cargo-deny >/dev/null 2>&1; then
  run "cargo deny check" cargo deny check
else
  skip "cargo deny check" "not installed: cargo install cargo-deny --locked"
fi

if command -v npm >/dev/null 2>&1; then
  run "frontend build (npm ci + build)" bash -c 'cd app && npm ci --no-audit --no-fund && npm run build'
else
  skip "frontend build" "node/npm not found"
fi

echo; echo "================ LOCAL CI SUMMARY ================"
for n in "${PASS[@]:-}"; do [ -n "$n" ] && echo "PASS  $n"; done
for n in "${SKIP[@]:-}"; do [ -n "$n" ] && echo "SKIP  $n"; done
for n in "${FAIL[@]:-}"; do [ -n "$n" ] && echo "FAIL  $n"; done
if [ "${#FAIL[@]}" -gt 0 ]; then echo "RESULT: FAIL"; exit 1; fi
echo "RESULT: PASS (${#PASS[@]} passed, ${#SKIP[@]} skipped)"
