#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
#
# inspector.py - Standalone binary/file inspector used by the Rust sidecar
# when yt-dlp is not needed (pure local file inspection). Can be invoked as
# a CLI or imported.
#
# Usage:
#   python inspector.py <path>
#   {"path": "...", "size": ..., "sha256": "...", "header_hex": "...", "kind": "..."}

from __future__ import annotations

import hashlib
import json
import os
import sys
from pathlib import Path

# Minimal magic-byte table for common download outputs.
MAGIC: list[tuple[bytes, str]] = [
    (b"PK\x03\x04", "zip / office / jar"),
    (b"\x7fELF", "elf executable"),
    (b"MZ", "pe / exe"),
    (b"ID3", "mp3 (id3)"),
    (b"OggS", "ogg"),
    (b"fLaC", "flac"),
    (b"\x89PNG\r\n\x1a\n", "png"),
    (b"\xff\xd8\xff", "jpeg"),
    (b"GIF87a", "gif"),
    (b"GIF89a", "gif"),
    (b"\x1a\x45\xdf\xa3", "mkv / webm"),
    (b"Rar!\x1a\x07", "rar"),
    (b"7z\xbc\xaf\x27\x1c", "7z"),
    (b"%PDF-", "pdf"),
]

def detect_kind(header: bytes) -> str:
    for magic, label in MAGIC:
        if header.startswith(magic):
            return label
    if len(header) >= 8 and header[4:8] == b"ftyp":
        return "mp4 / mov"
    return "unknown"

def sha256_of(path: Path, chunk: int = 1 << 20) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(chunk), b""):
            h.update(block)
    return h.hexdigest()

def inspect(path_str: str) -> dict:
    p = Path(path_str)
    if not p.exists():
        raise FileNotFoundError(path_str)
    size = p.stat().st_size
    header = p.read_bytes()[:16] if size > 0 else b""
    return {
        "path": str(p),
        "size": size,
        "sha256": sha256_of(p),
        "header_hex": header.hex(),
        "detected_kind": detect_kind(header),
    }

def main() -> int:
    if len(sys.argv) != 2:
        print(json.dumps({"status": "error", "message": "usage: inspector.py <path>"}))
        return 2
    try:
        result = inspect(sys.argv[1])
        result["status"] = "ok"
        print(json.dumps(result))
        return 0
    except Exception as e:
        print(json.dumps({"status": "error", "message": str(e)}))
        return 1

if __name__ == "__main__":
    sys.exit(main())
