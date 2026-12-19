#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
#
# media_worker.py - JSON-RPC sidecar for Omni Portable Downloader 2.0.0.
#
# Protocol (one JSON object per line):
#   stdin  : {"action":"probe","url":...} or {"action":"download",...}
#   stdout : for "download" any number of {"status":"progress",...} lines
#            followed by exactly one {"status":"completed",...} or
#            {"status":"error",...} line. For "probe" exactly one line.
#   stderr + data/logs/media_worker.log : human-readable diagnostics.
#
# yt-dlp is given a custom logger and noprogress=True so it never writes
# raw "[download] ..." text to stdout - that used to corrupt the JSON stream
# read by sidecar.rs and stalled the live progress bar.
#
# Format selection is a fallback chain, not a single brittle selector:
#   * with ffmpeg/ffprobe: container-compatible video+audio pairs first
#     (mp4 -> H.264/AAC, webm -> VP9/Opus), then any video+audio merge, then
#     single-file best, then best;
#   * without ffmpeg/ffprobe in bin/: single-file best[ext=mp4]/best only,
#     so yt-dlp never demands a merge it cannot perform. Video-only streams
#     are never selected: a silent video is a failed download, not a fallback.
# Every finished file is probed (ffprobe, then an in-process MP4/Matroska/AVI
# stream scan) before it is placed: a video download without an audio track is
# rejected and retried with the next candidate. For mp4/mov the audio track is
# re-encoded to AAC when the source codec (e.g. Opus from a webm audio stream)
# would be unplayable in common players.
# If a candidate fails with "Requested format is not available" (or a merge
# error), the worker logs it, tells the UI via a progress message, and tries
# the next candidate instead of failing the whole job.
#
# Final placement is owned by this worker, not by yt-dlp's MoveFiles PP:
#   1. every download is staged in data/tmp/<job-id>-<pid>-<ms>/, so yt-dlp's
#      own MoveFiles step sees src == dst inside staging and is a no-op
#      (it cannot hang or fail while moving a multi-GB file);
#   2. once extract_info returns, the finished file is sanitized, renamed and
#      atomically moved into data/downloads (collisions get " (2)", " (3)";
#      an identical-size existing target is reused; transient Windows
#      PermissionError locks are retried; every failure is logged to
#      data/logs/media_worker.log);
#   3. only after the file is verified in data/downloads does the worker
#      emit {"status":"progress","state":"completed","path":...} followed by
#      the terminal {"status":"completed","path":...} line, so the UI can
#      never stick on "Post-processing (MoveFiles)...".
#   4. the staging folder (including .part/.ytdl fragments) is removed in a
#      finally block whether the job succeeded or failed.

from __future__ import annotations

import errno
import json
import os
import re
import shutil
import subprocess
import sys
import time
import traceback
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


def _install_no_window_subprocess() -> None:
    """Windows: force CREATE_NO_WINDOW on every child spawned via subprocess.

    sidecar.rs starts media_worker.exe itself with CREATE_NO_WINDOW, but that
    flag is not inherited by grandchildren. Because this worker has no
    console, every ffmpeg/ffprobe invocation yt-dlp launches would otherwise
    allocate a brand-new visible console window. The patch must run BEFORE
    yt_dlp is imported: yt_dlp.utils._utils defines its own Popen subclass of
    subprocess.Popen at import time, so patching later would miss it.
    """
    if os.name != "nt":
        return
    import subprocess

    base = subprocess.Popen
    if getattr(base, "_omni_no_window", False):
        return
    _CREATE_NO_WINDOW = 0x08000000

    class _HiddenPopen(base):  # type: ignore[misc, valid-type]
        _omni_no_window = True

        def __init__(self, *args, **kwargs):
            kwargs["creationflags"] = int(kwargs.get("creationflags") or 0) | _CREATE_NO_WINDOW
            super().__init__(*args, **kwargs)

    subprocess.Popen = _HiddenPopen  # type: ignore[assignment]


_install_no_window_subprocess()

try:
    import yt_dlp  # type: ignore
except ImportError:
    yt_dlp = None  # type: ignore


# ---------------------------------------------------------------------------
# Logging (stderr + <portable root>/data/logs/media_worker.log)
# ---------------------------------------------------------------------------

def _candidate_roots() -> List[Path]:
    roots: List[Path] = []
    env_root = os.environ.get("OMNI_PORTABLE_ROOT")
    if env_root:
        roots.append(Path(env_root))
    try:
        cwd = Path.cwd()
        roots.append(cwd)
        roots.extend(cwd.parents)
    except OSError:
        pass
    try:
        exe_dir = Path(sys.executable).resolve().parent
        roots.append(exe_dir)
        roots.extend(exe_dir.parents)
    except OSError:
        pass
    try:
        here = Path(__file__).resolve().parent
        roots.append(here)
        roots.extend(here.parents)
    except OSError:
        pass
    return roots


def _log_root() -> Optional[Path]:
    for cand in _candidate_roots():
        try:
            if (cand / "data" / "logs").is_dir():
                return cand
        except OSError:
            continue
    return None


_LOG_ROOT = _log_root()
_LOG_FILE_DEFAULT = (_LOG_ROOT / "data" / "logs" / "media_worker.log") if _LOG_ROOT else None
_LOG_FILE: Optional[Path] = _LOG_FILE_DEFAULT


def configure_log_dir(log_dir: Optional[str]) -> None:
    """Point the worker log at the portable tree's data/logs (payload log_dir)."""
    global _LOG_FILE
    if log_dir:
        try:
            p = Path(log_dir)
            p.mkdir(parents=True, exist_ok=True)
            _LOG_FILE = p / "media_worker.log"
            return
        except OSError:
            pass
    if _LOG_FILE is None:
        _LOG_FILE = _LOG_FILE_DEFAULT


def log(msg: str) -> None:
    line = f"[media_worker] {msg}"
    try:
        print(line, file=sys.stderr, flush=True)
    except Exception:
        pass
    if _LOG_FILE is not None:
        try:
            _LOG_FILE.parent.mkdir(parents=True, exist_ok=True)
            with _LOG_FILE.open("a", encoding="utf-8") as f:
                f.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} {line}\n")
        except Exception:
            pass


def emit_json(obj: Dict[str, Any]) -> None:
    """Write one JSON line to stdout.

    ensure_ascii=True keeps the line pure ASCII regardless of the pipe/console
    encoding of a frozen Windows exe, so non-ASCII titles can never raise
    UnicodeEncodeError in the middle of the progress stream.
    """
    line = json.dumps(obj, ensure_ascii=True, separators=(",", ":"))
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


class _YdlLogger:
    """Route yt-dlp messages to stderr + log file; never to stdout."""

    def debug(self, msg: str) -> None:
        pass

    def info(self, msg: str) -> None:
        pass

    def warning(self, msg: str) -> None:
        log(f"yt-dlp: {msg}")

    def error(self, msg: str) -> None:
        log(f"yt-dlp error: {msg}")


# ---------------------------------------------------------------------------
# Probe
# ---------------------------------------------------------------------------

