# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
$ErrorActionPreference = "Stop"
$Version = "2.0.0"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
if (-not (Test-Path (Join-Path $Root "workers/media-engine/requirements.txt"))) {
    $Root = (Resolve-Path $ScriptDir).Path
}
$Ui = Join-Path $Root "apps/desktop-ui"
$Cargo = Join-Path $Ui "src-tauri"
$Out = Join-Path $Root "dist/OmniPortableDownloader-$Version-win-x64"
$Bin = Join-Path $Out "bin"

foreach ($tool in @("cargo", "node", "npm", "python")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool is required on PATH." }
}
# `Get-Command cargo` only finds the rustup shim. Running it proves the
# active stable-* toolchain really contains cargo.exe and rustc.exe; a broken
# or AV-quarantined toolchain fails here with the exact repair steps instead
# of dying at `cargo build` with "cargo.exe is not applicable to the toolchain".
foreach ($tool in @("cargo", "rustc")) {
    & $tool --version *> $null
    if ($LASTEXITCODE -ne 0) {
        throw ("$tool is on PATH but the active Rust toolchain cannot run. Repair with: " +
            "rustup toolchain uninstall stable-x86_64-pc-windows-msvc; " +
            "rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal; " +
            "rustup default stable-x86_64-pc-windows-msvc. " +
            "If Bitdefender is installed, exclude `$env:USERPROFILE\.rustup and `$env:USERPROFILE\.cargo first (see AV-EXCLUSIONS.md).")
    }
}
if (Test-Path (Join-Path $Root "dist")) { Remove-Item (Join-Path $Root "dist") -Recurse -Force }
New-Item $Bin -ItemType Directory -Force | Out-Null
foreach ($d in @("downloads","torrents","logs","tmp","webview","journal","quarantine","profiles","locales","manifests","diagnostics","tmp/omni-staging")) {
    New-Item (Join-Path $Out "data/$d") -ItemType Directory -Force | Out-Null
}

Push-Location (Join-Path $Root "workers/media-engine")
try {
    python -m pip install --upgrade pip
    if ($LASTEXITCODE -ne 0) { throw "pip upgrade failed" }
    python -m pip install -r requirements.txt
    if ($LASTEXITCODE -ne 0) { throw "pip install failed" }
    python -m PyInstaller media_worker.spec --noconfirm --distpath $Bin --workpath (Join-Path $env:TEMP "opd_pyinst")
    if ($LASTEXITCODE -ne 0) { throw "PyInstaller failed" }
} finally { Pop-Location }

$WorkerDir = Join-Path $Bin "media_worker"
$WorkerExe = Join-Path $WorkerDir "media_worker.exe"
$WorkerInternal = Join-Path $WorkerDir "_internal"
if (-not (Test-Path -LiteralPath $WorkerExe -PathType Leaf)) { throw "PyInstaller onedir output missing: $WorkerExe" }
if (-not (Test-Path -LiteralPath $WorkerInternal -PathType Container)) { throw "PyInstaller onedir support folder missing: $WorkerInternal" }

$FfmpegResolver = Join-Path $Root "scripts/resolve_ffmpeg.ps1"
if (-not (Test-Path $FfmpegResolver)) { throw "scripts/resolve_ffmpeg.ps1 is missing." }
# Local-first search + PE validation (resources\bin, project dirs, PATH,
# WinGet/Scoop/Chocolatey dirs, static_ffmpeg, OMNI_FFMPEG_BIN/ZIP). Network
# download of the BtbN LGPL archive only happens if local search comes up empty.
& powershell -NoProfile -ExecutionPolicy Bypass -File $FfmpegResolver -Root $Root -OutBin $Bin -CacheDir (Join-Path $env:TEMP "opd-ffmpeg-cache") -AllowDownload
if ($LASTEXITCODE -ne 0) { throw "ffmpeg/ffprobe bundling failed" }
foreach ($name in @("ffmpeg.exe","ffprobe.exe")) {
    if (-not (Test-Path (Join-Path $Bin $name))) { throw "$name setup failed." }
}

