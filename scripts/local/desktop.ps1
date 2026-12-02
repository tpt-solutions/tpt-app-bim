# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Runs the whole app on this machine: a private PostgreSQL, the server, and the web dev server.

.DESCRIPTION
  Uses no cloud services and no MinIO. Files go to a folder on this machine, and the server
  issues its own test tokens.

  Everything lives under %LOCALAPPDATA%\tpt-app-bim:
    pgdata\   PostgreSQL cluster owned by this script (separate from any PostgreSQL you run)
    blobs\    uploaded IFC files and clash results
    logs\     postgres, server and web logs
    jwt-secret.txt  the local signing secret, created once and reused

  Default ports: PostgreSQL 5544, server 8080, web app 5180. The script refuses to start if
  one of them is busy, so it never touches a PostgreSQL or other service you already run.

.PARAMETER Stop
  Stop the server, the web dev server and this script's PostgreSQL.

.PARAMETER PgBin
  The PostgreSQL bin folder (initdb, pg_ctl, psql, createdb).

.EXAMPLE
  .\scripts\local\desktop.ps1          # start everything, print a test token
  .\scripts\local\desktop.ps1 -Stop    # stop everything
#>
[CmdletBinding()]
param(
    [switch]$Stop,
    [string]$PgBin = "C:\Program Files\PostgreSQL\18\bin",
    [int]$PgPort = 5544,
    [int]$ServerPort = 8080,
    [int]$WebPort = 5180
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$dataRoot = Join-Path $env:LOCALAPPDATA "tpt-app-bim"
$pgData = Join-Path $dataRoot "pgdata"
$blobDir = Join-Path $dataRoot "blobs"
$logDir = Join-Path $dataRoot "logs"
$secretFile = Join-Path $dataRoot "jwt-secret.txt"
$stateFile = Join-Path $dataRoot "running.json"
$serverExe = Join-Path $repo "target\debug\tpt-app-bim-server.exe"
$webDir = Join-Path $repo "apps\tpt-app-bim-web"
$issuer = "http://localhost:$WebPort/local"
$psql = Join-Path $PgBin "psql.exe"
$pgCtl = Join-Path $PgBin "pg_ctl.exe"
$initdb = Join-Path $PgBin "initdb.exe"
$createdb = Join-Path $PgBin "createdb.exe"

function Write-Step($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }

function Test-PortFree($port) {
    $listener = $null
    try {
        $listener = New-Object System.Net.Sockets.TcpListener ([System.Net.IPAddress]::Loopback, $port)
        $listener.Start()
        return $true
    } catch {
        return $false
    } finally {
        if ($listener) { $listener.Stop() }
    }
}

function Stop-Local {
    if (Test-Path $stateFile) {
        $state = Get-Content $stateFile -Raw | ConvertFrom-Json
        # /T stops the whole tree, so the node process under npm goes too.
        foreach ($procId in @($state.server, $state.web)) {
            if ($procId) { & taskkill.exe /PID $procId /T /F *> $null }
        }
        Remove-Item $stateFile -Force
        Write-Step "stopped the server and web dev server"
    }
    if ((Test-Path (Join-Path $pgData "postmaster.pid"))) {
        & $pgCtl stop -D $pgData -m fast | Out-Host
        Write-Step "stopped the local PostgreSQL"
    }
}

if ($Stop) {
    Stop-Local
    return
}

# Already running from an earlier start: print the token again and stop here.
if ((Test-Path $stateFile) -and -not (Test-PortFree $ServerPort)) {
    try {
        $r = Invoke-WebRequest -Uri "http://127.0.0.1:$ServerPort/health" -UseBasicParsing -TimeoutSec 2
        if ($r.StatusCode -eq 200) {
            $env:TPT_JWT_SECRET = (Get-Content $secretFile -Raw).Trim()
            $env:TPT_JWT_ISSUER = "http://localhost:$WebPort/local"
            Write-Host "Already running." -ForegroundColor Green
            Write-Host "  App: http://localhost:$WebPort    API: http://127.0.0.1:$ServerPort"
            Write-Host "  Test token (valid 24 hours):"
            Write-Host ""
            & $serverExe dev-token
            Write-Host ""
            Write-Host "Stop with: .\scripts\local\desktop.ps1 -Stop"
            return
        }
    } catch { }
}

# Refuse to run over anything already listening on our ports.
foreach ($p in @($PgPort, $ServerPort, $WebPort)) {
    if (-not (Test-PortFree $p)) {
        throw "port $p is already in use. Pass another with -PgPort, -ServerPort or -WebPort."
    }
}

Write-Step "preparing folders in $dataRoot"
New-Item -ItemType Directory -Force -Path $dataRoot, $blobDir, $logDir | Out-Null

# The signing secret is created once, so tokens stay valid across restarts.
if (-not (Test-Path $secretFile)) {
    $bytes = New-Object byte[] 48
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    [Convert]::ToBase64String($bytes) | Set-Content -Path $secretFile -NoNewline
}
$secret = (Get-Content $secretFile -Raw).Trim()

Write-Step "building the server"
Push-Location $repo
try {
    cargo build -p tpt-app-bim-server
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}

# Cluster: created once. Trust auth is used because it listens on 127.0.0.1 only.
if (-not (Test-Path (Join-Path $pgData "PG_VERSION"))) {
    Write-Step "creating the PostgreSQL cluster in $pgData"
    & $initdb -D $pgData -U postgres --auth=trust -E UTF8 --no-instructions | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "initdb failed" }
}

