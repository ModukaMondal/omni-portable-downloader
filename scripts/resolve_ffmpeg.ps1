# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
#
# resolve_ffmpeg.ps1 - locate, validate and stage ffmpeg.exe + ffprobe.exe
# for the Windows portable build.
#
# Used by build_windows.bat, scripts/build_windows.bat and
# scripts/build-portable.ps1. Search is local-first and deterministic:
#   1. explicit override dirs: OMNI_FFMPEG_BIN / FFMPEG_BIN / OMNI_FFMPEG_DIR
#   2. project dirs: apps\desktop-ui\src-tauri\resources\bin, <root>\bin,
#      <root>\tools\ffmpeg\bin, <root>\ffmpeg*\bin, ...
#   3. local build cache (%TEMP%\opd-ffmpeg-cache) and existing dist\*\bin
#   4. PATH plus common Windows install dirs (WinGet packages, Scoop,
#      Chocolatey package dirs, Program Files, static_ffmpeg Python package)
#   5. optional local archive: OMNI_FFMPEG_ZIP=<zip path>
#   6. optional network fetch only when -AllowDownload or
#      OMNI_FFMPEG_AUTO_DOWNLOAD=1 is configured, or a pinned OMNI_FFMPEG_URL
#      is supplied. Nothing is downloaded by default, so offline builds stay
#      deterministic.
#
# Every candidate must be a non-empty PE32/PE32+ image (MZ header, PE\0\0
# signature, supported machine 0x14c/0x8664/0xaa64, optional-header magic
# 0x10b/0x20b). Text stubs and 16-bit images are rejected before they can be
# copied into the portable bin folder or executed by the build.

param(
    [Parameter(Mandatory = $true)][string]$Root,
    [string]$OutBin = "",
    [string]$CacheDir = "",
    [switch]$Salvage,
    [switch]$NoSystemFallback,
    [switch]$AllowDownload
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Root)) {
    Write-Host "ERROR: -Root is required."
    exit 1
}
if (-not (Test-Path -LiteralPath $Root)) {
    Write-Host "ERROR: source root not found: $Root"
    exit 1
}
$Root = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\')

$TempRoot = $env:TEMP
if ([string]::IsNullOrWhiteSpace($TempRoot)) { $TempRoot = [System.IO.Path]::GetTempPath() }
if ([string]::IsNullOrWhiteSpace($CacheDir)) { $CacheDir = Join-Path $TempRoot "opd-ffmpeg-cache" }

$Tools = @("ffmpeg.exe", "ffprobe.exe")
$CanonicalRel = "apps\desktop-ui\src-tauri\resources\bin"

function Test-PeExecutable {
    param([string]$Path)
    try {
        if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
        if (-not [System.IO.File]::Exists($Path)) { return $false }
        $fi = New-Object System.IO.FileInfo($Path)
        if ($fi.Length -lt 64) { return $false }
        $share = [System.IO.FileShare]::ReadWrite
        $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, $share)
        try {
            $br = New-Object System.IO.BinaryReader($fs)
            $mz = $br.ReadBytes(2)
            if ($mz.Length -lt 2 -or $mz[0] -ne 0x4D -or $mz[1] -ne 0x5A) { return $false }
            $fs.Position = 0x3C
            $peOff = $br.ReadInt32()
            if ($peOff -lt 0x40 -or ($peOff + 26) -gt $fi.Length) { return $false }
            $fs.Position = $peOff
            $sig = $br.ReadBytes(4)
            if ($sig.Length -lt 4 -or $sig[0] -ne 0x50 -or $sig[1] -ne 0x45 -or $sig[2] -ne 0x00 -or $sig[3] -ne 0x00) { return $false }
            $machine = $br.ReadUInt16()
            if ($machine -ne 0x014C -and $machine -ne 0x8664 -and $machine -ne 0xAA64) { return $false }
            $fs.Position = $peOff + 24
            $magic = $br.ReadUInt16()
            return ($magic -eq 0x10B -or $magic -eq 0x20B)
        } finally {
            $fs.Dispose()
        }
    } catch {
        return $false
    }
}

