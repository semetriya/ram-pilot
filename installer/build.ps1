# Builds the RAM Pilot installer (dist\ram-pilot-setup-<version>.exe).
# Usage: powershell -ExecutionPolicy Bypass -File installer\build.ps1 [-Version 0.3.5]
# Requires: cargo build --release (target\release\ram-pilot.exe) and Inno Setup 6.3+.
param(
    [string]$Version = ''
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$iss = Join-Path $PSScriptRoot 'ram-pilot.iss'

if (-not $Version) {
    $manifest = Get-Content (Join-Path $root 'Cargo.toml') -Raw -Encoding utf8
    if ($manifest -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
        throw 'Could not read version from Cargo.toml'
    }
    $Version = $Matches[1]
}

$exe = Join-Path $root 'target\release\ram-pilot.exe'
if (-not (Test-Path $exe)) {
    throw 'target\release\ram-pilot.exe not found - run "cargo build --release" first'
}

$iscc = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($cmd) { $iscc = $cmd.Source }
}
if (-not $iscc) {
    throw 'Inno Setup 6 (ISCC.exe) not found - install it from https://jrsoftware.org/isdl.php'
}

& $iscc "/DAppVersion=$Version" $iss
if ($LASTEXITCODE -ne 0) {
    throw "ISCC failed with exit code $LASTEXITCODE"
}

$setup = Join-Path $root "dist\ram-pilot-setup-$Version.exe"
if (-not (Test-Path $setup)) {
    throw "Installer was not created: $setup"
}
Write-Host "Installer ready: $setup ($((Get-Item $setup).Length) bytes)"
