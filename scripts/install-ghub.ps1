$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'gravityhub-app/gravityhub'
$Version = if ($env:GHUB_VERSION) { $env:GHUB_VERSION.Trim() } else { 'latest' }
$InstallDir = if ($env:GHUB_INSTALL_DIR) { $env:GHUB_INSTALL_DIR.Trim() } else { Join-Path $env:LOCALAPPDATA 'GravityHub\bin' }
$SkipPath = ($env:GHUB_NO_PATH_UPDATE -eq '1')
$InstallSkill = ($env:GHUB_INSTALL_SKILL -eq '1')

if ($Version -eq 'latest') {
  $BaseUrl = "https://github.com/$Repo/releases/latest/download"
} else {
  $Tag = if ($Version.StartsWith('v')) { $Version } else { "v$Version" }
  $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
}

$AssetName = 'ghub-windows-x86_64.exe'
$TempDir = Join-Path ([IO.Path]::GetTempPath()) ("ghub-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
  $BinTmp = Join-Path $TempDir $AssetName
  $SumsTmp = Join-Path $TempDir 'SHA256SUMS.txt'

  Write-Host "Downloading $AssetName from $BaseUrl..."
  Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$AssetName" -OutFile $BinTmp
  Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsTmp

  $ExpectedSha = ''
  foreach ($line in Get-Content -Path $SumsTmp -Encoding UTF8) {
    if ($line -match '^([a-fA-F0-9]{64})\s+\*?(.+)$') {
      if ($Matches[2].Trim() -eq $AssetName) {
        $ExpectedSha = $Matches[1].ToLowerInvariant()
        break
      }
    }
  }
  if (-not $ExpectedSha) {
    throw "Checksum entry for $AssetName not found in SHA256SUMS.txt"
  }

  $ActualSha = (Get-FileHash -Path $BinTmp -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($ActualSha -ne $ExpectedSha) {
    throw "SHA-256 verification failed! expected=$ExpectedSha actual=$ActualSha"
  }
  Write-Host "SHA-256 verified: $ActualSha"

  New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
  $DestBin = Join-Path $InstallDir 'ghub.exe'
  Copy-Item -Force $BinTmp $DestBin

  if (-not $SkipPath) {
    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $Entries = @()
    if ($UserPath) {
      $Entries = $UserPath -split ';' | Where-Object { $_.Trim() -ne '' }
    }
    $NormalizedInstall = $InstallDir.TrimEnd('\').ToLowerInvariant()
    $HasEntry = $false
    foreach ($e in $Entries) {
      if ($e.Trim().TrimEnd('\').ToLowerInvariant() -eq $NormalizedInstall) {
        $HasEntry = $true
        break
      }
    }
    if (-not $HasEntry) {
      $NewUserPath = if ($UserPath -and -not $UserPath.EndsWith(';')) { "$UserPath;$InstallDir" } elseif ($UserPath) { "$UserPath$InstallDir" } else { $InstallDir }
      [Environment]::SetEnvironmentVariable('Path', $NewUserPath, 'User')
      Write-Host "Added $InstallDir to User PATH (restart terminal or use current session)."
    }
    if (-not ($env:Path -split ';' | Where-Object { $_.Trim().TrimEnd('\').ToLowerInvariant() -eq $NormalizedInstall })) {
      $env:Path = "$InstallDir;$env:Path"
    }
  }

  if ($InstallSkill) {
    $SkillUrl = "https://raw.githubusercontent.com/$Repo/main/skills/gravityhub/SKILL.md"
    foreach ($dir in @(
      (Join-Path $HOME '.gemini\config\skills\gravityhub'),
      (Join-Path $HOME '.agents\skills\gravityhub')
    )) {
      New-Item -ItemType Directory -Force -Path $dir | Out-Null
      Invoke-WebRequest -UseBasicParsing -Uri $SkillUrl -OutFile (Join-Path $dir 'SKILL.md')
    }
    Write-Host "Installed Official Agent Skill -> $HOME\.gemini\config\skills\gravityhub\SKILL.md"
  }

  Write-Host "Installed ghub.exe -> $DestBin"
  & $DestBin --version
} finally {
  Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
}