function Format-Size {
    param([long]$Bytes)
    if ($Bytes -ge 1MB) { return ("{0:N1} MB" -f ($Bytes / 1MB)) }
    if ($Bytes -ge 1KB) { return ("{0:N1} KB" -f ($Bytes / 1KB)) }
    return "$Bytes B"
}

# --- Salvage mode: keep valid binaries from a previous dist\*\bin -----------
if ($Salvage) {
    $destRoot = $OutBin
    if ([string]::IsNullOrWhiteSpace($destRoot)) { $destRoot = $CacheDir }
    $distDir = Join-Path $Root "dist"
    if (Test-Path -LiteralPath $distDir) {
        $salvaged = 0
        foreach ($tool in $Tools) {
            $hits = @()
            try {
                $hits = @(Get-ChildItem -LiteralPath $distDir -Directory -ErrorAction SilentlyContinue | ForEach-Object {
                    $candidate = Join-Path (Join-Path $_.FullName "bin") $tool
                    if ([System.IO.File]::Exists($candidate)) { $candidate }
                })
            } catch { $hits = @() }
            foreach ($hit in $hits) {
                if (Test-PeExecutable $hit) {
                    try {
                        New-Item -ItemType Directory -Path $destRoot -Force | Out-Null
                        $dest = Join-Path $destRoot $tool
                        if (-not [string]::Equals([System.IO.Path]::GetFullPath($hit), [System.IO.Path]::GetFullPath($dest), [System.StringComparison]::OrdinalIgnoreCase)) {
                            Copy-Item -LiteralPath $hit -Destination $dest -Force
                        }
                        Write-Host "salvaged $tool from $hit -> $dest"
                        $salvaged++
                    } catch {
                        Write-Host "salvage copy failed for ${tool}: $($_.Exception.Message)"
                    }
                    break
                } else {
                    Write-Host "salvage skipped invalid $tool at $hit"
                }
            }
        }
        if ($salvaged -eq 0) { Write-Host "no valid ffmpeg/ffprobe found in $distDir to salvage" }
    } else {
        Write-Host "no previous dist folder to salvage"
    }
    exit 0
}

if ([string]::IsNullOrWhiteSpace($OutBin)) {
    Write-Host "ERROR: -OutBin is required."
    exit 1
}

# --- Candidate directory list ----------------------------------------------
$Script:Dirs = New-Object 'System.Collections.Generic.List[string]'

