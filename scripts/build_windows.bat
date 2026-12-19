@echo off
REM ===========================================================================
REM Omni Portable Downloader 2.0.0 - Windows x64 build script (batch version)
REM Copyright (c) 2026 Moduka Mondal - MIT License - Developer by Moduka Mondal
REM ===========================================================================
REM
REM Auto-detects the source root by looking for workers\media-engine\
REM requirements.txt relative to this script. Works whether the .bat is:
REM   * at the Complete Edition top level (source is in .\source-code\)
REM   * inside source-code\scripts\           (source is parent of scripts\)
REM   * at the repo root                      (source is the script's dir)
REM
REM Produces:
REM   <source>\dist\OmniPortableDownloader-2.0.0-win-x64\
REM       OmniPortableDownloader.exe, bin\*, data\*, docs, version.json,
REM       checksums.sha256
REM   <source>\dist\OmniPortableDownloader-2.0.0-win-x64.zip
REM
REM Requirements: Rust (rustup), Node 18+, Python 3.10+, ffmpeg+ffprobe
REM (ffmpeg.exe + ffprobe.exe, valid PE, auto-discovered by
REM  scripts\resolve_ffmpeg.ps1 from resources\bin, project dirs, prior
REM  dist\*\bin, PATH, WinGet/Scoop/Chocolatey dirs, Python static_ffmpeg,
REM  OMNI_FFMPEG_BIN, OMNI_FFMPEG_ZIP or opted-in OMNI_FFMPEG_AUTO_DOWNLOAD=1)
REM ===========================================================================

setlocal EnableDelayedExpansion

set "VERSION=2.0.0"

REM --- 0. Auto-detect the source root ----------------------------------------
REM %~dp0 ends with a backslash. Try several candidate roots.
set "SCRIPT_DIR=%~dp0"
set "ROOT="

REM Candidate A: script is at the Complete Edition top level -> .\source-code
set "CAND=%SCRIPT_DIR%source-code"
if exist "%CAND%\workers\media-engine\requirements.txt" set "ROOT=%CAND%"

REM Candidate B: script is inside <source>\scripts\ -> parent of scripts
if not defined ROOT (
    set "CAND=%SCRIPT_DIR%.."
    if exist "%CAND%\workers\media-engine\requirements.txt" set "ROOT=%CAND%"
)

REM Candidate C: script is at the source root itself
if not defined ROOT (
    set "CAND=%SCRIPT_DIR%"
    if exist "%SCRIPT_DIR%workers\media-engine\requirements.txt" set "ROOT=%SCRIPT_DIR%"
)

if not defined ROOT (
    echo ERROR: Could not locate the source tree.
    echo Looked for workers\media-engine\requirements.txt relative to:
    echo   %SCRIPT_DIR%source-code\
    echo   %SCRIPT_DIR%..\
    echo   %SCRIPT_DIR%
    echo.
    echo Place build_windows.bat inside the source-code\ folder, or at the
    echo Complete Edition top level next to source-code\, then run it again.
    goto :fail
)

REM Resolve ROOT to an absolute path without trailing backslash for clean logs.
pushd "%ROOT%" >nul 2>nul
if errorlevel 1 (
    echo ERROR: cannot pushd to resolved ROOT=%ROOT%
    goto :fail
)
set "ROOT=%CD%"
popd >nul

set "OUT=%ROOT%\dist\OmniPortableDownloader-%VERSION%-win-x64"
set "BIN=%OUT%\bin"
set "FF_SRC=%ROOT%\apps\desktop-ui\src-tauri\resources\bin"

echo == Omni Portable Downloader %VERSION% - Windows build ==
echo Source root: %ROOT%
echo Output:      %OUT%
echo.

REM --- 0b. Pre-flight checks -------------------------------------------------
where cargo >nul 2>nul
if errorlevel 1 (
    echo ERROR: cargo not found on PATH. Install Rust from https://rustup.rs
    goto :fail
)
REM `where cargo` only proves the rustup shim exists. Running the shim proves
REM the active toolchain really contains cargo.exe and rustc.exe: a missing or
REM AV-quarantined component is caught here with repair steps instead of dying
REM later at [5/6] with "cargo.exe is not applicable to the toolchain".
cargo --version >nul 2>nul
if errorlevel 1 (
    echo ERROR: cargo is on PATH but the active Rust toolchain cannot run.
    echo        Repair rustup, then rerun this script:
    echo          rustup toolchain uninstall stable-x86_64-pc-windows-msvc
    echo          rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
    echo          rustup default stable-x86_64-pc-windows-msvc
    echo        Bitdefender: exclude %USERPROFILE%\.rustup and %USERPROFILE%\.cargo first ^(AV-EXCLUSIONS.md^)
    goto :fail
)
rustc --version >nul 2>nul
if errorlevel 1 (
    echo ERROR: rustc is not runnable in the active Rust toolchain.
    echo        Run: rustup default stable-x86_64-pc-windows-msvc
    goto :fail
)
where node >nul 2>nul
if errorlevel 1 (
    echo ERROR: node not found on PATH. Install Node 18+ from https://nodejs.org
    goto :fail
)
where python >nul 2>nul
if errorlevel 1 (
    echo ERROR: python not found on PATH. Install Python 3.10+ from https://python.org
    goto :fail
)

REM --- 1. Clean + scaffold ----------------------------------------------------
echo [1/6] Cleaning and scaffolding output folder
REM Salvage valid ffmpeg/ffprobe from a previous dist build into the temp cache
REM before dist is wiped, so repeat builds stay offline and deterministic.
if exist "%ROOT%\scripts\resolve_ffmpeg.ps1" (
    powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\resolve_ffmpeg.ps1" -Root "%ROOT%" -OutBin "%TEMP%\opd-ffmpeg-cache" -CacheDir "%TEMP%\opd-ffmpeg-cache" -Salvage >nul 2>nul
)
if exist "%ROOT%\dist" rmdir /S /Q "%ROOT%\dist"
if exist "%ROOT%\dist" (
    echo ERROR: could not remove existing dist folder: %ROOT%\dist
    goto :fail
)
mkdir "%OUT%" 2>nul
mkdir "%BIN%" 2>nul
for %%D in (downloads torrents logs tmp webview journal quarantine profiles locales manifests diagnostics tmp\omni-staging) do mkdir "%OUT%\data\%%D" 2>nul

REM --- 2. Build the Python media worker sidecar -------------------------------
echo [2/6] Building media_worker.exe (PyInstaller)
pushd "%ROOT%\workers\media-engine"
if errorlevel 1 ( echo ERROR: cannot enter workers\media-engine & goto :fail )
python -m pip install --upgrade pip
if errorlevel 1 ( popd & goto :fail )
python -m pip install -r requirements.txt
if errorlevel 1 ( popd & goto :fail )
python -m PyInstaller --version >nul 2>nul
if errorlevel 1 ( echo ERROR: PyInstaller is not installed for this Python. & popd & goto :fail )
REM No --onefile: the .spec file already declares the onedir build mode.
pyinstaller media_worker.spec --noconfirm --distpath "%BIN%" --workpath "%TEMP%\opd_pyinst"
if errorlevel 1 ( popd & goto :fail )
if not exist "%BIN%\media_worker\media_worker.exe" (
    echo ERROR: PyInstaller did not produce %BIN%\media_worker\media_worker.exe
    popd & goto :fail
)
if not exist "%BIN%\media_worker\_internal" (
    echo ERROR: PyInstaller onedir support folder missing: %BIN%\media_worker\_internal
    popd & goto :fail
)
popd

REM --- 3. Bundle ffmpeg / ffprobe + verify codecs ----------------------------
echo [3/6] Bundling ffmpeg / ffprobe ^(required - build fails without them^)
if not exist "%ROOT%\scripts\resolve_ffmpeg.ps1" (
    echo ERROR: scripts\resolve_ffmpeg.ps1 is missing from the source tree.
    goto :fail
)
REM Local-first search + PE validation; prints exact paths and exit 1 if absent.
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\resolve_ffmpeg.ps1" -Root "%ROOT%" -OutBin "%BIN%" -CacheDir "%TEMP%\opd-ffmpeg-cache"
if not exist "%BIN%\ffmpeg.exe" goto :ffmpeg_missing
if not exist "%BIN%\ffprobe.exe" goto :ffprobe_missing
goto :have_ffprobe

:ffmpeg_missing
echo ERROR: ffmpeg.exe is required - without it separate video+audio streams
echo        cannot be merged and downloadable videos end up with no audio.
echo        Put a valid non-empty PE ffmpeg.exe in one of:
echo          %FF_SRC%\
echo          %BIN%\
echo        or on PATH, or set OMNI_FFMPEG_BIN / OMNI_FFMPEG_ZIP / OMNI_FFMPEG_AUTO_DOWNLOAD=1.
goto :fail

:ffprobe_missing
echo ERROR: ffprobe.exe is required - the worker verifies every download has
echo        an audio track before reporting it as completed.
echo        Put a valid non-empty PE ffprobe.exe in one of:
echo          %FF_SRC%\
echo          %BIN%\
echo        or on PATH, or set OMNI_FFMPEG_BIN / OMNI_FFMPEG_ZIP / OMNI_FFMPEG_AUTO_DOWNLOAD=1.
goto :fail

:have_ffprobe
if exist "%BIN%\ffmpeg.exe" (
    "%BIN%\ffmpeg.exe" -hide_banner -encoders > "%TEMP%\opd_encoders.txt" 2>&1
    if errorlevel 1 goto :fail
    for %%C in (libx264 aac libmp3lame) do (
        findstr /C:"%%C" "%TEMP%\opd_encoders.txt" >nul
        if errorlevel 1 echo WARNING: ffmpeg is missing encoder: %%C
    )
    del "%TEMP%\opd_encoders.txt" >nul 2>nul
)

REM --- 3b. Bundle torrent backends (rqbit / aria2c) into bin\ ---------------
REM Runtime lookup checks <portable root>\bin first, then PATH. rqbit 9.1.0 is
REM shipped in resources\bin and is REQUIRED: a build without a backend fails
REM here instead of shipping a dist where every magnet/.torrent job reports
REM NO_TORRENT_BACKEND.
if exist "%FF_SRC%\rqbit.exe" copy /Y "%FF_SRC%\rqbit.exe" "%BIN%\rqbit.exe" >nul 2>nul
if exist "%FF_SRC%\aria2c.exe" copy /Y "%FF_SRC%\aria2c.exe" "%BIN%\aria2c.exe" >nul 2>nul
if exist "%FF_SRC%\RQbit-LICENSE.txt" copy /Y "%FF_SRC%\RQbit-LICENSE.txt" "%BIN%\RQbit-LICENSE.txt" >nul 2>nul
if not exist "%BIN%\rqbit.exe" for %%P in (rqbit.exe) do if not "%%~$PATH:P"=="" copy /Y "%%~$PATH:P" "%BIN%\rqbit.exe" >nul 2>nul
if not exist "%BIN%\aria2c.exe" for %%P in (aria2c.exe) do if not "%%~$PATH:P"=="" copy /Y "%%~$PATH:P" "%BIN%\aria2c.exe" >nul 2>nul
if exist "%BIN%\rqbit.exe" echo Bundled rqbit.exe -^> %BIN%\rqbit.exe
if exist "%BIN%\aria2c.exe" echo Bundled aria2c.exe -^> %BIN%\aria2c.exe
if not exist "%BIN%\rqbit.exe" if not exist "%BIN%\aria2c.exe" (
    echo ERROR: no torrent backend bundled - rqbit.exe from %FF_SRC%\ is required.
    echo        Restore resources\bin\rqbit.exe in the source tree and re-run.
    goto :fail
)

REM --- 4. Build the Vue frontend ---------------------------------------------
echo [4/6] Building Vue 3 frontend
pushd "%ROOT%\apps\desktop-ui"
if errorlevel 1 ( echo ERROR: cannot enter apps\desktop-ui & goto :fail )
call npm install
if errorlevel 1 ( popd & goto :fail )
call npm run build
if errorlevel 1 ( popd & goto :fail )
popd

REM --- 5. Build the Tauri binary ---------------------------------------------
echo [5/6] Building Tauri binary (release)
pushd "%ROOT%\apps\desktop-ui\src-tauri"
if errorlevel 1 ( echo ERROR: cannot enter src-tauri & goto :fail )
cargo build --release --features custom-protocol
if errorlevel 1 ( popd & goto :fail )
set "EXE=%ROOT%\apps\desktop-ui\src-tauri\target\release\omni-portable-downloader.exe"
if not exist "%EXE%" (
    echo ERROR: Tauri binary not found at %EXE%
    popd & goto :fail
)
copy /Y "%EXE%" "%OUT%\OmniPortableDownloader.exe" >nul
if errorlevel 1 ( popd & goto :fail )
popd

REM --- 6. Copy docs + config + version + checksums --------------------------
echo [6/6] Writing version + checksums
copy /Y "%ROOT%\LICENSE"            "%OUT%\" >nul
if errorlevel 1 goto :fail
copy /Y "%ROOT%\README.md"          "%OUT%\" >nul
if errorlevel 1 goto :fail
copy /Y "%ROOT%\PORTABILITY.md"     "%OUT%\" >nul
if errorlevel 1 goto :fail
copy /Y "%ROOT%\CHANGELOG.md"       "%OUT%\" >nul
if errorlevel 1 goto :fail
copy /Y "%ROOT%\config.example.json" "%OUT%\" >nul
if errorlevel 1 goto :fail
copy /Y "%ROOT%\AV-EXCLUSIONS.md"  "%OUT%\" >nul
if errorlevel 1 goto :fail

echo [] > "%OUT%\data\queue.json"

> "%OUT%\version.json" (
    echo {
    echo   "version": "%VERSION%",
    echo   "platform": "win-x64",
    echo   "channel": "stable",
    echo   "built_by": "Moduka Mondal",
    echo   "license": "MIT",
    echo   "copyright": "Copyright (c) 2026 Moduka Mondal"
    echo }
)

powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\write_checksums.ps1" -OutDir "%OUT%"
if errorlevel 1 goto :fail
if not exist "%OUT%\checksums.sha256" (
    echo ERROR: checksums.sha256 was not written to %OUT%
    goto :fail
)

echo Zipping portable folder...
powershell -NoProfile -Command ^
  "Compress-Archive -Path '%OUT%\*' -DestinationPath '%ROOT%\dist\OmniPortableDownloader-%VERSION%-win-x64.zip' -Force"
if errorlevel 1 goto :fail

echo.
echo == Build complete ==
echo   Portable folder: %OUT%
echo   ZIP:             %ROOT%\dist\OmniPortableDownloader-%VERSION%-win-x64.zip
echo.
echo SHA-256 of the ZIP:
REM .NET crypto instead of Get-FileHash: Windows PowerShell 5.1 launched from a
REM PowerShell 7 parent inherits a rewritten PSModulePath where Get-FileHash
REM is not autoloaded ("term 'Get-FileHash' is not recognized").
powershell -NoProfile -Command "$s=[System.Security.Cryptography.SHA256]::Create(); $fs=[System.IO.File]::OpenRead('%ROOT%\dist\OmniPortableDownloader-%VERSION%-win-x64.zip'); try { (($s.ComputeHash($fs) | ForEach-Object { $_.ToString('x2') }) -join '') } finally { $fs.Dispose(); $s.Dispose() }"

endlocal
exit /b 0

:fail
echo.
echo == Build FAILED ==
endlocal
exit /b 1