def probe_url(url: str) -> Dict[str, Any]:
    if yt_dlp is None:
        raise RuntimeError("yt-dlp is not installed in this worker build")
    opts = {
        "quiet": True,
        "no_warnings": True,
        "noprogress": True,
        "skip_download": True,
        "noplaylist": True,
        "logger": _YdlLogger(),
    }
    with yt_dlp.YoutubeDL(opts) as ydl:
        info = ydl.extract_info(url, download=False)
    if not isinstance(info, dict):
        raise RuntimeError(f"could not extract info for {url}")
    formats: List[Dict[str, Any]] = []
    for f in info.get("formats", []) or []:
        formats.append({
            "format_id": f.get("format_id"),
            "ext": f.get("ext"),
            "resolution": f.get("resolution") or "audio-only",
            "fps": f.get("fps"),
            "vcodec": f.get("vcodec"),
            "acodec": f.get("acodec"),
            "abr": f.get("abr"),
            "vbr": f.get("vbr"),
            "filesize": f.get("filesize") or f.get("filesize_approx"),
        })
    return {
        "status": "ok",
        "title": info.get("title"),
        "thumbnail": info.get("thumbnail"),
        "duration": info.get("duration"),
        "extractor": info.get("extractor_key"),
        "formats": formats,
    }


# ---------------------------------------------------------------------------
# Tool discovery (ffmpeg / ffprobe)
# ---------------------------------------------------------------------------

def _exe_name(base: str) -> str:
    return f"{base}.exe" if os.name == "nt" else base


def _find_tool(name: str, extra_dirs: List[str]) -> Optional[str]:
    exe = _exe_name(name)
    for d in extra_dirs:
        if not d:
            continue
        for candidate in (os.path.join(d, exe), os.path.join(d, name)):
            try:
                if os.path.isfile(candidate):
                    return os.path.abspath(candidate)
            except OSError:
                continue
    found = shutil.which(name) or shutil.which(exe)
    return os.path.abspath(found) if found else None


def _tool_search_dirs(ffmpeg_dir: Optional[str]) -> List[str]:
    dirs: List[str] = []
    if ffmpeg_dir:
        dirs.append(ffmpeg_dir)
    dirs.append(os.path.join(".", "bin"))
    try:
        dirs.append(str(Path(sys.executable).resolve().parent))
    except OSError:
        pass
    return dirs


def _resolve_ffmpeg_path(ffmpeg_dir: Optional[str]) -> Optional[str]:
    return _find_tool("ffmpeg", _tool_search_dirs(ffmpeg_dir))


def _resolve_ffprobe_path(ffmpeg_dir: Optional[str], ffmpeg_path: Optional[str]) -> Optional[str]:
    dirs = _tool_search_dirs(ffmpeg_dir)
    if ffmpeg_path:
        dirs.insert(0, os.path.dirname(ffmpeg_path))
    return _find_tool("ffprobe", dirs)


# ---------------------------------------------------------------------------
# Format candidate chains
# ---------------------------------------------------------------------------

def _resolution_height(resolution: str) -> Optional[int]:
    r = str(resolution or "").strip().lower().lstrip("p")
    if r in ("", "best"):
        return None
    if r == "4k":
        return 2160
    digits = "".join(ch for ch in r if ch.isdigit())
    return int(digits) if digits else None


def _container_ext(container: Optional[str]) -> str:
    c = (container or "mp4").strip().lower()
    return c if c in ("mp4", "webm", "mkv", "mov", "avi") else "mp4"


def _dedupe(seq: List[str]) -> List[str]:
    out: List[str] = []
    for item in seq:
        if item and item not in out:
            out.append(item)
    return out


def _video_format_candidates(
    resolution: str,
    prefer_60fps: bool,
    container: Optional[str],
    has_ffmpeg: bool,
) -> List[str]:
    height = _resolution_height(resolution)
    h = f"[height<={height}]" if height else ""
    fps = "[fps>=60]" if prefer_60fps else ""
    ext = _container_ext(container)

    if has_ffmpeg:
        if ext in ("mp4", "mov"):
            # H.264 + AAC first: every Windows/macOS player and editor can
            # decode that pair. A VP9/AV1 + Opus merge into .mp4 has an audio
            # stream ffprobe can see but Windows Media Player cannot decode,
            # which is exactly the "downloaded video is silent" report.
            return _dedupe([
                f"bestvideo[ext=mp4][vcodec^=avc1]{h}{fps}+bestaudio[ext=m4a]/"
                f"bestvideo[ext=mp4][vcodec^=avc1]{h}+bestaudio[ext=m4a]",
                f"bestvideo[ext=mp4]{h}+bestaudio[ext=m4a]/bestvideo{h}+bestaudio",
                f"best{h}/best",
                "best",
            ])
        if ext == "webm":
            return _dedupe([
                f"bestvideo[ext=webm]{h}{fps}+bestaudio[ext=webm]/"
                f"bestvideo[ext=webm]{h}+bestaudio[ext=webm]",
                f"bestvideo{h}+bestaudio/best{h}/best",
                f"best{h}/best",
                "best",
            ])
        return _dedupe([
            # Requested height, prefer 60 fps, fall back inside the chain to
            # any height <= cap and then any single-file stream.
            f"bestvideo{h}{fps}+bestaudio/bestvideo{h}+bestaudio/best{h}/best",
            # Container-friendly streams at the requested height.
            f"bestvideo[ext={ext}]{h}+bestaudio/best[ext={ext}]{h}/best[ext={ext}]/best",
            # Single-file progressive stream - no merge required.
            f"best{h}/best",
            "best",
        ])

    # No ffmpeg/ffprobe available: never ask for bestvideo+bestaudio (yt-dlp
    # would fail: merging needs ffmpeg). Only single-file streams. A
    # video-only fallback is deliberately absent: it produces a silent video
    # and used to be reported as a successful download.
    return _dedupe([
        f"best[ext={ext}]{h}/best{h}/best[ext=mp4]/best",
        f"best{h}/best",
        "best[ext=mp4]/best",
        "best",
    ])


def _audio_format_candidates() -> List[str]:
    return _dedupe([
        "bestaudio[ext=m4a]/bestaudio/best",
        "bestaudio/best",
        "best",
    ])


def _build_format_selector(mode: str, resolution: str, prefer_60fps: bool) -> str:
    """Primary selector (kept for callers/tests that only need the first try)."""
    if mode == "audio":
        return _audio_format_candidates()[0]
    return _video_format_candidates(resolution, prefer_60fps, "mp4", True)[0]


_RETRYABLE_TOKENS = (
    "requested format is not available",
    "format is not available",
    "no video formats",
    "no audio formats",
    "no formats found",
    "incompatible",
    "ffmpeg",
    "ffprobe",
    "merging",
    "merge",
    "postprocess",
    "post-process",
    "post processing",
    "unsupported codec",
    "no audio",
    "no video",
    "audio remux",
)


def _is_format_or_merge_failure(exc: Exception) -> bool:
    msg = str(exc).lower()
    # A file-move failure is never fixable by downloading a different format:
    # retrying would only re-download the whole video for nothing.
    if "movefiles" in msg or "moving file" in msg or "unable to move" in msg:
        return False
    return any(tok in msg for tok in _RETRYABLE_TOKENS)