function Add-CandidateDir {
    param([string]$Dir)
    if ([string]::IsNullOrWhiteSpace($Dir)) { return }
    $d = $Dir.Trim().Trim('"').TrimEnd('\')
    if ([string]::IsNullOrWhiteSpace($d)) { return }
    if (-not $Script:Dirs.Contains($d)) { $Script:Dirs.Add($d) }
}

function Add-CandidateDirAndBin {
    param([string]$Dir)
    Add-CandidateDir $Dir
    if (-not [string]::IsNullOrWhiteSpace($Dir)) {
        Add-CandidateDir (Join-Path ($Dir.Trim().Trim('"').TrimEnd('\')) "bin")
    }
}

function Add-ChildDirs {
    param([string]$Parent, [string]$NamePattern)
    if ([string]::IsNullOrWhiteSpace($Parent)) { return }
    if (-not (Test-Path -LiteralPath $Parent)) { return }
    try {
        Get-ChildItem -LiteralPath $Parent -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match $NamePattern } |
            ForEach-Object { Add-CandidateDirAndBin $_.FullName }
    } catch {}
}

function Find-Tool {
    param([string]$ToolName)
    foreach ($dir in $Script:Dirs) {
        $candidate = Join-Path $dir $ToolName
        if ([System.IO.File]::Exists($candidate)) {
            if (Test-PeExecutable $candidate) { return $candidate }
            Write-Host "  ! ignoring invalid or non-PE $ToolName at $candidate"
        }
    }
    return $null
}

# 1. Explicit override directories
foreach ($envName in @("OMNI_FFMPEG_BIN", "FFMPEG_BIN", "OMNI_FFMPEG_DIR", "FFMPEG_DIR")) {
    $v = [Environment]::GetEnvironmentVariable($envName)
    if (-not [string]::IsNullOrWhiteSpace($v)) { Add-CandidateDirAndBin $v }
}

# 2. Project-local canonical locations
Add-CandidateDir (Join-Path $Root $CanonicalRel)
Add-CandidateDir (Join-Path $Root "apps\desktop-ui\src-tauri\bin")
Add-CandidateDir (Join-Path $Root "resources\bin")
Add-CandidateDirAndBin (Join-Path $Root "tools\ffmpeg")
Add-CandidateDirAndBin (Join-Path $Root "ffmpeg")
Add-CandidateDir (Join-Path $Root "bin")
Add-ChildDirs $Root '^ffmpeg'

# 3. Local cache + any existing dist build (dist is wiped after salvage)
Add-CandidateDir $CacheDir
$distDir = Join-Path $Root "dist"
if (Test-Path -LiteralPath $distDir) {
    try {
        Get-ChildItem -LiteralPath $distDir -Directory -ErrorAction SilentlyContinue |
            ForEach-Object { Add-CandidateDir (Join-Path $_.FullName "bin") }
    } catch {}
}

# 4. Optional local archive: OMNI_FFMPEG_ZIP=<path-to-zip>
$archiveEnv = [Environment]::GetEnvironmentVariable("OMNI_FFMPEG_ZIP")
if (-not [string]::IsNullOrWhiteSpace($archiveEnv)) {
    $archivePath = $archiveEnv.Trim().Trim('"')
    if ([System.IO.File]::Exists($archivePath)) {
        $extractDir = Join-Path $TempRoot "opd-ffmpeg-extracted"
        try {
            if (Test-Path -LiteralPath $extractDir) { Remove-Item -LiteralPath $extractDir -Recurse -Force }
            Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDir -Force
            foreach ($tool in $Tools) {
                $hit = Get-ChildItem -LiteralPath $extractDir -Recurse -File -Filter $tool -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($hit) { Add-CandidateDir $hit.DirectoryName }
            }
            Write-Host "extracted local ffmpeg archive: $archivePath"
        } catch {
            Write-Host "WARNING: could not extract OMNI_FFMPEG_ZIP: $($_.Exception.Message)"
        }
    } else {
        Write-Host "WARNING: OMNI_FFMPEG_ZIP not found: $archivePath"
    }
}

# 5. System-wide local locations (skipped with -NoSystemFallback)
if (-not $NoSystemFallback) {
    foreach ($name in @("ffmpeg", "ffprobe")) {
        try {
            Get-Command $name -All -CommandType Application -ErrorAction SilentlyContinue | ForEach-Object {
                $src = $_.Source
                if ($src -and ($src -notmatch '\\scoop\\shims\\') -and ($src -notmatch '\\chocolatey\\bin\\') -and ($src -notmatch '\\WinGet\\Links\\')) {
                    Add-CandidateDir (Split-Path -Parent $src)
                }
            }
        } catch {}
    }

    # Real WinGet package payloads (not the Links shims)
    $wgRoot = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    if (Test-Path -LiteralPath $wgRoot) {
        try {
            Get-ChildItem -LiteralPath $wgRoot -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match 'FFmpeg|ffmpeg' } |
                ForEach-Object {
                    Get-ChildItem -LiteralPath $_.FullName -Recurse -File -Filter "ffmpeg.exe" -ErrorAction SilentlyContinue |
                        ForEach-Object { Add-CandidateDir $_.DirectoryName }
                }
        } catch {}
    }

    $commonDirs = @(
        (Join-Path $env:LOCALAPPDATA "ffmpeg\bin"),
        (Join-Path $env:LOCALAPPDATA "Programs\ffmpeg\bin"),
        (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Links"),
        (Join-Path $env:USERPROFILE "scoop\apps\ffmpeg\current\bin"),
        (Join-Path $env:USERPROFILE "scoop\apps\ffmpeg\current"),
        (Join-Path $env:USERPROFILE "ffmpeg\bin"),
        (Join-Path $env:ProgramFiles "ffmpeg\bin"),
        (Join-Path $env:ProgramData "ffmpeg\bin"),
        (Join-Path $env:ProgramData "chocolatey\lib\ffmpeg\tools\ffmpeg\bin"),
        (Join-Path $env:ProgramData "chocolatey\lib\ffmpeg\tools\bin"),
        (Join-Path $env:ProgramData "chocolatey\lib\ffmpeg-shared\tools\ffmpeg\bin")
    )
    if (${env:ProgramFiles(x86)}) {
        $commonDirs += (Join-Path ${env:ProgramFiles(x86)} "ffmpeg\bin")
    }
    foreach ($d in $commonDirs) {
        if (-not [string]::IsNullOrWhiteSpace($d)) { Add-CandidateDir $d }
    }
    Add-ChildDirs (Join-Path $env:USERPROFILE "Downloads") 'ffmpeg'
    Add-ChildDirs (Join-Path $env:USERPROFILE "Desktop") 'ffmpeg'

    # Python static_ffmpeg package (local site-packages, no download)
    try {
        $pyCmd = Get-Command python -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($pyCmd) {
            $sfOut = & $pyCmd.Source -c "import static_ffmpeg, pathlib; print(pathlib.Path(static_ffmpeg.__file__).resolve().parent)" 2>$null
            if ($LASTEXITCODE -eq 0 -and $sfOut) {
                $sfDir = ($sfOut | Select-Object -Last 1).ToString().Trim()
                if ($sfDir -and (Test-Path -LiteralPath $sfDir)) {
                    Add-CandidateDir (Join-Path $sfDir "bin\win32")
                    Add-CandidateDir (Join-Path $sfDir "bin\win64")
                    Add-CandidateDir (Join-Path $sfDir "bin")
                }
            }
        }
    } catch {}
}

# --- Resolve local candidates first ----------------------------------------
$resolved = @{}
foreach ($tool in $Tools) { $resolved[$tool] = Find-Tool $tool }

# --- Optional fetch (opt-in only; never default) ---------------------------
$pinnedUrl = [Environment]::GetEnvironmentVariable("OMNI_FFMPEG_URL")
$autoDownload = ([Environment]::GetEnvironmentVariable("OMNI_FFMPEG_AUTO_DOWNLOAD") -eq "1")
$missingTools = @($Tools | Where-Object { -not $resolved[$_] })
if ($missingTools.Count -gt 0) {
    if ($AllowDownload -or $autoDownload -or (-not [string]::IsNullOrWhiteSpace($pinnedUrl))) {
        $url = $pinnedUrl
        if ([string]::IsNullOrWhiteSpace($url)) {
            try {
                $release = Invoke-RestMethod -Headers @{ "User-Agent" = "OmniPortableDownloader-build" } -Uri "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/latest"
                $asset = $release.assets | Where-Object { $_.name -eq "ffmpeg-master-latest-win64-lgpl.zip" } | Select-Object -First 1
                if ($asset) { $url = $asset.browser_download_url }
            } catch {
                Write-Host "WARNING: ffmpeg release lookup failed: $($_.Exception.Message)"
            }
        }
        if (-not [string]::IsNullOrWhiteSpace($url)) {
            $dlZip = Join-Path $TempRoot "opd-ffmpeg-download.zip"
            $dlDir = Join-Path $TempRoot "opd-ffmpeg-downloaded"
            try {
                Write-Host "downloading ffmpeg/ffprobe archive: $url"
                $oldProgress = $ProgressPreference
                $ProgressPreference = 'SilentlyContinue'
                try {
                    Invoke-WebRequest -Uri $url -OutFile $dlZip -UseBasicParsing -Headers @{ "User-Agent" = "OmniPortableDownloader-build" }
                } finally {
                    $ProgressPreference = $oldProgress
                }
                if (Test-Path -LiteralPath $dlDir) { Remove-Item -LiteralPath $dlDir -Recurse -Force }
                Expand-Archive -LiteralPath $dlZip -DestinationPath $dlDir -Force
                foreach ($tool in $Tools) {
                    $hit = Get-ChildItem -LiteralPath $dlDir -Recurse -File -Filter $tool -ErrorAction SilentlyContinue | Select-Object -First 1
                    if ($hit) { Add-CandidateDir $hit.DirectoryName }
                }
                foreach ($tool in $missingTools) { $resolved[$tool] = Find-Tool $tool }
            } catch {
                Write-Host "WARNING: ffmpeg download/extract failed: $($_.Exception.Message)"
            }
        } else {
            Write-Host "WARNING: no ffmpeg download URL available"
        }
    }
}

$missingTools = @($Tools | Where-Object { -not $resolved[$_] })
if ($missingTools.Count -gt 0) {
    Write-Host ""
    foreach ($tool in $missingTools) {
        if ($tool -eq "ffmpeg.exe") {
            Write-Host "ERROR: ffmpeg.exe is required - none found as a valid non-empty PE executable."
        } else {
            Write-Host "ERROR: ffprobe.exe is required - none found as a valid non-empty PE executable."
        }
    }
    Write-Host "Put valid ffmpeg.exe and ffprobe.exe in one of these folders:"
    Write-Host "  $(Join-Path $Root $CanonicalRel)\"
    Write-Host "  $OutBin\"
    Write-Host "or on PATH, or set OMNI_FFMPEG_BIN=<folder>, OMNI_FFMPEG_ZIP=<local zip>,"
    Write-Host "or OMNI_FFMPEG_AUTO_DOWNLOAD=1 to fetch the LGPL build automatically."
    exit 1
}

# --- Stage into the requested bin folder + local cache ---------------------
try {
    New-Item -ItemType Directory -Path $OutBin -Force | Out-Null
    New-Item -ItemType Directory -Path $CacheDir -Force | Out-Null
} catch {
    Write-Host "ERROR: could not create output folder: $($_.Exception.Message)"
    exit 1
}

foreach ($tool in $Tools) {
    $src = $resolved[$tool]
    $dest = Join-Path $OutBin $tool
    $srcFull = [System.IO.Path]::GetFullPath($src)
    $destFull = [System.IO.Path]::GetFullPath($dest)
    try {
        if (-not [string]::Equals($srcFull, $destFull, [System.StringComparison]::OrdinalIgnoreCase)) {
            Copy-Item -LiteralPath $src -Destination $dest -Force
        }
    } catch {
        Write-Host "ERROR: could not copy $tool to ${dest}: $($_.Exception.Message)"
        exit 1
    }
    if (-not (Test-PeExecutable $dest)) {
        Write-Host "ERROR: $dest failed PE validation after copy"
        exit 1
    }
    $size = (Get-Item -LiteralPath $dest).Length
    if ($size -le 0) {
        Write-Host "ERROR: $dest is empty"
        exit 1
    }
    $cacheDest = Join-Path $CacheDir $tool
    $cacheFull = [System.IO.Path]::GetFullPath($cacheDest)
    if (-not [string]::Equals($srcFull, $cacheFull, [System.StringComparison]::OrdinalIgnoreCase)) {
        try {
            $needCopy = $true
            if (Test-Path -LiteralPath $cacheDest) {
                if ((Get-Item -LiteralPath $cacheDest).Length -eq $size) { $needCopy = $false }
            }
            if ($needCopy) { Copy-Item -LiteralPath $src -Destination $cacheDest -Force }
        } catch {}
    }
    Write-Host "bundled $tool <- $src ($(Format-Size $size))"
}

exit 0
