# GravityHub Self-Hosted Cloudflare Worker + D1 One-Click Deployment (Windows PowerShell)
param(
  [string]$WorkerName = "gravityhub-hub",
  [string]$DbName = "gravityhub-family"
)

$ErrorActionPreference = "Continue"
Set-Location $PSScriptRoot

Write-Host "[1/5] Checking wrangler CLI..." -ForegroundColor Cyan
if (-not (Get-Command wrangler -ErrorAction SilentlyContinue)) {
  Write-Host "Installing wrangler via npm..." -ForegroundColor Yellow
  npm install -g wrangler
  if ($LASTEXITCODE -ne 0) { throw "Failed to install wrangler CLI" }
}

Write-Host "[2/5] Checking Cloudflare login..." -ForegroundColor Cyan
wrangler whoami 2>$null | Out-Null
if ($LASTEXITCODE -ne 0) {
  wrangler login
  if ($LASTEXITCODE -ne 0) { throw "Cloudflare login failed or cancelled" }
}

Write-Host "[3/5] Creating or finding D1 database ($DbName)..." -ForegroundColor Cyan
$dbId = ""
$listRaw = (wrangler d1 list --json 2>$null) | Out-String
$mArr = [regex]::Match($listRaw, '\[\s*\{')
if ($mArr.Success) {
  try {
    $listJson = $listRaw.Substring($mArr.Index) | ConvertFrom-Json
    $found = $listJson | Where-Object { $_.name -eq $DbName } | Select-Object -First 1
    if ($found) { $dbId = $found.uuid }
  } catch {}
}
if (-not $dbId) {
  $d1Out = (wrangler d1 create $DbName 2>&1) | Out-String
  Write-Host $d1Out
  if ($d1Out -match 'database_id\s*=\s*"([a-f0-9-]+)"') {
    $dbId = $Matches[1]
  }
}
if (-not $dbId) {
  throw "Failed to resolve D1 database_id for $DbName"
}

$cfg = @"
name = "$WorkerName"
main = "worker.js"
compatibility_date = "2025-01-01"

[[d1_databases]]
binding = "FAMILY_DB"
database_name = "$DbName"
database_id = "$dbId"
migrations_dir = "migrations"

[triggers]
crons = ["*/30 * * * *"]
"@
[IO.File]::WriteAllText((Join-Path $PSScriptRoot "wrangler.local.toml"), $cfg, [Text.UTF8Encoding]::new($false))

Write-Host "[4/5] Applying D1 schema migration..." -ForegroundColor Cyan
wrangler d1 execute $DbName --remote --yes --file="./migrations/0001_family_init.sql" --config="./wrangler.local.toml"
if ($LASTEXITCODE -ne 0) { throw "Failed to execute D1 migration SQL" }

Write-Host "[5/5] Deploying Worker & setting FAMILY_DEPLOY_SECRET..." -ForegroundColor Cyan
wrangler deploy --config="./wrangler.local.toml"
if ($LASTEXITCODE -ne 0) { throw "Failed to deploy Cloudflare Worker" }
$deploySecret = -join ((1..20) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$deploySecret | wrangler secret put FAMILY_DEPLOY_SECRET --config="./wrangler.local.toml"
if ($LASTEXITCODE -ne 0) { throw "Failed to set FAMILY_DEPLOY_SECRET" }

Write-Host ""
Write-Host "================ DEPLOYMENT COMPLETE ================" -ForegroundColor Green
Write-Host "FAMILY_DEPLOY_SECRET: $deploySecret" -ForegroundColor Yellow
Write-Host "Copy your *.workers.dev URL above + this secret into GravityHub -> Family Group -> Create Group." -ForegroundColor Green