def _trim_args(trim_start: Optional[str], trim_end: Optional[str]) -> List[str]:
    args: List[str] = []
    if trim_start and str(trim_start).strip():
        args.extend(["-ss", str(trim_start).strip()])
    if trim_end and str(trim_end).strip():
        args.extend(["-to", str(trim_end).strip()])
    return args


# ---------------------------------------------------------------------------
# Stream verification (audio track must exist before a download is "done")
# ---------------------------------------------------------------------------

_CREATE_NO_WINDOW = 0x08000000
_MP4_AUDIO_SAFE = {"aac", "mp3", "ac3", "eac3", "alac"}
_MP4_VIDEO_SAFE = {"h264", "hevc", "av1", "vp9", "mpeg4", "mjpeg"}
_WEBM_AUDIO_SAFE = {"opus", "vorbis"}
_WEBM_VIDEO_SAFE = {"vp8", "vp9", "av1"}


def _hidden_flags() -> int:
    return _CREATE_NO_WINDOW if os.name == "nt" else 0


_PE_SUPPORTED_MACHINES = {0x014C, 0x8664, 0xAA64}  # x86 (WOW64), x64, arm64


def _harden_windows_error_mode() -> None:
    """Suppress Windows modal error dialogs (critical errors / 16-bit image)."""
    if os.name != "nt":
        return
    try:
        import ctypes
        # SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX
        ctypes.windll.kernel32.SetErrorMode(0x0001 | 0x0002 | 0x8000)
    except Exception:
        pass


def _pe_image_runnable(path: str) -> bool:
    """True when `path` is a real PE image the Windows loader can start.

    A text/truncated file named ffprobe.exe (or a 16-bit NE/LE image) makes
    CreateProcessW hand it to the 16-bit subsystem, which raises a modal
    "Unsupported 16-Bit Application" dialog and blocks the caller until a
    human clicks OK. Refusing anything without a valid PE header keeps the
    worker headless and lets probe_media_streams fall back to the container
    sniffers instead of hanging.
    """
    if os.name != "nt":
        return True
    try:
        with open(path, "rb") as f:
            head = f.read(0x40)
            if len(head) < 0x40 or head[:2] != b"MZ":
                return False
            pe_off = int.from_bytes(head[0x3C:0x40], "little")
            if pe_off < 0x40 or pe_off > 32 * 1024 * 1024:
                return False
            f.seek(pe_off)
            pe = f.read(6)
            if len(pe) < 6 or pe[:4] != b"PE\x00\x00":
                return False
            if int.from_bytes(pe[4:6], "little") not in _PE_SUPPORTED_MACHINES:
                return False
            f.seek(pe_off + 24)  # optional header magic after the 20-byte COFF header
            magic = f.read(2)
            return magic in (b"\x0b\x01", b"\x0b\x02")  # PE32 / PE32+
    except OSError:
        return False


_harden_windows_error_mode()


def _read_box_header(f: Any, pos: int, end: int) -> Optional[Tuple[bytes, int, int]]:
    """Return (type, payload_start, box_end) for the ISO-BMFF box at pos."""
    try:
        f.seek(pos)
        head = f.read(16)
    except OSError:
        return None
    if len(head) < 8:
        return None
    size = int.from_bytes(head[0:4], "big")
    typ = head[4:8]
    header = 8
    if size == 1:
        if len(head) < 16:
            return None
        size = int.from_bytes(head[8:16], "big")
        header = 16
    elif size == 0:
        size = end - pos
    if size < header or pos + size > end:
        return None
    return typ, pos + header, pos + size


def _iter_boxes(f: Any, start: int, end: int):
    pos = start
    while pos + 8 <= end:
        parsed = _read_box_header(f, pos, end)
        if parsed is None:
            return
        typ, payload, box_end = parsed
        yield typ, payload, box_end
        pos = box_end


def _fourcc(raw: Optional[bytes]) -> Optional[str]:
    if not raw:
        return None
    try:
        return raw.decode("ascii", "replace").strip("\x00 ").lower() or None
    except Exception:
        return None


_MP4_CODEC_MAP = {
    "avc1": "h264",
    "avc3": "h264",
    "hev1": "hevc",
    "hvc1": "hevc",
    "av01": "av1",
    "vp09": "vp9",
    "vp08": "vp8",
    "mp4a": "aac",
    "mp4v": "mpeg4",
    ".mp3": "mp3",
    "ac-3": "ac3",
    "ec-3": "eac3",
    "opus": "opus",
    "alac": "alac",
    "flac": "flac",
    "mjpg": "mjpeg",
}


def _mp4_trak_info(f: Any, start: int, end: int) -> Tuple[Optional[bytes], Optional[str]]:
    handler: Optional[bytes] = None
    codec: Optional[str] = None
    for typ, payload, box_end in _iter_boxes(f, start, end):
        if typ != b"mdia":
            continue
        for sub, p2, e2 in _iter_boxes(f, payload, box_end):
            if sub == b"hdlr":
                try:
                    f.seek(p2 + 8)
                    handler = f.read(4) or None
                except OSError:
                    handler = None
            elif sub == b"minf":
                for styp, p3, e3 in _iter_boxes(f, p2, e2):
                    if styp != b"stbl":
                        continue
                    for ttyp, p4, e4 in _iter_boxes(f, p3, e3):
                        if ttyp != b"stsd":
                            continue
                        try:
                            f.seek(p4 + 8)
                            entry = f.read(8)
                        except OSError:
                            entry = b""
                        if len(entry) == 8:
                            raw = _fourcc(entry[4:8])
                            codec = _MP4_CODEC_MAP.get(raw or "", raw)
                        break
                    break
    return handler, codec


def _sniff_mp4(path: Path) -> Optional[Dict[str, Any]]:
    """Count audio/video tracks in an ISO-BMFF file without ffprobe."""
    try:
        size = path.stat().st_size
        if size < 16:
            return None
        with path.open("rb") as f:
            audio = video = 0
            audio_codec = video_codec = None
            for typ, payload, box_end in _iter_boxes(f, 0, size):
                if typ != b"moov":
                    continue
                for ttyp, p2, e2 in _iter_boxes(f, payload, box_end):
                    if ttyp != b"trak":
                        continue
                    handler, codec = _mp4_trak_info(f, p2, e2)
                    if handler == b"soun":
                        audio += 1
                        audio_codec = audio_codec or codec
                    elif handler == b"vide":
                        video += 1
                        video_codec = video_codec or codec
            if audio or video:
                return {
                    "audio": audio,
                    "video": video,
                    "audio_codec": audio_codec,
                    "video_codec": video_codec,
                    "source": "mp4",
                }
    except OSError as exc:
        log(f"mp4 stream sniff failed for {path}: {exc}")
    return None


def _read_vint(data: bytes, pos: int, keep_marker: bool) -> Tuple[Optional[int], int]:
    if pos >= len(data):
        return None, pos
    first = data[pos]
    if first == 0:
        return None, pos
    length = 1
    mask = 0x80
    while not (first & mask):
        mask >>= 1
        length += 1
        if length > 8:
            return None, pos
    if pos + length > len(data):
        return None, pos
    value = first if keep_marker else (first & (mask - 1))
    for i in range(1, length):
        value = (value << 8) | data[pos + i]
    return value, pos + length


