param(
    [string]$Version = "0.2.0",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $SkipBuild) {
    $env:PATH = "C:\msys64\ucrt64\bin;" + $env:PATH
    $env:GPUI_SHADERS_DIR = Join-Path $root "target\gpui-shaders"
    Write-Host "[1/3] Building release Vigil.exe (with embedded icon & version info)..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
}

New-Item -ItemType Directory -Force -Path (Join-Path $root "dist") | Out-Null

# 2. Build Inno Setup installer
$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install via: winget install JRSoftware.InnoSetup"
}

Write-Host "[2/3] Compiling Windows Installer with Inno Setup..." -ForegroundColor Cyan
& $iscc (Join-Path $root "installer\Vigil.iss")
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }

# 3. Also create a clean Portable ZIP alongside the Setup EXE
Write-Host "[3/3] Creating Portable ZIP archive..." -ForegroundColor Cyan
$zipPath = Join-Path $root "dist\Vigil-$Version-Portable.zip"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path @(
    (Join-Path $root "target\release\Vigil.exe"),
    (Join-Path $root "installer\README.txt")
) -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host ""
Write-Host "Build complete! Deliverables in dist\:" -ForegroundColor Green
Get-ChildItem (Join-Path $root "dist") | Select-Object Name, @{N="SizeMB";E={[math]::Round($_.Length/1MB, 2)}}, LastWriteTime | Format-Table -AutoSize