& $pgCtl status -D $pgData *> $null
if ($LASTEXITCODE -ne 0) {
    Write-Step "starting PostgreSQL on 127.0.0.1:$PgPort"
    & $pgCtl start -D $pgData -l (Join-Path $logDir "postgres.log") -w `
        -o "-p $PgPort -c listen_addresses=127.0.0.1"
    if ($LASTEXITCODE -ne 0) { throw "pg_ctl start failed; see $logDir\postgres.log" }
}

$pgSuper = "postgres://postgres@127.0.0.1:$PgPort"
# Each psql call gets stdin closed (`$null |`). Left open, psql can wait on a console that never
# sends anything, which is what stalled earlier runs.
$exists = $null | & $psql "$pgSuper/postgres" -X -tAc "SELECT 1 FROM pg_database WHERE datname = 'tpt'"
if ($exists -ne "1") {
    $null | & $createdb -U postgres -h 127.0.0.1 -p $PgPort tpt
    if ($LASTEXITCODE -ne 0) { throw "createdb tpt failed" }
}

# The app role: a plain login role, so row-level security applies to it (ADR-0005).
$null | & $psql "$pgSuper/tpt" -X -v ON_ERROR_STOP=1 -q -c @"
DO `$`$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'tpt_app') THEN
    CREATE ROLE tpt_app LOGIN NOSUPERUSER NOBYPASSRLS;
  END IF;
END `$`$;
"@ | Out-Host
if ($LASTEXITCODE -ne 0) { throw "creating the app role failed" }

Write-Step "applying migrations"
$env:TPT_MIGRATION_DATABASE_URL = "$pgSuper/tpt"
& $serverExe migrate | Out-Host
if ($LASTEXITCODE -ne 0) { throw "migrations failed" }

# Migrations do not grant the app role anything, so grant it here after every migrate run.
$null | & $psql "$pgSuper/tpt" -X -v ON_ERROR_STOP=1 -q -c @"
GRANT USAGE ON SCHEMA public TO tpt_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO tpt_app;
GRANT EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO tpt_app;
"@ | Out-Host
if ($LASTEXITCODE -ne 0) { throw "granting the app role failed" }

# Environment for the server and for dev-token. Set only in this script's process.
$env:TPT_DATABASE_URL = "postgres://tpt_app@127.0.0.1:$PgPort/tpt"
$env:TPT_JWT_SECRET = $secret
$env:TPT_JWT_ISSUER = $issuer
$env:TPT_BLOB_DIR = $blobDir
$env:TPT_BIND = "127.0.0.1:$ServerPort"

Write-Step "starting the server on http://127.0.0.1:$ServerPort"
$serverProc = Start-Process -FilePath $serverExe -WindowStyle Hidden -PassThru `
    -RedirectStandardOutput (Join-Path $logDir "server.log") `
    -RedirectStandardError (Join-Path $logDir "server.err.log")
$healthy = $false
for ($i = 0; $i -lt 30 -and -not $healthy; $i++) {
    Start-Sleep -Milliseconds 500
    try {
        $r = Invoke-WebRequest -Uri "http://127.0.0.1:$ServerPort/health" -UseBasicParsing -TimeoutSec 2
        $healthy = ($r.StatusCode -eq 200)
    } catch { }
}
if (-not $healthy) {
    Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue
    throw "the server did not answer /health; see $logDir\server.err.log"
}

Write-Step "starting the web app on http://localhost:$WebPort"
$npm = (Get-Command npm.cmd -ErrorAction SilentlyContinue).Source
if (-not $npm) { throw "npm.cmd not found on PATH" }
if (-not (Test-Path (Join-Path $webDir "node_modules"))) {
    Push-Location $webDir
    try { & $npm install | Out-Host } finally { Pop-Location }
}
$webProc = Start-Process -FilePath $npm -ArgumentList @("run", "dev", "--", "--port", "$WebPort", "--strictPort") `
    -WorkingDirectory $webDir -WindowStyle Hidden -PassThru `
    -RedirectStandardOutput (Join-Path $logDir "web.log") `
    -RedirectStandardError (Join-Path $logDir "web.err.log")

@{ server = $serverProc.Id; web = $webProc.Id } | ConvertTo-Json | Set-Content $stateFile

$token = & $serverExe dev-token
Write-Host ""
Write-Host "Ready." -ForegroundColor Green
Write-Host "  App:        http://localhost:$WebPort"
Write-Host "  API:        http://127.0.0.1:$ServerPort"
Write-Host "  Test token (valid 24 hours). Paste it into the Session box:"
Write-Host ""
Write-Host $token
Write-Host ""
Write-Host "Stop with: .\scripts\local\desktop.ps1 -Stop"