_EBML_CODEC_MAP = {
    "A_AAC": "aac",
    "A_OPUS": "opus",
    "A_VORBIS": "vorbis",
    "A_MPEG/L3": "mp3",
    "A_FLAC": "flac",
    "V_VP8": "vp8",
    "V_VP9": "vp9",
    "V_AV1": "av1",
    "V_MPEG4/ISO/AVC": "h264",
    "V_MPEGH/ISO/HEVC": "hevc",
}


def _sniff_ebml(path: Path) -> Optional[Dict[str, Any]]:
    """Count audio/video tracks in a Matroska/WebM file without ffprobe."""
    try:
        with path.open("rb") as f:
            data = f.read(4 * 1024 * 1024)
    except OSError as exc:
        log(f"ebml stream sniff failed for {path}: {exc}")
        return None
    audio = video = 0
    audio_codec = video_codec = None
    end = len(data)

    def walk(start: int, stop: int, depth: int) -> None:
        nonlocal audio, video, audio_codec, video_codec
        if depth > 8:
            return
        pos = start
        while pos < stop:
            eid, p2 = _read_vint(data, pos, True)
            if eid is None:
                return
            esize, p3 = _read_vint(data, p2, False)
            if esize is None:
                return
            payload_end = min(stop, p3 + esize)
            if eid in (0x18538067, 0x1654AE6B):  # Segment, Tracks
                walk(p3, payload_end, depth + 1)
            elif eid == 0xAE:  # TrackEntry
                ttype: Optional[int] = None
                codec: Optional[str] = None
                p = p3
                while p < payload_end:
                    cid, c2 = _read_vint(data, p, True)
                    csz, c3 = _read_vint(data, c2, False)
                    if cid is None or csz is None:
                        break
                    cend = min(payload_end, c3 + csz)
                    if cid == 0x83 and c3 < cend:
                        ttype = data[c3]
                    elif cid == 0x86 and c3 < cend:
                        raw = data[c3:cend].decode("ascii", "replace").strip("\x00 ")
                        codec = _EBML_CODEC_MAP.get(raw, raw.lower() or None)
                    p = cend
                if ttype == 2:
                    audio += 1
                    audio_codec = audio_codec or codec
                elif ttype == 1:
                    video += 1
                    video_codec = video_codec or codec
            pos = payload_end

    walk(0, end, 0)
    if audio or video:
        return {
            "audio": audio,
            "video": video,
            "audio_codec": audio_codec,
            "video_codec": video_codec,
            "source": "ebml",
        }
    return None


def _sniff_avi(path: Path) -> Optional[Dict[str, Any]]:
    """Count audio/video streams in an AVI file without ffprobe."""
    try:
        with path.open("rb") as f:
            data = f.read(2 * 1024 * 1024)
    except OSError:
        return None
    audio = video = 0
    idx = data.find(b"strh")
    while idx != -1:
        pos = idx + 8
        if pos + 4 <= len(data):
            kind = data[pos:pos + 4]
            if kind == b"vids":
                video += 1
            elif kind == b"auds":
                audio += 1
        idx = data.find(b"strh", idx + 4)
    if audio or video:
        return {
            "audio": audio,
            "video": video,
            "audio_codec": None,
            "video_codec": None,
            "source": "avi",
        }
    return None


def probe_media_streams(path: Path, ffprobe_path: Optional[str] = None) -> Optional[Dict[str, Any]]:
    """Return {'audio': n, 'video': n, 'audio_codec': ...} or None if unknown.

    ffprobe is authoritative when it is bundled. The container sniffers keep
    the check working in a build that shipped without ffprobe, and they are
    also the fallback when ffprobe rejects a still-growing/odd file.
    """
    if ffprobe_path:
        if not _pe_image_runnable(ffprobe_path):
            log(
                f"ffprobe skipped for {path}: {ffprobe_path} is not a valid "
                "executable image; using container sniff"
            )
        else:
            _harden_windows_error_mode()
            try:
                r = subprocess.run(
                    [
                        ffprobe_path, "-v", "error", "-print_format", "json",
                        "-show_streams", str(path),
                    ],
                    capture_output=True,
                    stdin=subprocess.DEVNULL,
                    timeout=20,
                    creationflags=_hidden_flags(),
                )
                if r.returncode == 0:
                    payload = json.loads((r.stdout or b"{}").decode("utf-8", "replace") or "{}")
                    streams = payload.get("streams") or []
                    audio = [s for s in streams if s.get("codec_type") == "audio"]
                    video = [s for s in streams if s.get("codec_type") == "video"]
                    if audio or video:
                        return {
                            "audio": len(audio),
                            "video": len(video),
                            "audio_codec": (audio[0].get("codec_name") or None) if audio else None,
                            "video_codec": (video[0].get("codec_name") or None) if video else None,
                            "source": "ffprobe",
                        }
                else:
                    log(
                        f"ffprobe failed for {path} (exit {r.returncode}): "
                        f"{(r.stderr or b'')[:200]!r}; using container sniff"
                    )
            except subprocess.TimeoutExpired:
                log(f"ffprobe timed out for {path} after 20s; using container sniff")
            except Exception as exc:
                log(
                    f"ffprobe unavailable for {path}: {type(exc).__name__}: {exc}; "
                    "using container sniff"
                )

    ext = path.suffix.lower()
    if ext in (".mp4", ".m4v", ".mov", ".m4a", ".3gp"):
        return _sniff_mp4(path)
    if ext in (".mkv", ".webm", ".mka"):
        return _sniff_ebml(path)
    if ext == ".avi":
        return _sniff_avi(path)
    return None


def _audio_codec_ok(container: str, codec: Optional[str]) -> bool:
    c = (codec or "").lower()
    if not c:
        return False
    if container in ("mp4", "mov"):
        return c in _MP4_AUDIO_SAFE
    if container == "webm":
        return c in _WEBM_AUDIO_SAFE
    return True


