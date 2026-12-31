param(
    [string]$Version = "0.2.12",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $SkipBuild) {
    $env:PATH = "C:\msys64\ucrt64\bin;" + $env:PATH
    $env:GPUI_SHADERS_DIR = Join-Path $root "target\gpui-shaders"
    Write-Host "[1/4] Building release VigilRecorder.exe (with embedded icon & version info)..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
}

New-Item -ItemType Directory -Force -Path (Join-Path $root "dist") | Out-Null

# 2. Build Inno Setup full installer (also supports in-place upgrade)
$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install via: winget install JRSoftware.InnoSetup"
}

Write-Host "[2/4] Compiling Windows Full Installer (Vigil-Setup-$Version.exe)..." -ForegroundColor Cyan
& $iscc (Join-Path $root "installer\Vigil.iss")
if ($LASTEXITCODE -ne 0) { throw "ISCC Setup failed" }

Write-Host "[3/4] Compiling One-Click In-Place Updater (Vigil-Update-$Version.exe)..." -ForegroundColor Cyan
& $iscc (Join-Path $root "installer\Vigil-Updater.iss")
if ($LASTEXITCODE -ne 0) { throw "ISCC Updater failed" }

# 4. Also create a clean Portable ZIP alongside the Setup & Updater EXEs
Write-Host "[4/4] Creating Portable ZIP archive..." -ForegroundColor Cyan
$zipPath = Join-Path $root "dist\Vigil-$Version-Portable.zip"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path @(
    (Join-Path $root "target\release\VigilRecorder.exe"),
    (Join-Path $root "installer\README.txt")
) -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host ""
Write-Host "Build complete! Deliverables in dist\:" -ForegroundColor Green
Get-ChildItem (Join-Path $root "dist") | Select-Object Name, @{N="SizeMB";E={[math]::Round($_.Length/1MB, 2)}}, LastWriteTime | Format-Table -AutoSize