# Torrent backends: bundle rqbit.exe / aria2c.exe into bin\ when present in
# resources\bin or on PATH. Runtime resolves bin\ first, then PATH. rqbit
# 9.1.0 ships in resources\bin and is REQUIRED: without a backend the build
# fails here instead of producing a dist with NO_TORRENT_BACKEND jobs.
$ResBin = Join-Path $Root "apps/desktop-ui/src-tauri/resources/bin"
foreach ($name in @("rqbit.exe","aria2c.exe","RQbit-LICENSE.txt")) {
    if (Test-Path (Join-Path $ResBin $name)) {
        Copy-Item (Join-Path $ResBin $name) (Join-Path $Bin $name) -Force
    } elseif ($name -ne "RQbit-LICENSE.txt" -and (Get-Command $name -ErrorAction SilentlyContinue)) {
        Copy-Item (Get-Command $name).Source (Join-Path $Bin $name) -Force
    }
    if (Test-Path (Join-Path $Bin $name)) { Write-Host "Bundled $name -> $Bin" }
}
if (-not (Test-Path (Join-Path $Bin "rqbit.exe")) -and -not (Test-Path (Join-Path $Bin "aria2c.exe"))) {
    throw "no torrent backend bundled - expected rqbit.exe in resources\bin, bin\, or on PATH."
}

Push-Location $Ui
try {
    # npm ci is valid only with a lockfile; use npm install for source archives without one.
    if (Test-Path "package-lock.json") { npm ci } else { npm install }
    if ($LASTEXITCODE -ne 0) { throw "Frontend dependency installation failed" }
    npm run build
    if ($LASTEXITCODE -ne 0) { throw "Frontend build failed" }
} finally { Pop-Location }

Push-Location $Cargo
try {
    cargo build --release --features custom-protocol
    if ($LASTEXITCODE -ne 0) { throw "Tauri release build failed" }
    Copy-Item "target/release/omni-portable-downloader.exe" (Join-Path $Out "OmniPortableDownloader.exe") -Force
} finally { Pop-Location }

foreach ($file in @("LICENSE","README.md","PORTABILITY.md","CHANGELOG.md","config.example.json","AV-EXCLUSIONS.md")) {
    $source = Join-Path $Root $file
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "Required doc missing: $file" }
    Copy-Item $source $Out -Force
}
"[]" | Set-Content (Join-Path $Out "data/queue.json") -Encoding UTF8
@{version=$Version; platform="win-x64"; channel="stable"; built_by="Moduka Mondal"; license="MIT"; copyright="Copyright (c) 2026 Moduka Mondal"} |
    ConvertTo-Json | Set-Content (Join-Path $Out "version.json") -Encoding UTF8
$ChecksumHelper = Join-Path $ScriptDir "write_checksums.ps1"
if (-not (Test-Path -LiteralPath $ChecksumHelper -PathType Leaf)) { throw "write_checksums.ps1 is missing." }
& powershell -NoProfile -ExecutionPolicy Bypass -File $ChecksumHelper -OutDir $Out
if ($LASTEXITCODE -ne 0) { throw "checksum generation failed" }
$Zip = Join-Path $Root "dist/OmniPortableDownloader-$Version-win-x64.zip"
Compress-Archive (Join-Path $Out "*") $Zip -Force
Write-Host "Build complete: $Out"
Write-Host "ZIP: $Zip"
# .NET crypto instead of Get-FileHash: PS 5.1 launched from a PowerShell 7
# parent can inherit a rewritten PSModulePath where Get-FileHash is missing.
$sha = [System.Security.Cryptography.SHA256]::Create()
try {
    $fs = [System.IO.File]::OpenRead($Zip)
    try {
        $zipHash = ([System.BitConverter]::ToString($sha.ComputeHash($fs)) -replace '-', '').ToLowerInvariant()
    } finally { $fs.Dispose() }
} finally { $sha.Dispose() }
Write-Host "SHA-256: $zipHash"