def _ensure_compatible_audio(
    src: Path,
    ffmpeg_path: Optional[str],
    ffprobe_path: Optional[str],
    container: str,
) -> Path:
    """Re-encode the audio track to the container's universally playable codec.

    A webm Opus track copied into an .mp4 keeps an audio stream that ffprobe
    sees but Windows Media Player / Movies & TV cannot decode - the file plays
    silent. Re-encoding to AAC (mp4/mov) or Opus (webm) fixes playback.
    """
    if not ffmpeg_path or container not in ("mp4", "mov", "webm"):
        return src
    streams = probe_media_streams(src, ffprobe_path)
    if not streams or int(streams.get("audio") or 0) < 1:
        return src

    codec = streams.get("audio_codec")
    video_codec = (streams.get("video_codec") or "").lower()
    if container in ("mp4", "mov") and video_codec and video_codec not in _MP4_VIDEO_SAFE:
        raise RuntimeError(
            f"incompatible codecs for {container}: video {video_codec!r}; "
            "retrying with a container-compatible format"
        )
    if container == "webm" and video_codec and video_codec not in _WEBM_VIDEO_SAFE:
        raise RuntimeError(
            f"incompatible codecs for webm: video {video_codec!r}; "
            "retrying with a container-compatible format"
        )
    if _audio_codec_ok(container, codec):
        return src

    if not _pe_image_runnable(ffmpeg_path):
        raise RuntimeError(
            f"audio remux failed: {ffmpeg_path} is not a valid executable image; "
            "retrying with a container-compatible format"
        )
    _harden_windows_error_mode()
    tmp = src.with_name(f"{src.stem}.audiofix{src.suffix}")
    args = [
        ffmpeg_path, "-hide_banner", "-loglevel", "error", "-y",
        "-i", str(src),
        "-map", "0:v:0?", "-map", "0:a:0",
        "-c:v", "copy",
    ]
    if container in ("mp4", "mov"):
        args.extend(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
    else:
        args.extend(["-c:a", "libopus", "-b:a", "160k"])
    args.append(str(tmp))
    log(
        f"audio remux: {src.name} audio={codec or 'unknown'} -> "
        f"{'aac' if container in ('mp4', 'mov') else 'opus'} for {container}"
    )
    try:
        r = subprocess.run(
            args,
            capture_output=True,
            stdin=subprocess.DEVNULL,
            timeout=900,
            creationflags=_hidden_flags(),
        )
    except Exception as exc:
        raise RuntimeError(f"audio remux failed for {src.name}: {type(exc).__name__}: {exc}")
    if r.returncode != 0 or not tmp.is_file() or tmp.stat().st_size <= 0:
        try:
            tmp.unlink()
        except OSError:
            pass
        err = (r.stderr or b"")[:300].decode("utf-8", "replace")
        raise RuntimeError(f"audio remux failed for {src.name} (exit {r.returncode}): {err}")
    try:
        os.replace(str(tmp), str(src))
    except OSError as exc:
        raise RuntimeError(f"audio remux failed to replace {src.name}: {exc}")
    log(f"audio remux ok: {src} ({src.stat().st_size} bytes)")
    return src


def _clean_staging_files(staging: Path) -> None:
    """Delete staged media between format attempts (keep the folder)."""
    try:
        for p in staging.rglob("*"):
            if p.is_file():
                try:
                    p.unlink()
                except OSError as exc:
                    log(f"staging retry cleanup failed for {p}: {exc}")
    except OSError as exc:
        log(f"staging retry cleanup error for {staging}: {exc}")


# ---------------------------------------------------------------------------
# Final placement (staging -> data/downloads)
# ---------------------------------------------------------------------------

_RESERVED_NAMES = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}
_INVALID_FILENAME_CHARS = re.compile(r'[<>:"/\\|?*\x00-\x1f\x7f]')
_PARTIAL_SUFFIXES = (".part", ".ytdl", ".temp", ".tmp", ".part-frag")
_SIDECAR_EXTS = {".jpg", ".jpeg", ".png", ".webp", ".json", ".description", ".vtt", ".srt", ".ass"}


def _safe_component(value: Any, default: str = "job", limit: int = 48) -> str:
    comp = re.sub(r"[^A-Za-z0-9._-]+", "_", str(value or "")).strip("._-")
    return (comp[:limit] or default)


def sanitize_filename(name: str, fallback: str = "download", max_len: int = 150) -> str:
    """Return a Windows+POSIX safe basename derived from `name`.

    Replaces reserved characters, trims trailing dots/spaces (Windows rejects
    them), escapes reserved device names (CON, NUL, COM1...) and caps the
    stem length so `<portable root>\\data\\downloads\\<name>` stays under the
    260-character MAX_PATH limit.
    """
    raw = _INVALID_FILENAME_CHARS.sub("_", str(name or ""))
    raw = re.sub(r"\s+", " ", raw).strip(" .")
    if not raw:
        raw = fallback
    stem, ext = os.path.splitext(raw)
    ext = _INVALID_FILENAME_CHARS.sub("", ext)
    if len(ext) > 16:
        ext = ext[:16]
    stem = stem.strip(" .") or fallback
    if stem.upper() in _RESERVED_NAMES:
        stem = f"_{stem}"
    max_stem = max(1, max_len - len(ext))
    if len(stem) > max_stem:
        stem = stem[:max_stem].rstrip(" .") or fallback
    result = (stem + ext).strip(" .")
    return result or fallback


def _is_partial(name: str) -> bool:
    low = name.lower()
    return low.endswith(_PARTIAL_SUFFIXES) or ".part-frag" in low


def _pick_staged_file(
    staging: Path,
    info: Optional[Dict[str, Any]],
    ydl: Any,
    mode: str,
    audio_fmt: str,
    used_pp: bool,
    vid: Optional[str],
) -> Optional[Path]:
    """Locate the finished download inside the per-job staging folder."""
    candidates: List[Path] = []
    if isinstance(info, dict):
        rd = info.get("requested_downloads") or []
        if isinstance(rd, list):
            for entry in rd:
                if not isinstance(entry, dict):
                    continue
                for key in ("filepath", "filename", "_filename"):
                    val = entry.get(key)
                    if val:
                        candidates.append(Path(str(val)))
    if ydl is not None and isinstance(info, dict):
        try:
            prepared = ydl.prepare_filename(info)
            if prepared:
                if mode == "audio" and used_pp:
                    stem, _ = os.path.splitext(prepared)
                    prepared = f"{stem}.{audio_fmt}"
                candidates.append(Path(prepared))
        except Exception:
            pass
    if vid:
        try:
            candidates.extend(
                sorted(staging.glob(f"*{vid}*"), key=lambda p: p.stat().st_mtime, reverse=True)
            )
        except OSError:
            pass
    for cand in candidates:
        try:
            if cand.is_file() and cand.stat().st_size > 0 and not _is_partial(cand.name):
                return cand
        except OSError:
            continue

    # Fall back to the biggest finished non-sidecar file left in staging.
    best: Optional[Path] = None
    best_size = -1
    try:
        for entry in staging.rglob("*"):
            if not entry.is_file() or _is_partial(entry.name):
                continue
            if entry.suffix.lower() in _SIDECAR_EXTS:
                continue
            try:
                size = entry.stat().st_size
            except OSError:
                continue
            if size > best_size:
                best, best_size = entry, size
    except OSError:
        pass
    return best


def _unique_destination(out_dir: Path, filename: str, max_tries: int = 1000) -> Path:
    dest = out_dir / filename
    if not dest.exists():
        return dest
    stem, ext = os.path.splitext(filename)
    for n in range(2, max_tries + 1):
        alt = out_dir / f"{stem} ({n}){ext}"
        if not alt.exists():
            return alt
    raise RuntimeError(f"no free filename available in {out_dir} for {filename!r}")


