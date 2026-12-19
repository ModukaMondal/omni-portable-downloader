# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
# PyInstaller spec for the media worker sidecar.
# Build with:  pyinstaller media_worker.spec --noconfirm
# (Do NOT pass --onefile or --onedir - the spec below already declares
#  the build mode. Passing them alongside a .spec file is a PyInstaller
#  error: "option(s) not allowed: --onedir/--onefile makespec options not
#  valid when a .spec file is given".)
#
# This spec produces an ONEDIR bundle: a normal console executable next to an
# `_internal` support folder. Nothing self-extracts to %TEMP% at runtime and
# the executable is never UPX-packed, which removes the classic PyInstaller
# onefile antivirus false-positive triggers. The folder is installed at
# <portable-root>\bin\media_worker\ and sidecar.rs resolves the worker there
# (the legacy single-file bin\media_worker.exe path is still accepted).
#
# A Windows version-info resource is embedded so the binary carries normal
# company, product, version and copyright metadata.

# PyInstaller wants Analysis, PYZ, EXE and COLLECT in its namespace.

import os
import sys

# Windows has no GNU `strip`; enabling stripping makes PyInstaller run `strip`
# on every collected binary (.pyd etc.) and log FileNotFoundError / "Failed
# to run strip" warnings for each one. Stripping stays enabled on
# Linux/macOS where the tool exists and is part of the release build.
IS_WINDOWS = sys.platform.startswith("win")

block_cipher = None

a = Analysis(
    ['media_worker.py'],
    pathex=[],
    binaries=[],
    datas=[],
    hiddenimports=['yt_dlp', 'mutagen'],
    hookspath=[],
    runtime_hooks=[],
    excludes=[],
    win_no_prefer_redirects=False,
    win_private_assemblies=False,
    cipher=block_cipher,
    noarchive=False,
)
pyz = PYZ(a.pure, a.zipped_data, cipher=block_cipher)

version_file = os.path.join(SPECPATH, 'media_worker_version.txt')
icon_file = os.path.normpath(os.path.join(
    SPECPATH, '..', '..', 'apps', 'desktop-ui', 'src-tauri', 'icons', 'icon.ico'
))

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='media_worker',
    debug=False,
    bootloader_ignore_signals=False,
    strip=not IS_WINDOWS,
    upx=False,
    console=True,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
    version=version_file if os.path.isfile(version_file) else None,
    icon=icon_file if os.path.isfile(icon_file) else None,
)

coll = COLLECT(
    exe,
    a.binaries,
    a.zipfiles,
    a.datas,
    strip=not IS_WINDOWS,
    upx=False,
    upx_exclude=[],
    name='media_worker',
)
