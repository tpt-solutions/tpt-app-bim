# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Runs the same gates as CI, on this machine, in the same order.

.DESCRIPTION
  Use it before you push. It stops at the first failing gate.

  Gates: rustfmt, clippy (warnings are errors), tests, WASM build, rustdoc, cargo-deny,
  SPDX headers, workspace members. The bash scripts run through Git Bash, which ships with Git
  for Windows.

  Database tests run inside the tests gate, but only when TPT_TEST_DATABASE_URL and
  TPT_TEST_APP_DATABASE_URL are set. Otherwise they skip. -Database also runs the migration
  and SQL RLS checks. It uses DATABASE_URL, or TPT_TEST_DATABASE_URL if that is unset, and needs psql on PATH (or PSQL set). Use a disposable database for both.

  Steps that need a tool you do not have are reported and skipped, not failed, unless
  -Strict is given. Install the missing tools with the commands the script prints.

.PARAMETER Fix
  Run `cargo fmt` instead of checking formatting.

.PARAMETER Strict
  Fail when an optional tool (cargo-deny, the wasm target, Git Bash) is missing.

.PARAMETER Database
  Run the migration checks and database tests. Needs TPT_TEST_DATABASE_URL and
  TPT_TEST_APP_DATABASE_URL, and a disposable database.

.EXAMPLE
  .\scripts\check.ps1
  .\scripts\check.ps1 -Fix -Strict
#>
[CmdletBinding()]
param(
    [switch]$Fix,
    [switch]$Strict,
    [switch]$Database
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $repo

$script:results = [System.Collections.Generic.List[object]]::new()

function Invoke-Gate {
    param(
        [string]$Name,
        [scriptblock]$Action,
        [string]$Optional = $null,   # tool name; if missing, the gate is skipped
        [string]$Hint = $null
    )
    if ($Optional -and -not (Get-Command $Optional -ErrorAction SilentlyContinue)) {
        if ($Strict) {
            $script:results.Add([pscustomobject]@{ Gate = $Name; Status = "FAIL (missing $Optional)" })
            throw "Missing required tool '$Optional' for '$Name'. $Hint"
        }
        Write-Host "SKIP  ${Name}: '$Optional' not installed. $Hint" -ForegroundColor Yellow
        $script:results.Add([pscustomobject]@{ Gate = $Name; Status = "skipped" })
        return
    }
    Write-Host "==> $Name" -ForegroundColor Cyan
    $start = Get-Date
    try {
        & $Action
        if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { throw "exit code $LASTEXITCODE" }
    } catch {
        $script:results.Add([pscustomobject]@{ Gate = $Name; Status = "FAIL" })
        Write-Host "FAILED: $Name ($($_.Exception.Message))" -ForegroundColor Red
        Write-Summary
        exit 1
    }
    $secs = [int]((Get-Date) - $start).TotalSeconds
    $script:results.Add([pscustomobject]@{ Gate = $Name; Status = "ok (${secs}s)" })
}

function Write-Summary {
    Write-Host ""
    Write-Host "Summary" -ForegroundColor Cyan
    $script:results | Format-Table -AutoSize | Out-Host
}

# Git Bash runs the existing shell scripts unchanged. Prefer its bash over WSL's.
$bash = "C:\Program Files\Git\bin\bash.exe"
if (-not (Test-Path $bash)) { $bash = (Get-Command bash -ErrorAction SilentlyContinue).Source }

if ($Fix) {
    Invoke-Gate "cargo fmt (fix)" { cargo fmt --all }
} else {
    Invoke-Gate "cargo fmt --check" { cargo fmt --all --check }
}

Invoke-Gate "clippy (-D warnings)" { cargo clippy --all-targets --all-features -- -D warnings }

if ($Database) {
    if (-not $env:TPT_TEST_DATABASE_URL) { throw "-Database needs TPT_TEST_DATABASE_URL" }
    if (-not $bash) { throw "-Database needs bash (install Git for Windows)" }
    # The migration script reads DATABASE_URL (the schema owner, on a disposable database).
    if (-not $env:DATABASE_URL) { $env:DATABASE_URL = $env:TPT_TEST_DATABASE_URL }
    Invoke-Gate "migrations and SQL RLS checks" { & $bash ./scripts/check-migrations.sh }
}

Invoke-Gate "tests" { cargo test --workspace --all-features }

Invoke-Gate "WASM build" { cargo build -p tpt-app-bim-wasm --target wasm32-unknown-unknown --release } `
    -Hint "Install the target: rustup target add wasm32-unknown-unknown"

Invoke-Gate "rustdoc" { $env:RUSTDOCFLAGS = "-D warnings"; cargo doc --workspace --no-deps }

Invoke-Gate "cargo-deny" { cargo deny check } -Optional "cargo-deny" `
    -Hint "Install: cargo install cargo-deny --locked"

if ($bash) {
    Invoke-Gate "SPDX headers" { & $bash ./scripts/check-spdx-headers.sh }
    Invoke-Gate "workspace members" { & $bash ./scripts/check-workspace-members.sh }
} elseif ($Strict) {
    throw "bash not found. Install Git for Windows to run the SPDX and workspace checks."
} else {
    Write-Host "SKIP  SPDX headers and workspace members: bash not found. Install Git for Windows." -ForegroundColor Yellow
}

Write-Summary
Write-Host "All gates passed." -ForegroundColor Green