def _move_into_place(src: Path, out_dir: Path, job_id: Any) -> Path:
    """Move the staged file into data/downloads with sanitize + collision + retry."""
    try:
        src_size = src.stat().st_size
    except OSError as exc:
        raise RuntimeError(f"staged download missing before move: {src} ({exc})") from exc
    if src_size <= 0:
        raise RuntimeError(f"staged download is empty: {src}")

    fallback = f"download-{_safe_component(job_id, 'file')}{src.suffix}"
    safe_name = sanitize_filename(src.name, fallback=fallback)
    existing = out_dir / safe_name
    if existing.is_file():
        try:
            existing_size = existing.stat().st_size
        except OSError as exc:
            existing_size = -1
            log(f"move: cannot stat existing target {existing}: {exc}")
        if existing_size == src_size:
            log(
                f"move skipped: {existing} already in place with identical size "
                f"({src_size} bytes); removing duplicate staged copy {src}"
            )
            try:
                src.unlink()
            except OSError as exc:
                log(f"move cleanup warning: could not delete duplicate staged file {src}: {exc}")
            return existing
        log(
            f"move: target exists with different size ({existing_size} != {src_size}), "
            f"choosing a free name for {existing}"
        )

    dest = _unique_destination(out_dir, safe_name)
    try:
        if os.path.normcase(os.path.abspath(str(src))) == os.path.normcase(os.path.abspath(str(dest))):
            log(f"move skipped: staged file already at final path {dest}")
            return dest
    except OSError:
        pass

    delays = (0.0, 0.25, 0.5, 1.0, 2.0)
    last_err: Optional[BaseException] = None
    for attempt, delay in enumerate(delays, 1):
        if delay:
            time.sleep(delay)
        try:
            if dest.exists():
                # Something appeared at this name since we picked it - never
                # clobber: pick the next free " (n)" name.
                if not dest.is_file() or dest.stat().st_size != src_size:
                    dest = _unique_destination(out_dir, safe_name)
            try:
                os.replace(str(src), str(dest))
            except OSError as exc:
                winerr = getattr(exc, "winerror", None)
                if getattr(exc, "errno", None) == errno.EXDEV or winerr == 17:
                    # Different volume: copy2 + delete fallback.
                    shutil.move(str(src), str(dest))
                else:
                    raise
            if dest.is_file() and not src.exists():
                moved_size = dest.stat().st_size
                if moved_size <= 0:
                    raise OSError(f"moved file is empty: {dest}")
                if moved_size != src_size:
                    log(
                        f"move note: {dest} size {moved_size} differs from staged size {src_size}"
                    )
                log(f"move ok: {src} -> {dest} ({moved_size} bytes, attempt {attempt})")
                return dest
            raise OSError(f"move verification failed for {dest}")
        except Exception as exc:
            last_err = exc
            log(
                f"move attempt {attempt}/{len(delays)} failed: {src} -> {dest}: "
                f"{type(exc).__name__}: {exc}"
            )

    msg = f"could not move download into {out_dir}: {src.name} -> {dest.name}: {last_err}"
    log(f"move failed permanently: {msg}")
    raise RuntimeError(msg)


def _cleanup_staging(staging: Path, job_id: Any) -> None:
    """Remove the per-job staging folder and any .part/.ytdl fragments."""
    try:
        if not staging.exists():
            return
        shutil.rmtree(staging, ignore_errors=True)
        if staging.exists():
            # Last resort: delete files individually and log what is locked.
            for p in sorted(staging.rglob("*"), reverse=True):
                try:
                    if p.is_file():
                        p.unlink()
                    elif p.is_dir():
                        p.rmdir()
                except OSError as exc:
                    log(f"staging cleanup failed for {p} (job={job_id}): {exc}")
            try:
                staging.rmdir()
            except OSError as exc:
                log(f"staging dir cleanup failed for {staging} (job={job_id}): {exc}")
    except Exception as exc:
        log(f"staging cleanup error for {staging} (job={job_id}): {exc}")


# ---------------------------------------------------------------------------
# Download
# ---------------------------------------------------------------------------

