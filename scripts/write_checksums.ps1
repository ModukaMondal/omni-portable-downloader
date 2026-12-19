# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
#
# write_checksums.ps1 - write <OutDir>\checksums.sha256.
#
# Called by build_windows.bat (archive root and scripts\) as:
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\write_checksums.ps1 -OutDir "<dir>"
#
# Replaces the old inline PowerShell one-liner whose single-quoted
# Set-Content path never expanded $out and threw DirectoryNotFoundException
# in step [6/6]. Keeps the checksum file itself out of the hash list so a
# re-run over an existing dist folder is stable.
#
# SHA-256 is computed through the .NET crypto API directly (not Get-FileHash)
# so the script never depends on PowerShell module autoloading - that brakes
# when Windows PowerShell 5.1 is launched from a session whose PSModulePath
# was rewritten by PowerShell 7.
#
# Output file: UTF-8 without BOM, one "sha256  relative/path" line per file,
# sorted by full path - the same shape `sha256sum -c` reads.

param(
    [Parameter(Mandatory = $true)]
    [string]$OutDir
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $OutDir -PathType Container)) {
    Write-Error "Output folder not found: $OutDir"
    exit 1
}

function Get-Sha256Hex([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $bytes = $sha.ComputeHash($stream)
        } finally {
            $stream.Dispose()
        }
    } finally {
        $sha.Dispose()
    }
    return ([System.BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
}

$root = (Resolve-Path -LiteralPath $OutDir).Path.TrimEnd('\', '/')
$outFile = Join-Path $root 'checksums.sha256'

$lines = New-Object System.Collections.Generic.List[string]
$files = Get-ChildItem -LiteralPath $root -Recurse -File | Sort-Object FullName
foreach ($f in $files) {
    if ($f.FullName -eq $outFile) { continue }
    $rel = $f.FullName.Substring($root.Length + 1).Replace('\', '/')
    $sha = Get-Sha256Hex -Path $f.FullName
    $lines.Add(("{0}  {1}" -f $sha, $rel))
}

if ($lines.Count -eq 0) {
    Write-Error "No files found under $root"
    exit 1
}

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllLines($outFile, $lines, $utf8NoBom)

if (-not (Test-Path -LiteralPath $outFile)) {
    Write-Error "Failed to write checksum file: $outFile"
    exit 1
}

Write-Host ("[6/6] Wrote {0} ({1} entries)" -f $outFile, $lines.Count)
exit 0
