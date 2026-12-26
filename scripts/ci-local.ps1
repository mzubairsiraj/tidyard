# Tidyard local CI (Windows/PowerShell) — mirrors scripts/ci-local.sh and
# .github/workflows/ci.yml. Exit non-zero if any check fails. Optional
# checks SKIP with a clear message when their toolchain is absent.
$ErrorActionPreference = 'Continue'
Set-Location (Join-Path $PSScriptRoot '..')
$script:Pass = @(); $script:Fail = @(); $script:Skip = @()
function Run-Check($Name, [scriptblock]$Body) {
  Write-Host "`n=== $Name ==="
  & $Body
  if ($LASTEXITCODE -eq 0) { $script:Pass += $Name } else { $script:Fail += $Name }
}
function Skip-Check($Name, $Why) {
  Write-Host "`n=== ${Name}: SKIP ($Why) ==="; $script:Skip += $Name
}
Run-Check 'cargo fmt --check' { cargo fmt --all -- --check }
Run-Check 'cargo clippy (workspace, all-targets, -D warnings)' { cargo clippy --workspace --all-targets -- -D warnings }
Run-Check 'cargo test --workspace' { cargo test --workspace }
if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
  Run-Check 'cargo deny check' { cargo deny check }
} else { Skip-Check 'cargo deny check' 'not installed: cargo install cargo-deny --locked' }
if (Get-Command npm -ErrorAction SilentlyContinue) {
  Run-Check 'frontend build (npm ci + build)' { Push-Location app; npm ci --no-audit --no-fund; if ($LASTEXITCODE -eq 0) { npm run build }; Pop-Location }
} else { Skip-Check 'frontend build' 'node/npm not found' }
Write-Host "`n================ LOCAL CI SUMMARY ================"
$script:Pass | ForEach-Object { "PASS  $_" }
$script:Skip | ForEach-Object { "SKIP  $_" }
$script:Fail | ForEach-Object { "FAIL  $_" }
if ($script:Fail.Count -gt 0) { Write-Host 'RESULT: FAIL'; exit 1 }
Write-Host "RESULT: PASS ($($script:Pass.Count) passed, $($script:Skip.Count) skipped)"