def execute_download(req: Dict[str, Any]) -> Dict[str, Any]:
    if yt_dlp is None:
        raise RuntimeError("yt-dlp is not installed in this worker build")

    configure_log_dir(req.get("log_dir"))

    job_id = req.get("job_id")
    url = str(req.get("url") or "").strip()
    if not url:
        raise RuntimeError("empty url")

    out_dir = Path(str(req.get("output_dir") or "./data/downloads"))
    out_dir.mkdir(parents=True, exist_ok=True)
    out_dir = out_dir.resolve()

    mode = str(req.get("mode") or "video").strip().lower()
    if mode not in ("video", "audio"):
        mode = "video"
    container = _container_ext(req.get("container"))
    resolution = str(req.get("resolution") or "best")
    prefer_60fps = bool(req.get("prefer_60fps", True))
    audio_fmt = str(req.get("audio_format") or "mp3").strip().lower()
    if audio_fmt not in ("mp3", "m4a", "aac", "flac", "wav", "opus", "ogg"):
        audio_fmt = "mp3"
    # yt-dlp's FFmpegExtractAudio accepts 'vorbis' (writes .ogg); "ogg" is an
    # invalid codec name and fails postprocessing after the whole download.
    audio_codec = "vorbis" if audio_fmt == "ogg" else audio_fmt
    audio_bitrate = str(req.get("audio_bitrate") or "320")
    trim_start = req.get("trim_start")
    trim_end = req.get("trim_end")
    normalize = bool(req.get("normalize_loudness", False))
    embed_thumb = bool(req.get("embed_thumbnail", True))
    no_playlist = bool(req.get("no_playlist", True))
    try:
        speed_limit_kbps = max(0, int(req.get("speed_limit_kbps") or 0))
    except (TypeError, ValueError):
        speed_limit_kbps = 0

    ffmpeg_path = _resolve_ffmpeg_path(req.get("ffmpeg_dir"))
    ffprobe_path = _resolve_ffprobe_path(req.get("ffmpeg_dir"), ffmpeg_path)
    has_ffmpeg = ffmpeg_path is not None
    ffmpeg_location = os.path.dirname(ffmpeg_path) if ffmpeg_path else None

    # Per-job staging folder under data/tmp (same volume as data/downloads, so
    # the final placement is an atomic rename).
    temp_base = req.get("temp_dir")
    tmp_root = Path(str(temp_base)) if temp_base else (out_dir.parent / "tmp")
    try:
        tmp_root.mkdir(parents=True, exist_ok=True)
        tmp_root = tmp_root.resolve()
    except OSError as exc:
        log(f"temp dir unavailable ({tmp_root}): {exc}; staging under downloads dir")
        tmp_root = out_dir / ".staging"
        tmp_root.mkdir(parents=True, exist_ok=True)
        tmp_root = tmp_root.resolve()
    staging = tmp_root / f"{_safe_component(job_id, 'job')}-{os.getpid()}-{int(time.time() * 1000)}"
    staging.mkdir(parents=True, exist_ok=True)

    pause_flag: Optional[Path] = None
    raw_pause_flag = req.get("pause_flag")
    if raw_pause_flag:
        try:
            pause_flag = Path(str(raw_pause_flag))
        except (TypeError, ValueError):
            pause_flag = None

    log(
        f"download start job={job_id} mode={mode} container={container} "
        f"res={resolution} ffmpeg={ffmpeg_path or 'missing'} "
        f"ffprobe={ffprobe_path or 'missing'} staging={staging} out={out_dir}"
    )

    last_stats: Dict[str, Any] = {
        "downloaded": 0,
        "total": 0,
        "speed": 0,
        "percent": 0.0,
        "title": None,
    }

    def emit_progress(message: Optional[str] = None, **extra: Any) -> None:
        payload: Dict[str, Any] = {
            "status": "progress",
            "job_id": job_id,
            "downloaded_bytes": int(last_stats["downloaded"]),
            "total_bytes": int(last_stats["total"]),
            "bytes_per_sec": int(last_stats["speed"]),
            "percent": round(float(last_stats["percent"]), 2),
        }
        if message:
            payload["message"] = message
        if last_stats.get("title"):
            payload["title"] = last_stats["title"]
        payload.update(extra)
        emit_json(payload)

    emit_progress("Starting download...")
    if not has_ffmpeg:
        emit_progress("ffmpeg/ffprobe not bundled - using single-file best available stream")

    def wait_if_paused() -> None:
        """Cooperative pause: Rust creates data/tmp/.pause-<job>.flag while the
        user has paused this job and removes it on resume/cancel. Blocking in
        the yt-dlp hook parks the download thread without killing the worker."""
        if pause_flag is None:
            return
        while True:
            try:
                if not pause_flag.exists():
                    return
            except OSError:
                return
            time.sleep(0.2)

    def progress_hook(d: Dict[str, Any]) -> None:
        wait_if_paused()
        status = d.get("status")
        info = d.get("info_dict") or {}
        if isinstance(info, dict) and info.get("title"):
            last_stats["title"] = info.get("title")
        if status == "downloading":
            downloaded = int(d.get("downloaded_bytes") or 0)
            total = int(d.get("total_bytes") or d.get("total_bytes_estimate") or 0)
            speed = int(d.get("speed") or 0)
            if total > 0:
                percent = downloaded / total * 100.0
            else:
                fi = d.get("fragment_index")
                fn = d.get("fragment_count")
                try:
                    percent = (float(fi) / float(fn) * 100.0) if fi is not None and fn else 0.0
                except (TypeError, ValueError, ZeroDivisionError):
                    percent = 0.0
            percent = max(0.0, min(percent, 99.9))
            last_stats.update(
                downloaded=downloaded, total=total, speed=speed, percent=percent
            )
            emit_progress()
        elif status == "finished":
            downloaded = int(
                d.get("total_bytes")
                or d.get("downloaded_bytes")
                or last_stats["downloaded"]
                or 0
            )
            total = int(
                d.get("total_bytes")
                or d.get("total_bytes_estimate")
                or last_stats["total"]
                or downloaded
            )
            last_stats.update(
                downloaded=downloaded, total=total, speed=0, percent=99.0
            )
            emit_progress("Download finished, processing...")

    def pp_hook(d: Dict[str, Any]) -> None:
        wait_if_paused()
        st = d.get("status")
        pp = str(d.get("postprocessor") or "ffmpeg")
        if st != "started":
            return
        # yt-dlp always reports MoveFiles; inside staging it is a no-op and
        # final placement is done here after extract_info returns. Never show
        # "Post-processing (MoveFiles)..." to the UI.
        if pp in ("MoveFiles", "MoveFilesAfterDownload"):
            return
        last_stats["percent"] = max(float(last_stats["percent"]), 99.0)
        emit_progress(f"Post-processing ({pp})...")

    t_args = _trim_args(trim_start, trim_end)

    # Candidate list: each entry is {"format": selector, "postprocess": bool}.
    if mode == "audio":
        sels = _audio_format_candidates()
        candidates: List[Dict[str, Any]] = []
        if has_ffmpeg:
            candidates.extend({"format": s, "postprocess": True} for s in sels)
        # Raw-stream fallbacks: no FFmpegExtractAudio needed, saves the
        # original audio container when conversion is impossible.
        candidates.extend({"format": s, "postprocess": False} for s in sels)
    else:
        candidates = [
            {"format": s, "postprocess": False}
            for s in _video_format_candidates(
                resolution, prefer_60fps, container, has_ffmpeg
            )
        ]

    outtmpl = str(staging / "%(title).150B [%(id)s].%(ext)s")
    info: Optional[Dict[str, Any]] = None
    ydl_used: Any = None
    used_format: Optional[str] = None
    used_pp = False
    used_note: Optional[str] = None
    last_exc: Optional[Exception] = None
    verified_src: Optional[Path] = None
    verified_streams: Optional[Dict[str, Any]] = None

    try:
        for idx, cand in enumerate(candidates):
            fmt = cand["format"]
            apply_pp = bool(cand.get("postprocess"))
            postprocessors: List[Dict[str, Any]] = []
            pp_args: Dict[str, List[str]] = {}

            if mode == "audio" and apply_pp:
                quality = "0" if audio_fmt in ("wav", "flac") else audio_bitrate
                postprocessors.append({
                    "key": "FFmpegExtractAudio",
                    "preferredcodec": audio_codec,
                    "preferredquality": quality,
                })
                if embed_thumb and audio_fmt in ("mp3", "m4a", "flac", "opus"):
                    postprocessors.append({"key": "EmbedThumbnail"})
                # EmbedThumbnail may still fail when no thumbnail exists; drop it
                # and retry next candidate on any postprocess error.
                extract_args: List[str] = list(t_args)
                if normalize:
                    extract_args.extend(["-af", "loudnorm=I=-16:TP=-1.5:LRA=11"])
                if extract_args:
                    pp_args["ExtractAudio"] = extract_args
            elif mode == "video" and t_args and has_ffmpeg:
                pp_args["Merger"] = list(t_args)
            elif mode == "video" and t_args and not has_ffmpeg:
                log("trim requested but ffmpeg is not bundled; downloading full file")

            ydl_opts: Dict[str, Any] = {
                "format": fmt,
                "outtmpl": outtmpl,
                "writethumbnail": bool(embed_thumb and mode == "audio" and apply_pp),
                "postprocessors": postprocessors,
                "postprocessor_args": pp_args,
                "progress_hooks": [progress_hook],
                "postprocessor_hooks": [pp_hook],
                "noplaylist": no_playlist,
                "noprogress": True,
                "quiet": True,
                "no_warnings": True,
                "logger": _YdlLogger(),
                "retries": 5,
                "fragment_retries": 5,
                "continuedl": True,
                "nopart": False,
            }
            if mode == "video" and has_ffmpeg:
                ydl_opts["merge_output_format"] = container
            if ffmpeg_location:
                ydl_opts["ffmpeg_location"] = ffmpeg_location
            if speed_limit_kbps > 0:
                # yt-dlp ratelimit is bytes/sec; the UI/config stores KB/s.
                ydl_opts["ratelimit"] = speed_limit_kbps * 1024

            log(
                f"attempt {idx + 1}/{len(candidates)} format={fmt!r} "
                f"postprocess={apply_pp} merge={container if mode == 'video' and has_ffmpeg else 'none'}"
            )
            try:
                with yt_dlp.YoutubeDL(ydl_opts) as ydl:
                    info = ydl.extract_info(url, download=True)
                    ydl_used = ydl
                if info is None:
                    raise RuntimeError("yt-dlp returned no info")

                vid = info.get("id") if isinstance(info, dict) else None
                picked = _pick_staged_file(
                    staging, info, ydl, mode, audio_fmt, apply_pp,
                    str(vid) if vid else None,
                )
                if picked is None:
                    leftovers: List[str] = []
                    try:
                        leftovers = [
                            str(p.relative_to(staging)) for p in staging.rglob("*") if p.is_file()
                        ][:10]
                    except OSError:
                        pass
                    raise RuntimeError(
                        f"download finished but no output file was found in staging "
                        f"({staging}; leftovers={leftovers})"
                    )

                # Never trust the container extension: inspect the streams.
                streams = probe_media_streams(picked, ffprobe_path)
                if streams is not None:
                    log(
                        f"stream check: {picked.name} video={streams.get('video')} "
                        f"audio={streams.get('audio')} vcodec={streams.get('video_codec')} "
                        f"acodec={streams.get('audio_codec')} source={streams.get('source')}"
                    )
                    if mode == "video" and int(streams.get("audio") or 0) < 1:
                        raise RuntimeError(
                            f"downloaded stream has no audio track ({picked.name}); "
                            "retrying with a format that includes audio"
                        )
                    if mode == "video" and int(streams.get("video") or 0) < 1:
                        raise RuntimeError(
                            f"downloaded stream has no video track ({picked.name}); "
                            "retrying with a format that includes video"
                        )
                    if mode == "audio" and int(streams.get("audio") or 0) < 1:
                        raise RuntimeError(
                            f"downloaded file has no audio track ({picked.name}); "
                            "retrying with an audio format"
                        )

                if mode == "video" and streams is not None:
                    picked = _ensure_compatible_audio(
                        picked, ffmpeg_path, ffprobe_path, container
                    )
                    streams = probe_media_streams(picked, ffprobe_path) or streams
                    if int(streams.get("audio") or 0) < 1:
                        raise RuntimeError(
                            f"audio remux produced no audio track ({picked.name})"
                        )

                verified_src = picked
                verified_streams = streams
                used_format = fmt
                used_pp = apply_pp
                if idx > 0:
                    used_note = f"fallback format used: {fmt}"
                    log(used_note)
                last_exc = None
                break
            except Exception as exc:
                last_exc = exc
                msg = str(exc)
                more = idx < len(candidates) - 1
                retryable = _is_format_or_merge_failure(exc)
                if retryable and more:
                    log(
                        f"attempt {idx + 1}/{len(candidates)} format={fmt!r} failed: "
                        f"{msg}; trying next fallback"
                    )
                    _clean_staging_files(staging)
                    last_stats["percent"] = min(float(last_stats["percent"]), 50.0)
                    emit_progress(f"Format fallback: {msg[:180]}")
                    continue
                if retryable and not more and mode == "video" and not has_ffmpeg:
                    if "no audio track" in msg or "no video track" in msg:
                        raise RuntimeError(
                            "the downloaded file is missing an audio track and "
                            "ffmpeg/ffprobe are not bundled, so separate video and "
                            "audio streams cannot be merged. Put ffmpeg.exe and "
                            "ffprobe.exe in the app's bin folder (or on PATH) and "
                            "retry."
                        ) from exc
                    raise RuntimeError(
                        "no single-file stream with both video and audio is available "
                        "for this URL, and ffmpeg/ffprobe are not bundled. Put "
                        "ffmpeg.exe and ffprobe.exe in the app's bin folder (or on "
                        "PATH) so separate video and audio streams can be merged."
                    ) from exc
                raise

        if verified_src is None:
            if (
                not has_ffmpeg
                and last_exc is not None
                and _is_format_or_merge_failure(last_exc)
            ):
                raise RuntimeError(
                    "no single-file stream with both video and audio is available for "
                    "this URL, and ffmpeg/ffprobe are not bundled. Put ffmpeg.exe and "
                    "ffprobe.exe in the app's bin folder (or on PATH) so separate video "
                    "and audio streams can be merged."
                )
            raise last_exc or RuntimeError("download produced no file")

        # Resolve the finished file inside staging, then move it into place.
        src = verified_src

        last_stats["percent"] = max(float(last_stats["percent"]), 99.5)
        emit_progress("Finalizing file...")
        dest = _move_into_place(src, out_dir, job_id)

        try:
            final_size = int(dest.stat().st_size)
        except OSError:
            final_size = int(last_stats.get("downloaded") or 0)
        total_final = max(int(last_stats.get("total") or 0), final_size)
        last_stats.update(
            downloaded=final_size, total=total_final, speed=0, percent=100.0
        )
        final_path = str(dest)
        # Terminal progress event carries the exact final path + state so the
        # UI can flip to completed even before the invoke() promise resolves.
        emit_progress("Completed", state="completed", path=final_path)

        title = info.get("title") if isinstance(info, dict) else None
        audio_info: Optional[Dict[str, Any]] = None
        if verified_streams is not None:
            audio_info = {
                "streams": int(verified_streams.get("audio") or 0),
                "codec": verified_streams.get("audio_codec"),
                "video_codec": verified_streams.get("video_codec"),
                "source": verified_streams.get("source"),
            }
        log(
            f"download completed job={job_id} format={used_format!r} "
            f"postprocess={used_pp} path={final_path} bytes={final_size} "
            f"audio={audio_info}"
        )
        result: Dict[str, Any] = {
            "status": "completed",
            "job_id": job_id,
            "title": title,
            "path": final_path,
            "format_used": used_format,
            "ffmpeg": has_ffmpeg,
        }
        if audio_info is not None:
            result["audio"] = audio_info
        if used_note:
            result["note"] = used_note
        return result
    finally:
        if pause_flag is not None:
            try:
                pause_flag.unlink()
            except OSError:
                pass
        _cleanup_staging(staging, job_id)


def handle(payload: Dict[str, Any]) -> Dict[str, Any]:
    action = payload.get("action")
    try:
        configure_log_dir(payload.get("log_dir"))
        if action == "probe":
            return probe_url(payload["url"])
        if action == "download":
            return execute_download(payload)
        return {"status": "error", "message": f"unknown action: {action!r}"}
    except Exception as exc:
        msg = str(exc) or exc.__class__.__name__
        log(f"error action={action} job={payload.get('job_id')} exc={msg}\n{traceback.format_exc()}")
        return {"status": "error", "job_id": payload.get("job_id"), "message": msg}


def main() -> int:
    # Frozen Windows exes can inherit a legacy console codepage on stdout;
    # force UTF-8 so progress lines never fail on odd title characters.
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="backslashreplace")  # type: ignore[attr-defined]
        except Exception:
            pass
    log(f"started pid={os.getpid()} python={sys.version.split()[0]}")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            payload = json.loads(line)
        except json.JSONDecodeError as e:
            resp = {"status": "error", "message": f"bad json: {e}"}
        else:
            if not isinstance(payload, dict):
                resp = {"status": "error", "message": "request must be a JSON object"}
            else:
                resp = handle(payload)
        emit_json(resp)
    log("stdin closed, exiting")
    return 0


if __name__ == "__main__":
    sys.exit(main())
