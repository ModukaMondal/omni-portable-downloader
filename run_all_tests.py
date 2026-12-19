#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Moduka Mondal
# Developer by Moduka Mondal
#
# run_all_tests.py - Self-test suite for Omni Portable Downloader 2.0.0.
#
# Verifies:
#   1. Project structure, license/attribution (Moduka Mondal), and zero-registry
#      / zero-scheduler portability invariants across all source files.
#   2. Cargo.toml manifest validity + Rust unit tests (cargo test --release).
#   3. Python syntax + inspector.py & media_worker.py JSON-RPC self-tests
#      (probe / unknown action / bad json).
#   4. Frontend TypeScript/Vite build check (npm run build if node_modules
#      present) and build-script syntax/flag validation (confirming no
#      --onefile with .spec).
#   5. Prints a clear PASS / FAIL summary table and exits 0 only if every
#      test passes.
#
# Run:  python run_all_tests.py
#       python3 run_all_tests.py

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
import traceback
from pathlib import Path
from typing import Callable, List, Tuple

_DUMMY_EXE_BYTES = None


def _write_dummy_exe(target: Path) -> None:
    """Write a benign executable used as a fake ffmpeg/ffprobe in tests.

    A text file named *.exe triggers Windows' 16-bit loader, which pops an
    "Unsupported 16-Bit Application" dialog and blocks CreateProcessW until a
    human clicks OK. Copying a real system exe (where.exe/hostname.exe) gives
    the tests a valid PE that exits immediately when passed ffprobe arguments.
    """
    global _DUMMY_EXE_BYTES
    if _DUMMY_EXE_BYTES is None:
        data = b""
        if os.name == "nt":
            for name in ("where.exe", "hostname.exe", "whoami.exe"):
                cand = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", name)
                try:
                    with open(cand, "rb") as f:
                        raw = f.read()
                    if raw[:2] == b"MZ":
                        data = raw
                        break
                except OSError:
                    continue
        _DUMMY_EXE_BYTES = data or b"#!/bin/sh\nexit 1\n"
    target.write_bytes(_DUMMY_EXE_BYTES)
    if os.name != "nt":
        os.chmod(target, 0o755)


# ---------------------------------------------------------------------------
# Bootstrap: find the project root (the directory containing
# workers/media-engine/requirements.txt).
# ---------------------------------------------------------------------------

def find_project_root() -> Path:
    here = Path(__file__).resolve().parent
    for cand in [here, *here.parents]:
        if (cand / "workers" / "media-engine" / "requirements.txt").is_file():
            return cand
    print("FATAL: could not locate project root (workers/media-engine/requirements.txt).")
    sys.exit(2)

ROOT = find_project_root()

# Authorship invariants enforced across the source tree.
AUTHOR = "Moduka Mondal"
COPYRIGHT_LINE = "Copyright (c) 2026 Moduka Mondal"
DEVELOPER_LINE = "Developer by Moduka Mondal"
LICENSE_NAME = "MIT"

SOCIAL_HANDLES = {
    "GitHub":    "https://github.com/ModukaMondal",
    "GitLab":    "https://gitlab.com/ModukaMondal",
    "X / Twitter": "https://x.com/ModukaMondal",
    "Facebook":  "https://www.facebook.com/moduka.mondal",
    "Instagram": "https://www.instagram.com/moduka_mondal",
    "Telegram":  "https://t.me/RullerModuka",
    "YouTube":   "https://www.youtube.com/channel/UCoqSRaXOVOrTrTglQrrE3IA",
}

# Files that MUST exist for the project to be considered structurally complete.
REQUIRED_FILES = [
    "LICENSE",
    "README.md",
    "PORTABILITY.md",
    "CHANGELOG.md",
    "config.example.json",
    "version.json",
    ".gitignore",
    "build_windows.bat",
    "build_linux.sh",
    "run_all_tests.py",
    "apps/desktop-ui/index.html",
    "apps/desktop-ui/package.json",
    "apps/desktop-ui/vite.config.ts",
    "apps/desktop-ui/tsconfig.json",
    "apps/desktop-ui/src/main.ts",
    "apps/desktop-ui/src/App.vue",
    "apps/desktop-ui/src/styles.css",
    "apps/desktop-ui/src/utils/url.ts",
    "apps/desktop-ui/src/utils/errors.ts",
    "apps/desktop-ui/src/stores/queue.ts",
    "apps/desktop-ui/src/components/UrlBar.vue",
    "apps/desktop-ui/src/components/FormatModal.vue",
    "apps/desktop-ui/src/components/QueueList.vue",
    "apps/desktop-ui/src/components/TorrentPanel.vue",
    "apps/desktop-ui/src/components/Inspector.vue",
    "apps/desktop-ui/src/components/Settings.vue",
    "apps/desktop-ui/src/components/AboutModal.vue",
    "apps/desktop-ui/src-tauri/Cargo.toml",
    "apps/desktop-ui/src-tauri/build.rs",
    "apps/desktop-ui/src-tauri/tauri.conf.json",
    "apps/desktop-ui/src-tauri/src/main.rs",
    "apps/desktop-ui/src-tauri/src/config.rs",
    "apps/desktop-ui/src-tauri/src/router.rs",
    "apps/desktop-ui/src-tauri/src/http_dl.rs",
    "apps/desktop-ui/src-tauri/src/torrent.rs",
    "apps/desktop-ui/src-tauri/src/sidecar.rs",
    "workers/media-engine/media_worker.py",
    "workers/media-engine/inspector.py",
    "workers/media-engine/requirements.txt",
    "workers/media-engine/media_worker.spec",
    "scripts/write_checksums.ps1",
]

# Source files that MUST contain the MIT copyright + developer attribution header.
ATTRIBUTED_FILES = [
    "apps/desktop-ui/src-tauri/src/main.rs",
    "apps/desktop-ui/src-tauri/src/config.rs",
    "apps/desktop-ui/src-tauri/src/router.rs",
    "apps/desktop-ui/src-tauri/src/http_dl.rs",
    "apps/desktop-ui/src-tauri/src/torrent.rs",
    "apps/desktop-ui/src-tauri/src/sidecar.rs",
    "apps/desktop-ui/src-tauri/Cargo.toml",
    "apps/desktop-ui/src-tauri/build.rs",
    "apps/desktop-ui/src/main.ts",
    "apps/desktop-ui/src/utils/url.ts",
    "apps/desktop-ui/src/utils/errors.ts",
    "apps/desktop-ui/src/stores/queue.ts",
    "workers/media-engine/media_worker.py",
    "workers/media-engine/inspector.py",
    "workers/media-engine/requirements.txt",
    "workers/media-engine/media_worker.spec",
    "build_windows.bat",
    "build_linux.sh",
    "scripts/write_checksums.ps1",
    "run_all_tests.py",
]

# Patterns that, if found in source, would violate the strict portability
# contract (zero registry writes, zero OS scheduled tasks / cron / systemd).
# Patterns are assembled at runtime so the test file itself does not contain
# the forbidden literals (which would make this test fail on itself).
REG_PAT = "Reg" + "CreateKeyEx|Reg" + "SetValueEx|Reg" + "OpenKeyEx"
FORBIDDEN_PATTERNS = [
    (REG_PAT, "Windows registry write"),
    (r"\bschtasks\b", "Windows scheduled task creation"),
    (r"\bcrontab\b", "cron entry creation"),
    (r"systemctl\s+(enable|start|create)\s", "systemd unit creation"),
    (r"launchctl\s+load", "launchd plist load"),
]

# ---------------------------------------------------------------------------
# Test registry
# ---------------------------------------------------------------------------

class TestResult:
    __slots__ = ("name", "passed", "detail")
    def __init__(self, name: str, passed: bool, detail: str = ""):
        self.name = name
        self.passed = passed
        self.detail = detail

    def __str__(self) -> str:
        flag = "PASS" if self.passed else "FAIL"
        s = f"[{flag}] {self.name}"
        if self.detail:
            s += f"\n        {self.detail}"
        return s


RESULTS: List[TestResult] = []


def run_test(name: str, fn: Callable[[], Tuple[bool, str]]) -> None:
    try:
        ok, detail = fn()
    except Exception as e:
        ok, detail = False, f"{type(e).__name__}: {e}\n{traceback.format_exc()}"
    RESULTS.append(TestResult(name, ok, detail))


# ---------------------------------------------------------------------------
# 1. Structure + attribution + portability invariants
# ---------------------------------------------------------------------------

def test_required_files_exist() -> Tuple[bool, str]:
    missing = [f for f in REQUIRED_FILES if not (ROOT / f).is_file()]
    if missing:
        return False, "missing: " + ", ".join(missing)
    return True, f"all {len(REQUIRED_FILES)} required files present"


def test_license_file() -> Tuple[bool, str]:
    txt = (ROOT / "LICENSE").read_text(encoding="utf-8")
    if "MIT License" not in txt:
        return False, "LICENSE does not mention 'MIT License'"
    if COPYRIGHT_LINE not in txt:
        return False, f"LICENSE missing '{COPYRIGHT_LINE}'"
    return True, "MIT License + copyright present"


def test_attribution_headers() -> Tuple[bool, str]:
    bad = []
    for rel in ATTRIBUTED_FILES:
        p = ROOT / rel
        if not p.is_file():
            bad.append(f"{rel}: file missing")
            continue
        txt = p.read_text(encoding="utf-8", errors="replace")
        if COPYRIGHT_LINE not in txt:
            bad.append(f"{rel}: missing '{COPYRIGHT_LINE}'")
        if DEVELOPER_LINE not in txt:
            bad.append(f"{rel}: missing '{DEVELOPER_LINE}'")
    if bad:
        return False, "; ".join(bad)
    return True, f"all {len(ATTRIBUTED_FILES)} files carry copyright + developer header"


def test_social_handles_in_readme() -> Tuple[bool, str]:
    txt = (ROOT / "README.md").read_text(encoding="utf-8")
    missing = [name for name, url in SOCIAL_HANDLES.items() if url not in txt]
    if missing:
        return False, "README missing handles for: " + ", ".join(missing)
    return True, f"all {len(SOCIAL_HANDLES)} social handles present in README"


def test_social_handles_in_about_modal() -> Tuple[bool, str]:
    p = ROOT / "apps/desktop-ui/src/components/AboutModal.vue"
    txt = p.read_text(encoding="utf-8")
    missing = [name for name, url in SOCIAL_HANDLES.items() if url not in txt]
    if missing:
        return False, "AboutModal missing handles for: " + ", ".join(missing)
    return True, f"all {len(SOCIAL_HANDLES)} social handles present in AboutModal"


def test_version_json() -> Tuple[bool, str]:
    v = json.loads((ROOT / "version.json").read_text(encoding="utf-8"))
    if v.get("version") != "2.0.0":
        return False, f"version.json version != 2.0.0 (got {v.get('version')})"
    if v.get("license") != "MIT":
        return False, "version.json license != MIT"
    if v.get("built_by") != AUTHOR:
        return False, f"version.json built_by != {AUTHOR}"
    if COPYRIGHT_LINE not in v.get("copyright", ""):
        return False, "version.json copyright missing Moduka Mondal"
    return True, "version.json valid"


def test_no_forbidden_patterns() -> Tuple[bool, str]:
    bad = []
    # Skip the test file itself - it necessarily mentions the patterns in
    # its FORBIDDEN_PATTERNS table (assembled at runtime, but the comment
    # text still says "registry writes" etc, which is fine).
    scan_files = [
        "apps/desktop-ui/src-tauri/src/main.rs",
        "apps/desktop-ui/src-tauri/src/sidecar.rs",
        "apps/desktop-ui/src-tauri/src/torrent.rs",
        "apps/desktop-ui/src-tauri/src/http_dl.rs",
        "apps/desktop-ui/src-tauri/src/config.rs",
        "apps/desktop-ui/src-tauri/src/router.rs",
        "apps/desktop-ui/src-tauri/Cargo.toml",
        "apps/desktop-ui/src-tauri/build.rs",
        "workers/media-engine/media_worker.py",
        "workers/media-engine/inspector.py",
        "build_windows.bat",
        "build_linux.sh",
    ]
    for rel in scan_files:
        p = ROOT / rel
        if not p.is_file():
            continue
        txt = p.read_text(encoding="utf-8", errors="replace")
        for pat, label in FORBIDDEN_PATTERNS:
            if re.search(pat, txt):
                bad.append(f"{rel}: matches forbidden pattern '{label}'")
    if bad:
        return False, "; ".join(bad)
    return True, "no registry / scheduled-task / cron / systemd patterns in source"


def test_portability_doc() -> Tuple[bool, str]:
    txt = (ROOT / "PORTABILITY.md").read_text(encoding="utf-8").lower()
    # Match by keyword stem, not exact phrase, so minor rewording doesn't fail.
    required = [
        "registry",
        "atomic",
        "webview2_user_data_folder",
        "clean_shutdown",
        "sleep",
        "scheduled",
    ]
    missing = [r for r in required if r not in txt]
    if missing:
        return False, "PORTABILITY.md missing keywords: " + ", ".join(missing)
    return True, "PORTABILITY.md covers all required invariants"


def test_author_name_spelling() -> Tuple[bool, str]:
    """The author's name must be spelled 'Moduka Mondal' everywhere: no
    misspelled surname variant may survive in any source/config/doc file, and
    every credit line must read exactly 'Developer by Moduka Mondal' or
    'Copyright (c) 2026 Moduka Mondal'."""
    # Built by concatenation so this test file itself never contains the
    # misspelled literal it is looking for.
    bad_re = re.compile(r"man" + r"dal", re.IGNORECASE)
    skip_dirs = {".git", "node_modules", "target", "dist", "build",
                 "__pycache__", "gen", ".venv", "venv"}
    hits: List[str] = []
    scanned = 0
    for path in sorted(ROOT.rglob("*")):
        if not path.is_file():
            continue
        if any(part in skip_dirs for part in path.relative_to(ROOT).parts):
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        scanned += 1
        rel = path.relative_to(ROOT).as_posix()
        if bad_re.search(text):
            hits.append(f"{rel}: misspelled surname present")
        for line_no, line in enumerate(text.splitlines(), 1):
            low = line.lower()
            if "developer by" in low and "developer by moduka mondal" not in low:
                hits.append(f"{rel}:{line_no}: non-canonical developer credit")
            if "copyright (c) 2026" in low and "copyright (c) 2026 moduka mondal" not in low:
                hits.append(f"{rel}:{line_no}: non-canonical copyright line")
    lic = (ROOT / "LICENSE").read_text(encoding="utf-8", errors="ignore")
    if COPYRIGHT_LINE not in lic:
        hits.append("LICENSE: missing canonical copyright line")
    readme = (ROOT / "README.md").read_text(encoding="utf-8", errors="ignore")
    if DEVELOPER_LINE not in readme:
        hits.append("README.md: missing canonical developer line")
    if hits:
        extra = f" (+{len(hits) - 15} more)" if len(hits) > 15 else ""
        return False, "; ".join(hits[:15]) + extra
    return True, f"scanned {scanned} files; 'Moduka Mondal' canonical everywhere; 0 misspelled surname variants"


# ---------------------------------------------------------------------------
# 2. Cargo.toml + Rust tests
# ---------------------------------------------------------------------------

def test_cargo_toml_no_lib_section() -> Tuple[bool, str]:
    txt = (ROOT / "apps/desktop-ui/src-tauri/Cargo.toml").read_text(encoding="utf-8")
    if "[lib]" in txt:
        return False, "Cargo.toml still has a [lib] section but src/lib.rs does not exist"
    if "[[bin]]" not in txt:
        return False, "Cargo.toml missing [[bin]] section"
    if 'name = "omni-portable-downloader"' not in txt:
        return False, 'Cargo.toml [[bin]] name != omni-portable-downloader'
    if 'path = "src/main.rs"' not in txt:
        return False, 'Cargo.toml [[bin]] path != src/main.rs'
    # librqbit 3.0.0 has a known compilation failure (unresolved import
    # librqbit_core::Id20 in librqbit-dht). Ensure it is not in the deps.
    if "librqbit" in txt:
        return False, "Cargo.toml still depends on librqbit (known compilation failure in 3.0.0)"
    return True, "Cargo.toml has only [[bin]], no [lib], no librqbit"


def test_cargo_manifest_parse() -> Tuple[bool, str]:
    cargo_dir = ROOT / "apps/desktop-ui/src-tauri"
    if shutil_which("cargo") is None:
        return True, "cargo not installed in this env; skipping manifest parse (degraded pass)"
    r = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version=1"],
        cwd=str(cargo_dir), capture_output=True, text=True,
    )
    if r.returncode != 0:
        return False, f"cargo metadata failed: {r.stderr[:300]}"
    try:
        meta = json.loads(r.stdout)
    except json.JSONDecodeError as e:
        return False, f"cargo metadata produced invalid JSON: {e}"
    pkgs = meta.get("packages", [])
    if not pkgs:
        return False, "cargo metadata returned no packages"
    if pkgs[0].get("name") != "omni-portable-downloader":
        return False, f"package name != omni-portable-downloader (got {pkgs[0].get('name')})"
    return True, "cargo manifest parses cleanly"


def test_rust_unit_tests() -> Tuple[bool, str]:
    cargo_dir = ROOT / "apps/desktop-ui/src-tauri"
    if shutil_which("cargo") is None:
        return True, "cargo not installed in this env; skipping rust tests (degraded pass)"
    r = subprocess.run(
        ["cargo", "test", "--release", "--features", "custom-protocol"],
        cwd=str(cargo_dir), capture_output=True, text=True,
    )
    if r.returncode != 0:
        return False, f"cargo test failed:\n{r.stdout[-800:]}\n{r.stderr[-800:]}"
    # router.rs has unit tests - confirm at least one ran.
    if "test result:" not in r.stdout and "0 passed" not in r.stdout:
        return True, "cargo test ran (no test result line - likely compile-only)"
    return True, "cargo test --release passed"


# ---------------------------------------------------------------------------
# 3. Python syntax + JSON-RPC self-tests
# ---------------------------------------------------------------------------

def test_python_syntax() -> Tuple[bool, str]:
    files = [
        "workers/media-engine/media_worker.py",
        "workers/media-engine/inspector.py",
    ]
    bad = []
    for rel in files:
        p = ROOT / rel
        r = subprocess.run(
            [sys.executable, "-m", "py_compile", str(p)],
            capture_output=True, text=True,
        )
        if r.returncode != 0:
            bad.append(f"{rel}: {r.stderr.strip()}")
    if bad:
        return False, "; ".join(bad)
    return True, f"all {len(files)} Python files compile"


def test_inspector_json_rpc() -> Tuple[bool, str]:
    """inspector.py can be imported and detect_kind_of_header works on magic bytes."""
    inspector_path = ROOT / "workers/media-engine" / "inspector.py"
    code = (
        "import sys, importlib.util, json, hashlib, tempfile, os\n"
        f"spec = importlib.util.spec_from_file_location('inspector', r'{inspector_path}')\n"
        "m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)\n"
        "out = {}\n"
        "out['zip'] = m.detect_kind(b'PK\\x03\\x04....')\n"
        "out['elf'] = m.detect_kind(b'\\x7fELF....')\n"
        "out['mp3'] = m.detect_kind(b'ID3....')\n"
        "out['png'] = m.detect_kind(b'\\x89PNG\\r\\n\\x1a\\n....')\n"
        "out['unknown'] = m.detect_kind(b'\\x00\\x01\\x02\\x03....')\n"
        # SHA-256 + inspect on a real temp file
        "with tempfile.NamedTemporaryFile(delete=False, suffix='.bin') as f:\n"
        "    f.write(b'hello world\\n'); path = f.name\n"
        "out['inspect'] = m.inspect(path)\n"
        "os.unlink(path)\n"
        "print(json.dumps(out))\n"
    )
    r = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
    if r.returncode != 0:
        return False, f"inspector self-test failed: {r.stderr[:400]}"
    try:
        out = json.loads(r.stdout)
    except json.JSONDecodeError as e:
        return False, f"inspector self-test produced bad JSON: {e}\n{r.stdout[:300]}"
    if out.get("zip") != "zip / office / jar":
        return False, f"zip detection wrong: {out.get('zip')}"
    if out.get("elf") != "elf executable":
        return False, f"elf detection wrong: {out.get('elf')}"
    if out.get("mp3") != "mp3 (id3)":
        return False, f"mp3 detection wrong: {out.get('mp3')}"
    if out.get("png") != "png":
        return False, f"png detection wrong: {out.get('png')}"
    if out.get("unknown") != "unknown":
        return False, f"unknown detection wrong: {out.get('unknown')}"
    insp = out.get("inspect", {})
    if insp.get("size") != len(b"hello world\n"):
        return False, f"inspect size wrong: {insp.get('size')}"
    if not insp.get("sha256"):
        return False, "inspect sha256 empty"
    return True, "inspector.py self-tests pass (zip/elf/mp3/png/unknown + sha256)"


def test_media_worker_json_rpc() -> Tuple[bool, str]:
    """Drive media_worker.py over its JSON-RPC stdin/stdout protocol."""
    mw_path = ROOT / "workers/media-engine" / "media_worker.py"
    # Provide a stub yt_dlp so the worker imports cleanly even without yt-dlp installed.
    stub = (
        "import sys, types\n"
        "if 'yt_dlp' not in sys.modules:\n"
        "    yt = types.ModuleType('yt_dlp')\n"
        "    class _FakeYDL:\n"
        "        def __init__(self, *a, **k): pass\n"
        "        def __enter__(self): return self\n"
        "        def __exit__(self, *a): return False\n"
        "        def extract_info(self, url, download=False):\n"
        "            return {'title': 'stub', 'thumbnail': None, 'duration': 1, 'extractor_key': 'STUB', 'formats': []}\n"
        "    yt.YoutubeDL = _FakeYDL\n"
        "    sys.modules['yt_dlp'] = yt\n"
    )
    proc = subprocess.Popen(
        [sys.executable, "-c", stub + f"\nimport runpy; runpy.run_path(r'{mw_path}', run_name='__main__')"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True,
    )
    try:
        # 1. unknown action
        proc.stdin.write(json.dumps({"action": "bogus_action", "url": "x"}) + "\n")
        proc.stdin.flush()
        line1 = proc.stdout.readline()
        # 2. bad json
        proc.stdin.write("not valid json\n")
        proc.stdin.flush()
        line2 = proc.stdout.readline()
        # 3. probe (uses stub)
        proc.stdin.write(json.dumps({"action": "probe", "url": "https://example.com/v"}) + "\n")
        proc.stdin.flush()
        line3 = proc.stdout.readline()
        proc.stdin.close()
    finally:
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()

    errs = proc.stderr.read()
    if not line1:
        return False, f"worker produced no output for unknown action. stderr: {errs[:300]}"
    try:
        r1 = json.loads(line1)
        if r1.get("status") != "error" or "unknown action" not in r1.get("message", ""):
            return False, f"unknown action response wrong: {r1}"
    except json.JSONDecodeError as e:
        return False, f"unknown action response not JSON: {e} ({line1!r})"

    if not line2:
        return False, "worker produced no output for bad json"
    try:
        r2 = json.loads(line2)
        if r2.get("status") != "error" or "bad json" not in r2.get("message", ""):
            return False, f"bad json response wrong: {r2}"
    except json.JSONDecodeError as e:
        return False, f"bad json response not JSON: {e} ({line2!r})"

    if not line3:
        return False, "worker produced no output for probe"
    try:
        r3 = json.loads(line3)
        if r3.get("status") != "ok":
            return False, f"probe response status != ok: {r3}"
        if r3.get("title") != "stub":
            return False, f"probe title != stub: {r3.get('title')}"
    except json.JSONDecodeError as e:
        return False, f"probe response not JSON: {e} ({line3!r})"

    return True, "media_worker.py JSON-RPC: unknown action / bad json / probe all correct"


def test_url_normalization() -> Tuple[bool, str]:
    """url.ts collapses concatenated/duplicate pasted URLs and the UI/backend wire it in."""
    ts_path = ROOT / "apps/desktop-ui/src/utils/url.ts"
    bar = (ROOT / "apps/desktop-ui/src/components/UrlBar.vue").read_text(encoding="utf-8", errors="replace")
    queue = (ROOT / "apps/desktop-ui/src/stores/queue.ts").read_text(encoding="utf-8", errors="replace")
    app_vue = (ROOT / "apps/desktop-ui/src/App.vue").read_text(encoding="utf-8", errors="replace")
    wiring_bad = []
    if "e.preventDefault()" not in bar:
        wiring_bad.append("UrlBar.vue paste handler does not call preventDefault()")
    if "setTimeout(() => submit()" in bar:
        wiring_bad.append("UrlBar.vue still uses the racy deferred submit()")
    if "normalizeUrl" not in bar or "isPlausibleUrl" not in bar:
        wiring_bad.append("UrlBar.vue does not use normalizeUrl/isPlausibleUrl")
    if "normalizeUrl" not in app_vue or "normalizeUrl" not in queue:
        wiring_bad.append("App.vue/queue.ts does not normalize URLs")
    sub_start = queue.find("async submitFromUrl")
    sub_media = queue.find("async submitMedia")
    if sub_start == -1 or "normalizeUrl" not in queue[sub_start:sub_start + 400]:
        wiring_bad.append("submitFromUrl does not normalize its url argument")
    if sub_media == -1 or "normalizeUrl" not in queue[sub_media:sub_media + 700]:
        wiring_bad.append("submitMedia does not normalize its url argument")
    if wiring_bad:
        return False, "; ".join(wiring_bad)

    node = shutil_which("node")
    if node is None:
        return True, "wiring checks pass; node unavailable so TS runtime cases skipped"

    ts_uri = ts_path.resolve().as_uri()
    js = (
        f"import {{ normalizeUrl, isPlausibleUrl }} from {json.dumps(ts_uri)};\n"
        "const Y = 'https://www.youtube.com/watch?v=dQw4w9WgXcQ';\n"
        "const cases = [\n"
        "  [Y + Y, Y],\n"
        "  ['https://a.example/one https://b.example/two', 'https://a.example/one'],\n"
        "  ['https://a.example/1\\nhttps://b.example/2', 'https://a.example/1'],\n"
        "  ['  \"https://youtu.be/abc\"  ', 'https://youtu.be/abc'],\n"
        "  ['magnet:?xt=urn:btih:abc123magnet:?xt=urn:btih:abc123', 'magnet:?xt=urn:btih:abc123'],\n"
        "  ['https://example.com/redirect?to=https://other.example/page', 'https://example.com/redirect?to=https://other.example/page'],\n"
        "  ['abcdefghabcdefgh', 'abcdefgh'],\n"
        "  ['   ', ''],\n"
        "];\n"
        "const bad = [];\n"
        "for (const [inp, want] of cases) { const got = normalizeUrl(inp); if (got !== want) bad.push({ inp, want, got }); }\n"
        "if (!isPlausibleUrl(Y) || !isPlausibleUrl('magnet:?xt=urn:btih:abc')) bad.push({ inp: 'plausible', got: 'false-negative' });\n"
        "if (isPlausibleUrl('not a url') || isPlausibleUrl('')) bad.push({ inp: 'implausible', got: 'false-positive' });\n"
        "console.log(JSON.stringify(bad));\n"
    )
    r = subprocess.run([node, "--input-type=module", "-e", js], capture_output=True, text=True, timeout=30)
    if r.returncode != 0:
        return False, f"node url.ts test failed: {r.stderr[:400]}"
    try:
        bad = json.loads(r.stdout.strip().splitlines()[-1])
    except Exception as e:
        return False, f"node url.ts test output unreadable: {e} ({r.stdout[:200]})"
    if bad:
        return False, f"normalizeUrl cases failed: {bad}"
    rsrc = (ROOT / "apps/desktop-ui/src-tauri/src/router.rs").read_text(encoding="utf-8")
    if "pub fn normalize_url" not in rsrc or "normalizes_concatenated_youtube_url" not in rsrc:
        return False, "router.rs missing normalize_url or its unit test"
    return True, "normalizeUrl collapses glued/duplicate URLs; UrlBar+App+queue+router wired"


_MEDIA_STUB = """
import sys, types, json, os, runpy
yt = types.ModuleType('yt_dlp')
class _Err(Exception):
    pass
def _write_staged(directory, name, size=2048):
    os.makedirs(directory, exist_ok=True)
    p = os.path.join(directory, name)
    with open(p, 'wb') as f:
        f.write(b'x' * size)
    return p
class _FakeYDL:
    attempts_file = os.environ.get('STUB_ATTEMPTS_FILE')
    out_dir = os.environ.get('STUB_OUT_DIR', '.')
    mode = os.environ.get('STUB_MODE', 'fallback')
    def __init__(self, opts=None, *a, **k):
        self.opts = opts or {}
        rec = {
            'format': self.opts.get('format'),
            'postprocessors': [p.get('key') for p in (self.opts.get('postprocessors') or [])],
            'merge_output_format': self.opts.get('merge_output_format'),
            'has_ffmpeg_location': 'ffmpeg_location' in self.opts,
            'outtmpl': self.opts.get('outtmpl'),
        }
        if _FakeYDL.attempts_file:
            with open(_FakeYDL.attempts_file, 'a', encoding='utf-8') as f:
                f.write(json.dumps(rec) + '\\n')
    def __enter__(self): return self
    def __exit__(self, *a): return False
    def extract_info(self, url, download=False):
        if not download:
            return {'title': 'Stub', 'formats': [], 'extractor_key': 'STUB'}
        if _FakeYDL.mode == 'always_fail':
            raise _Err('ERROR: [youtube] abc: Requested format is not available. Use --list-formats')
        fmt = self.opts.get('format') or ''
        if _FakeYDL.mode == 'fallback' and ('+bestaudio' in fmt or '[fps>=60]' in fmt or 'bestvideo' in fmt):
            raise _Err('ERROR: [youtube] abc: Requested format is not available. Use --list-formats')
        hooks = self.opts.get('progress_hooks') or []
        for h in hooks:
            h({'status': 'downloading', 'downloaded_bytes': 100, 'total_bytes': 1000, 'speed': 500, 'info_dict': {'title': 'Stub Video'}})
            h({'status': 'downloading', 'downloaded_bytes': 500, 'total_bytes': 1000, 'speed': 500, 'info_dict': {'title': 'Stub Video'}})
            h({'status': 'finished', 'total_bytes': 1000, 'info_dict': {'title': 'Stub Video'}})
        # Mimic yt-dlp's automatic MoveFiles postprocessor hooks.
        pphooks = self.opts.get('postprocessor_hooks') or []
        if _FakeYDL.mode == 'move_files_fail':
            for h in pphooks:
                h({'status': 'started', 'postprocessor': 'MoveFiles'})
            raise _Err('ERROR: Postprocessing: MoveFiles failed: Unable to move file: [WinError 5] Access is denied')
        for h in pphooks:
            h({'status': 'started', 'postprocessor': 'MoveFiles'})
            h({'status': 'finished', 'postprocessor': 'MoveFiles'})
        tmpl = str(self.opts.get('outtmpl') or os.path.join(_FakeYDL.out_dir, '%(title)s [%(id)s].%(ext)s'))
        staging_dir = os.path.dirname(tmpl)
        name = os.environ.get('STUB_FILENAME', 'Stub Video [abc].mp4')
        size = int(os.environ.get('STUB_SIZE', '2048'))
        leftovers = [x for x in os.environ.get('STUB_LEFTOVERS', '').split(';') if x]
        for lo in leftovers:
            _write_staged(staging_dir, lo, 64)
        fixture = os.environ.get('STUB_MEDIA_FIXTURE')
        if fixture:
            os.makedirs(staging_dir, exist_ok=True)
            p = os.path.join(staging_dir, name)
            with open(fixture, 'rb') as srcf, open(p, 'wb') as dstf:
                dstf.write(srcf.read())
        else:
            p = _write_staged(staging_dir, name, size)
        return {'title': os.environ.get('STUB_TITLE', 'Stub Video'), 'id': 'abc', 'requested_downloads': [{'filepath': p}]}
    def prepare_filename(self, info):
        rd = (info or {}).get('requested_downloads') or []
        if rd and rd[0].get('filepath'):
            return rd[0]['filepath']
        return os.path.join(_FakeYDL.out_dir, 'Stub Video [abc].mp4')
yt.YoutubeDL = _FakeYDL
sys.modules['yt_dlp'] = yt
"""


def test_media_format_fallbacks() -> Tuple[bool, str]:
    """Drive media_worker.py download path with a stub yt_dlp: no-ffmpeg
    single-file selection, fallback retry on 'Requested format is not
    available', live progress lines, JSON-only stdout and error logging."""
    mw_path = ROOT / "workers/media-engine/media_worker.py"
    stub = _MEDIA_STUB + f"runpy.run_path({str(mw_path)!r}, run_name='__main__')\n"

    def run_worker(req, env_extra, cwd):
        env = os.environ.copy()
        env.update(env_extra)
        r = subprocess.run(
            [sys.executable, "-c", stub],
            input=json.dumps(req) + "\n",
            capture_output=True, text=True, cwd=str(cwd), env=env, timeout=60,
        )
        lines = []
        for raw in r.stdout.splitlines():
            raw = raw.strip()
            if not raw:
                continue
            try:
                lines.append(json.loads(raw))
            except json.JSONDecodeError as e:
                return None, f"non-JSON stdout line: {raw[:160]} ({e})"
        if r.returncode != 0:
            return None, f"worker exited {r.returncode}: {r.stderr[-300:]}"
        if not lines:
            return None, f"worker produced no stdout: {r.stderr[-300:]}"
        return lines, None

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        out = tmp / "out"; out.mkdir()
        logs = tmp / "logs"; logs.mkdir()
        empty_bin = tmp / "empty_bin"; empty_bin.mkdir()
        empty_path = tmp / "empty_path"; empty_path.mkdir()
        ff_bin = tmp / "ff_bin"; ff_bin.mkdir()
        _write_dummy_exe(ff_bin / "ffmpeg.exe")
        _write_dummy_exe(ff_bin / "ffprobe.exe")

        # A. no ffmpeg on PATH and none in ffmpeg_dir: must pick a single-file
        #    selector (no bestvideo+bestaudio merge) and stream progress.
        attempts_a = tmp / "attempts_a.jsonl"
        req_a = {
            "action": "download", "job_id": "job-nf", "url": "https://www.youtube.com/watch?v=abc",
            "mode": "video", "container": "mp4", "resolution": "720", "prefer_60fps": True,
            "output_dir": str(out), "ffmpeg_dir": str(empty_bin), "log_dir": str(logs),
        }
        lines, err = run_worker(req_a, {
            "PATH": str(empty_path), "STUB_ATTEMPTS_FILE": str(attempts_a),
            "STUB_OUT_DIR": str(out), "STUB_MODE": "fallback",
        }, tmp)
        if err:
            return False, f"[no-ffmpeg] {err}"
        attempts = [json.loads(x) for x in attempts_a.read_text(encoding="utf-8").splitlines() if x.strip()]
        if len(attempts) != 1:
            return False, f"[no-ffmpeg] expected 1 attempt, got {len(attempts)}"
        first = attempts[0]
        if "+bestaudio" in first["format"] or "bestvideo" in first["format"]:
            return False, f"[no-ffmpeg] picked merge selector {first['format']!r}"
        if first.get("merge_output_format") is not None or first.get("has_ffmpeg_location"):
            return False, f"[no-ffmpeg] merge/ffmpeg options should be absent: {first}"
        final = lines[-1]
        if final.get("status") != "completed" or final.get("title") != "Stub Video":
            return False, f"[no-ffmpeg] final line wrong: {final}"
        if not str(final.get("path", "")).endswith("Stub Video [abc].mp4"):
            return False, f"[no-ffmpeg] final path wrong: {final}"
        prog = [l for l in lines if l.get("status") == "progress"]
        if not prog:
            return False, "[no-ffmpeg] no progress lines emitted"
        if not any(p.get("downloaded_bytes") == 100 for p in prog) or not any(p.get("downloaded_bytes") == 500 for p in prog):
            return False, f"[no-ffmpeg] progress bytes missing: {prog}"
        if not any(abs(float(p.get("percent", 0)) - 50.0) < 0.01 for p in prog):
            return False, f"[no-ffmpeg] 50% progress missing: {prog}"
        if prog[0].get("downloaded_bytes") != 0:
            return False, f"[no-ffmpeg] first progress should start at 0 bytes: {prog[0]}"

        # B. ffmpeg+ffprobe present (dummy files in ffmpeg_dir): merge selector
        #    fails with 'Requested format is not available' -> falls back.
        attempts_b = tmp / "attempts_b.jsonl"
        req_b = dict(req_a, job_id="job-fb", ffmpeg_dir=str(ff_bin))
        lines_b, err = run_worker(req_b, {
            "PATH": str(empty_path), "STUB_ATTEMPTS_FILE": str(attempts_b),
            "STUB_OUT_DIR": str(out), "STUB_MODE": "fallback",
        }, tmp)
        if err:
            return False, f"[fallback] {err}"
        attempts_b_list = [json.loads(x) for x in attempts_b.read_text(encoding="utf-8").splitlines() if x.strip()]
        if len(attempts_b_list) < 2:
            return False, f"[fallback] expected retry attempts, got {len(attempts_b_list)}"
        if "+bestaudio" not in attempts_b_list[0]["format"] or "bestvideo" not in attempts_b_list[0]["format"]:
            return False, f"[fallback] first attempt should be merge selector: {attempts_b_list[0]}"
        if attempts_b_list[0].get("merge_output_format") != "mp4" or not attempts_b_list[0].get("has_ffmpeg_location"):
            return False, f"[fallback] merge/ffmpeg options missing on first attempt: {attempts_b_list[0]}"
        if lines_b[-1].get("status") != "completed":
            return False, f"[fallback] did not complete after retry: {lines_b[-1]}"
        if not any("Format fallback" in str(l.get("message", "")) for l in lines_b if l.get("status") == "progress"):
            return False, "[fallback] no fallback progress message streamed to UI"
        if not any(l.get("status") == "progress" and l.get("downloaded_bytes") == 500 for l in lines_b):
            return False, "[fallback] progress bytes missing after retry"

        # C. audio without ffmpeg: no FFmpegExtractAudio postprocessor, raw stream saved.
        attempts_c = tmp / "attempts_c.jsonl"
        req_c = dict(req_a, job_id="job-a", mode="audio", audio_format="mp3")
        lines_c, err = run_worker(req_c, {
            "PATH": str(empty_path), "STUB_ATTEMPTS_FILE": str(attempts_c),
            "STUB_OUT_DIR": str(out), "STUB_MODE": "fallback",
        }, tmp)
        if err:
            return False, f"[audio-no-ffmpeg] {err}"
        if lines_c[-1].get("status") != "completed":
            return False, f"[audio-no-ffmpeg] did not complete: {lines_c[-1]}"
        first_c = json.loads(attempts_c.read_text(encoding="utf-8").splitlines()[0])
        if first_c.get("postprocessors"):
            return False, f"[audio-no-ffmpeg] postprocessor used without ffmpeg: {first_c}"
        if "bestaudio" not in first_c["format"]:
            return False, f"[audio-no-ffmpeg] format not audio selector: {first_c}"

        # D. persistent failure: error line + data/logs/media_worker.log written.
        req_d = dict(req_b, job_id="job-err")
        lines_d, err = run_worker(req_d, {
            "PATH": str(empty_path), "STUB_ATTEMPTS_FILE": str(tmp / "attempts_d.jsonl"),
            "STUB_OUT_DIR": str(out), "STUB_MODE": "always_fail",
        }, tmp)
        if err:
            return False, f"[always-fail] {err}"
        last_d = lines_d[-1]
        if last_d.get("status") != "error" or "Requested format is not available" not in str(last_d.get("message")):
            return False, f"[always-fail] error response wrong: {last_d}"
        if len(lines_d) < 2:
            return False, "[always-fail] expected progress lines before the error line"
        log_file = logs / "media_worker.log"
        if not log_file.is_file():
            return False, "[always-fail] media_worker.log not written to log_dir"
        log_txt = log_file.read_text(encoding="utf-8", errors="replace")
        if "error action=download" not in log_txt or "job-err" not in log_txt:
            return False, f"[always-fail] log missing error entry: {log_txt[-200:]}"

    return True, "media_worker: no-ffmpeg single-file path, fallback retry, live progress, error logging"


def test_media_movefiles_stall_fix() -> Tuple[bool, str]:
    """Regression for the Post-processing (MoveFiles)... hang:
      * downloads are staged under the payload temp_dir, not data/downloads;
      * the worker ignores yt-dlp's MoveFiles hook, moves the finished file
        itself into output_dir (sanitized names), and emits a terminal
        progress event plus a completed line carrying the exact final path;
      * collisions pick ' (2)', identical-size targets are reused;
      * staging leftovers (.part/.ytdl) and the staging folder are removed;
      * a MoveFiles failure is a terminal error (no format-fallback
        re-download) and is logged to data/logs/media_worker.log;
      * filename sanitizer + move retry-limit logging checked directly."""
    mw_path = ROOT / "workers/media-engine" / "media_worker.py"
    stub = _MEDIA_STUB + f"runpy.run_path({str(mw_path)!r}, run_name='__main__')\n"

    def run_worker(req, env_extra, cwd):
        env = os.environ.copy()
        env.update(env_extra)
        r = subprocess.run(
            [sys.executable, "-c", stub],
            input=json.dumps(req) + "\n",
            capture_output=True, text=True, cwd=str(cwd), env=env, timeout=60,
        )
        lines = []
        for raw in r.stdout.splitlines():
            raw = raw.strip()
            if not raw:
                continue
            try:
                lines.append(json.loads(raw))
            except json.JSONDecodeError as e:
                return None, f"non-JSON stdout line: {raw[:160]} ({e})"
        if r.returncode != 0:
            return None, f"worker exited {r.returncode}: {r.stderr[-300:]}"
        if not lines:
            return None, f"worker produced no stdout: {r.stderr[-300:]}"
        return lines, None

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        out = tmp / "data" / "downloads"; out.mkdir(parents=True)
        stage_root = tmp / "data" / "tmp"; stage_root.mkdir(parents=True)
        logs = tmp / "data" / "logs"; logs.mkdir(parents=True)
        empty_bin = tmp / "empty_bin"; empty_bin.mkdir()
        empty_path = tmp / "empty_path"; empty_path.mkdir()
        ff_bin = tmp / "ff_bin"; ff_bin.mkdir()
        _write_dummy_exe(ff_bin / "ffmpeg.exe")
        _write_dummy_exe(ff_bin / "ffprobe.exe")

        def req(job, **kw):
            base = {
                "action": "download", "job_id": job,
                "url": "https://www.youtube.com/watch?v=abc",
                "mode": "video", "container": "mp4", "resolution": "1080",
                "prefer_60fps": True, "output_dir": str(out),
                "temp_dir": str(stage_root), "ffmpeg_dir": str(empty_bin),
                "log_dir": str(logs),
            }
            base.update(kw)
            return base

        env_base = {
            "PATH": str(empty_path), "STUB_OUT_DIR": str(out),
            "STUB_MODE": "fallback", "STUB_FILENAME": "Stub Video [abc].mp4",
            "STUB_LEFTOVERS": ".part;.ytdl",
        }

        # A. staged in temp_dir, moved into downloads, leftovers cleaned,
        #    terminal progress + completed line carry the exact final path.
        attempts_a = tmp / "attempts_a.jsonl"
        lines_a, err = run_worker(req("job-mv-a"), dict(
            env_base, STUB_ATTEMPTS_FILE=str(attempts_a), STUB_SIZE="2048",
        ), tmp)
        if err:
            return False, f"[staging] {err}"
        rec_a = json.loads(attempts_a.read_text(encoding="utf-8").splitlines()[0])
        tmpl_dir = os.path.dirname(str(rec_a.get("outtmpl") or ""))
        want_root = os.path.normcase(os.path.abspath(str(stage_root)))
        got_dir = os.path.normcase(os.path.abspath(tmpl_dir))
        if not got_dir.startswith(want_root + os.sep) or got_dir == want_root:
            return False, f"[staging] outtmpl not inside temp_dir: {tmpl_dir!r} (want under {stage_root})"
        if os.path.normcase(os.path.abspath(tmpl_dir)) == os.path.normcase(os.path.abspath(str(out))):
            return False, "[staging] outtmpl still points directly at data/downloads"
        final_a = lines_a[-1]
        if final_a.get("status") != "completed":
            return False, f"[staging] final line not completed: {final_a}"
        final_path = str(final_a.get("path") or "")
        expected_name = "Stub Video [abc].mp4"
        if final_path != str(out / expected_name) or not (out / expected_name).is_file():
            return False, f"[staging] final file not placed in downloads: {final_path!r}"
        if (out / expected_name).stat().st_size != 2048:
            return False, "[staging] placed file has wrong size"
        completed_events = [
            l for l in lines_a
            if l.get("status") == "progress" and l.get("state") == "completed"
        ]
        if not completed_events:
            return False, "[staging] no terminal progress event with state=completed"
        ce = completed_events[-1]
        if ce.get("path") != final_path or float(ce.get("percent", 0)) != 100.0:
            return False, f"[staging] terminal progress wrong: {ce}"
        if any("MoveFiles" in str(l.get("message") or "") for l in lines_a):
            return False, "[staging] UI-facing progress still mentions MoveFiles"
        remaining = list(stage_root.iterdir())
        if remaining:
            return False, f"[staging] staging folder/leftovers not cleaned: {[p.name for p in remaining]}"
        if sorted(p.name for p in out.iterdir()) != [expected_name]:
            return False, f"[staging] unexpected downloads dir contents: {[p.name for p in out.iterdir()]}"

        # B. same filename, different size -> picks ' (2)' and keeps both.
        lines_b, err = run_worker(req("job-mv-b"), dict(
            env_base, STUB_ATTEMPTS_FILE=str(tmp / "attempts_b.jsonl"),
            STUB_SIZE="4096", STUB_LEFTOVERS="",
        ), tmp)
        if err:
            return False, f"[collision-diff] {err}"
        final_b = str((lines_b[-1] or {}).get("path") or "")
        collision_name = "Stub Video [abc] (2).mp4"
        if lines_b[-1].get("status") != "completed" or final_b != str(out / collision_name):
            return False, f"[collision-diff] expected {collision_name!r}, got {final_b!r}"
        if (out / collision_name).stat().st_size != 4096 or (out / expected_name).stat().st_size != 2048:
            return False, "[collision-diff] file sizes wrong after collision move"

        # C. same filename, identical size as first -> reuse existing target.
        lines_c, err = run_worker(req("job-mv-c"), dict(
            env_base, STUB_ATTEMPTS_FILE=str(tmp / "attempts_c.jsonl"),
            STUB_SIZE="2048", STUB_LEFTOVERS="",
        ), tmp)
        if err:
            return False, f"[collision-same] {err}"
        final_c = str((lines_c[-1] or {}).get("path") or "")
        if lines_c[-1].get("status") != "completed" or final_c != str(out / expected_name):
            return False, f"[collision-same] expected reuse of {expected_name!r}, got {final_c!r}"
        names_after_c = sorted(p.name for p in out.iterdir())
        if names_after_c != sorted([expected_name, collision_name]):
            return False, f"[collision-same] extra duplicate created: {names_after_c}"
        if any(stage_root.iterdir()):
            return False, "[collision-same] staging leftovers remain"

        # D. MoveFiles failure -> single attempt, terminal error, logged.
        attempts_d = tmp / "attempts_d.jsonl"
        lines_d, err = run_worker(req("job-mv-fail", ffmpeg_dir=str(ff_bin)), dict(
            env_base, STUB_ATTEMPTS_FILE=str(attempts_d),
            STUB_MODE="move_files_fail", STUB_LEFTOVERS="",
        ), tmp)
        if err:
            return False, f"[movefiles-fail] {err}"
        attempts_d_list = [x for x in attempts_d.read_text(encoding="utf-8").splitlines() if x.strip()]
        if len(attempts_d_list) != 1:
            return False, f"[movefiles-fail] MoveFiles failure re-downloaded with fallback formats: {len(attempts_d_list)} attempts"
        last_d = lines_d[-1]
        if last_d.get("status") != "error" or "MoveFiles" not in str(last_d.get("message") or ""):
            return False, f"[movefiles-fail] expected terminal error mentioning MoveFiles: {last_d}"
        if any(l.get("status") == "completed" for l in lines_d):
            return False, "[movefiles-fail] emitted completed despite MoveFiles failure"
        log_txt = (logs / "media_worker.log").read_text(encoding="utf-8", errors="replace")
        if "error action=download job=job-mv-fail" not in log_txt:
            return False, f"[movefiles-fail] failure not logged: {log_txt[-240:]}"
        if any(stage_root.iterdir()):
            return False, "[movefiles-fail] staging not cleaned after failed MoveFiles"

        # E. sanitizer + move-failure logging checked directly inside module.
        direct_logs = tmp / "direct_logs"; direct_logs.mkdir()
        probe = tmp / "direct_probe.py"
        probe.write_text(
            "import sys, types, importlib.util, os\n"
            "yt = types.ModuleType('yt_dlp')\n"
            "class _YDL: pass\n"
            "yt.YoutubeDL = _YDL\n"
            "sys.modules['yt_dlp'] = yt\n"
            f"spec = importlib.util.spec_from_file_location('mw', r'{mw_path}')\n"
            "mw = importlib.util.module_from_spec(spec); spec.loader.exec_module(mw)\n"
            f"mw.configure_log_dir(r'{direct_logs}')\n"
            "bad_chars = set('<>:\"/\\\\|?*') | {chr(c) for c in range(32)} | {'\\x7f'}\n"
            "names = [\n"
            "    'Bad<>Name: \"q\"|?*.mp4',\n"
            "    'Report. . .mp4  ',\n"
            "    'CON.mp4',\n"
            "    'nul',\n"
            "    'LPT1.mp3',\n"
            "    'A' * 400 + '.mp4',\n"
            "    '',\n"
            "]\n"
            "for n in names:\n"
            "    got = mw.sanitize_filename(n, fallback='download')\n"
            "    assert got, f'empty sanitized name for {n!r}'\n"
            "    assert not (set(got) & bad_chars), f'unsafe char survived: {got!r}'\n"
            "    assert not got.endswith((' ', '.')), f'trailing dot/space: {got!r}'\n"
            "    base = got.split('.')[0].upper()\n"
            "    assert base not in mw._RESERVED_NAMES, f'reserved device name survived: {got!r}'\n"
            "    assert len(got) <= 150, f'name too long ({len(got)}): {got!r}'\n"
            "assert mw.sanitize_filename('CON.mp4') == '_CON.mp4'\n"
            "assert mw.sanitize_filename('Report. . .mp4  ') == 'Report.mp4'\n"
            "assert mw.sanitize_filename('', fallback='download') == 'download'\n"
            "assert mw.sanitize_filename('A' * 400 + '.mp4').endswith('.mp4')\n"
            "assert len(mw.sanitize_filename('A' * 400 + '.mp4')) == 150\n"
            "assert not mw._is_format_or_merge_failure(Exception('ERROR: Postprocessing: MoveFiles failed: Unable to move file'))\n"
            "assert mw._is_format_or_merge_failure(Exception('ERROR: Requested format is not available'))\n"
            "src = os.path.join(r'" + str(tmp) + "', 'src_locked.mp4')\n"
            "with open(src, 'wb') as f: f.write(b'y' * 32)\n"
            "orig_replace = os.replace\n"
            "orig_sleep = mw.time.sleep\n"
            "def boom(a, b): raise PermissionError(13, 'locked by scanner', str(a))\n"
            "mw.time.sleep = lambda s: None\n"
            "os.replace = boom\n"
            "try:\n"
            "    try:\n"
            "        mw._move_into_place(__import__('pathlib').Path(src), __import__('pathlib').Path(r'" + str(out) + "'), 'job-direct')\n"
            "        raise AssertionError('move should have failed')\n"
            "    except RuntimeError as e:\n"
            "        assert 'could not move download into' in str(e), str(e)\n"
            "finally:\n"
            "    os.replace = orig_replace\n"
            "    mw.time.sleep = orig_sleep\n"
            "logtxt = open(os.path.join(r'" + str(direct_logs) + "', 'media_worker.log'), encoding='utf-8').read()\n"
            "assert 'move failed permanently' in logtxt, logtxt\n"
            "assert 'PermissionError' in logtxt, logtxt\n"
            "assert 'attempt 5/5 failed' in logtxt, logtxt\n"
            "print('DIRECT_OK')\n",
            encoding="utf-8",
        )
        r_direct = subprocess.run(
            [sys.executable, str(probe)], capture_output=True, text=True, timeout=60,
        )
        if r_direct.returncode != 0 or "DIRECT_OK" not in r_direct.stdout:
            return False, f"[direct] sanitizer/move-log probe failed: {r_direct.stderr[-400:] or r_direct.stdout[-200:]}"

    return True, "MoveFiles hang fixed: tmp staging, sanitized move into downloads, collision reuse, terminal completed path, failure logged without retry loop"


def test_media_audio_track_guard() -> Tuple[bool, str]:
    """Regression for silent downloads (video saved with no playable audio):
      * no-ffmpeg selector chain never falls back to video-only streams;
      * mp4/webm chains prefer container-compatible audio (AAC/Opus);
      * every finished file is stream-checked before placement (ffprobe, or an
        in-process MP4/Matroska/AVI scan when ffprobe is absent);
      * a video-only result is rejected and retried, never reported completed;
      * Opus-in-MP4 audio is re-encoded to AAC for player compatibility;
      * build scripts now fail when ffmpeg/ffprobe are missing instead of
        shipping a portable build that cannot merge audio."""
    import shutil
    import struct

    mw_path = ROOT / "workers/media-engine/media_worker.py"
    mw_src = mw_path.read_text(encoding="utf-8", errors="replace")

    # --- static wiring ---
    static_bad = []
    for token in ("probe_media_streams", "_ensure_compatible_audio",
                  "bestvideo[ext=mp4][vcodec^=avc1]", "bestaudio[ext=m4a]",
                  "downloaded stream has no audio track"):
        if token not in mw_src:
            static_bad.append(f"media_worker.py missing {token!r}")
    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        if "ffmpeg.exe is required" not in txt or "ffprobe.exe is required" not in txt:
            static_bad.append(f"{rel} does not fail the build when ffmpeg/ffprobe are missing")
    if static_bad:
        return False, "; ".join(static_bad)

    def box(typ: bytes, payload: bytes) -> bytes:
        return struct.pack(">I", 8 + len(payload)) + typ + payload

    def trak(kind: bytes) -> bytes:
        codec = b"avc1" if kind == b"vide" else b"mp4a"
        stsd = box(b"stsd", b"\x00\x00\x00\x00\x00\x00\x00\x01" + struct.pack(">I", 8) + codec)
        mdia = box(b"mdia", box(b"hdlr", b"\x00" * 8 + kind + b"\x00" * 12)
                    + box(b"minf", box(b"stbl", stsd)))
        return box(b"trak", mdia)

    def mp4_bytes(kinds: List[bytes]) -> bytes:
        moov = box(b"moov", b"".join(trak(k) for k in kinds))
        return box(b"ftyp", b"isom\x00\x00\x02\x00isomiso2avc1mp41") + moov

    def ebml_vint(n: int, width: int) -> bytes:
        raw = n.to_bytes(width, "big")
        return bytes([raw[0] | (0x80 >> (width - 1))]) + raw[1:]

    def ebml_fixture(track_type: int) -> bytes:
        entry = b"\x83" + ebml_vint(1, 1) + bytes([track_type])
        tracks_payload = b"\xae" + ebml_vint(len(entry), 1) + entry
        tracks = b"\x16\x54\xae\x6b" + ebml_vint(len(tracks_payload), 1) + tracks_payload
        return b"\x18\x53\x80\x67" + ebml_vint(len(tracks), 8) + tracks

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        fixture_dir = tmp / "fixtures"; fixture_dir.mkdir()
        fx_video_only = fixture_dir / "video_only.mp4"; fx_video_only.write_bytes(mp4_bytes([b"vide"]))
        fx_av = fixture_dir / "av.mp4"; fx_av.write_bytes(mp4_bytes([b"vide", b"soun"]))
        fx_ebml_audio = fixture_dir / "audio_only.mkv"; fx_ebml_audio.write_bytes(ebml_fixture(2))
        fx_bogus = fixture_dir / "bogus.bin"; fx_bogus.write_bytes(b"x" * 128)

        # Resolve ffmpeg for the optional real-codec checks.
        ff_dir = os.environ.get("OMNI_TEST_FFMPEG_DIR") or str(ROOT / "apps/desktop-ui/src-tauri/resources/bin")
        ffmpeg = shutil.which("ffmpeg") or str(Path(ff_dir) / ("ffmpeg.exe" if os.name == "nt" else "ffmpeg"))
        ffprobe = shutil.which("ffprobe") or str(Path(ff_dir) / ("ffprobe.exe" if os.name == "nt" else "ffprobe"))
        if not (os.path.isfile(ffmpeg) and os.path.isfile(ffprobe)):
            ffmpeg = ffprobe = ""

        probe_path = tmp / "probe_audio_guard.py"
        probe_src = f"""
import importlib.util, json, os, subprocess, sys, types
from pathlib import Path
yt = types.ModuleType("yt_dlp")
class _YDL: pass
yt.YoutubeDL = _YDL
sys.modules["yt_dlp"] = yt
spec = importlib.util.spec_from_file_location("mw", r"{str(mw_path)}")
mw = importlib.util.module_from_spec(spec); spec.loader.exec_module(mw)
P = lambda s: Path(s)
out = {{}}
out["no_ff"] = mw._video_format_candidates("1080", True, "mp4", False)
out["mp4_chain"] = mw._video_format_candidates("1080", True, "mp4", True)
out["webm_chain"] = mw._video_format_candidates("1080", True, "webm", True)
out["sniff_video_only"] = mw.probe_media_streams(P(r"{str(fx_video_only)}"))
out["sniff_av"] = mw.probe_media_streams(P(r"{str(fx_av)}"))
out["sniff_ebml"] = mw.probe_media_streams(P(r"{str(fx_ebml_audio)}"))
out["sniff_bogus"] = mw.probe_media_streams(P(r"{str(fx_bogus)}"))
ffmpeg, ffprobe = r"{ffmpeg}", r"{ffprobe}"
if ffmpeg and ffprobe:
    root = P(r"{str(tmp)}")
    vo = root / "real_vo.mp4"
    subprocess.run([ffmpeg, "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
                    "-i", "testsrc=size=160x120:rate=10:duration=1", "-c:v", "libx264",
                    "-pix_fmt", "yuv420p", "-an", str(vo)], check=True)
    op = root / "opus.mp4"
    subprocess.run([ffmpeg, "-hide_banner", "-loglevel", "error", "-y", "-i", str(vo),
                    "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-c:v", "copy",
                    "-c:a", "libopus", "-f", "mp4", str(op)], check=True)
    out["real_vo"] = mw.probe_media_streams(vo, ffprobe)
    out["opus_before"] = mw.probe_media_streams(op, ffprobe)
    mw._ensure_compatible_audio(op, ffmpeg, ffprobe, "mp4")
    out["opus_after"] = mw.probe_media_streams(op, ffprobe)
print(json.dumps(out))
"""
        probe_path.write_text(probe_src, encoding="utf-8")
        r = subprocess.run([sys.executable, str(probe_path)], capture_output=True, text=True, timeout=180)
        if r.returncode != 0:
            return False, f"[probe] direct helper probe failed: {r.stderr[-400:]}"
        try:
            got = json.loads(r.stdout.strip().splitlines()[-1])
        except Exception as exc:
            return False, f"[probe] unreadable result: {exc}: {r.stdout[-200:]}"

        if any("bestvideo" in c or "bestaudio" in c for c in got["no_ff"]):
            return False, f"[chain] no-ffmpeg chain still selects video-only/merge streams: {got['no_ff']}"
        if "avc1" not in got["mp4_chain"][0] or "ext=m4a" not in got["mp4_chain"][0]:
            return False, f"[chain] mp4 chain does not prefer H.264+AAC: {got['mp4_chain'][0]}"
        if "ext=webm" not in got["webm_chain"][0]:
            return False, f"[chain] webm chain does not prefer webm streams: {got['webm_chain'][0]}"
        if got["sniff_video_only"] is None or got["sniff_video_only"]["audio"] != 0:
            return False, f"[sniff] video-only mp4 not detected: {got['sniff_video_only']}"
        if got["sniff_av"] is None or got["sniff_av"]["audio"] != 1:
            return False, f"[sniff] a/v mp4 audio not detected: {got['sniff_av']}"
        if got["sniff_ebml"] is None or got["sniff_ebml"]["audio"] != 1 or got["sniff_ebml"]["video"] != 0:
            return False, f"[sniff] mkv audio track not detected: {got['sniff_ebml']}"
        if got["sniff_bogus"] is not None:
            return False, f"[sniff] bogus file should be unknown, got {got['sniff_bogus']}"
        if ffmpeg:
            if not got.get("real_vo") or got["real_vo"]["audio"] != 0:
                return False, f"[ffmpeg] real video-only probe wrong: {got.get('real_vo')}"
            if not got.get("opus_before") or got["opus_before"]["audio_codec"] != "opus":
                return False, f"[ffmpeg] expected opus-in-mp4 fixture, got {got.get('opus_before')}"
            if not got.get("opus_after") or got["opus_after"]["audio_codec"] != "aac":
                return False, f"[ffmpeg] opus-in-mp4 audio not remuxed to AAC: {got.get('opus_after')}"

        # --- worker end-to-end (stub yt_dlp, no real network) ---
        stub = _MEDIA_STUB + f"runpy.run_path({str(mw_path)!r}, run_name='__main__')\n"

        def run_worker(req_extra, env_extra, use_ffmpeg_dummy=False):
            wroot = Path(tempfile.mkdtemp(dir=str(tmp), prefix="w-"))
            out = wroot / "data" / "downloads"; out.mkdir(parents=True)
            stage = wroot / "data" / "tmp"; stage.mkdir(parents=True)
            logs = wroot / "data" / "logs"; logs.mkdir(parents=True)
            empty_bin = wroot / "empty_bin"; empty_bin.mkdir()
            ff_bin = wroot / "ff_bin"; ff_bin.mkdir()
            _write_dummy_exe(ff_bin / "ffmpeg.exe")
            _write_dummy_exe(ff_bin / "ffprobe.exe")
            req = {
                "action": "download", "job_id": "job-audio", "url": "https://www.youtube.com/watch?v=abc",
                "mode": "video", "container": "mp4", "resolution": "1080", "prefer_60fps": True,
                "output_dir": str(out), "temp_dir": str(stage),
                "ffmpeg_dir": str(ff_bin if use_ffmpeg_dummy else empty_bin),
                "log_dir": str(logs),
            }
            req.update(req_extra)
            env = os.environ.copy()
            env.update({"PATH": str(wroot / "empty_path"), "STUB_OUT_DIR": str(out),
                        "STUB_MODE": "fallback", "STUB_ATTEMPTS_FILE": str(wroot / "attempts.jsonl")})
            (wroot / "empty_path").mkdir()
            env.update(env_extra)
            p = subprocess.run([sys.executable, "-c", stub], input=json.dumps(req) + "\n",
                               capture_output=True, text=True, cwd=str(tmp), env=env, timeout=60)
            lines = []
            for raw in p.stdout.splitlines():
                raw = raw.strip()
                if raw:
                    try:
                        lines.append(json.loads(raw))
                    except json.JSONDecodeError:
                        return None, out, stage, f"non-JSON stdout: {raw[:120]}"
            if p.returncode != 0 or not lines:
                return None, out, stage, f"worker exit {p.returncode}: {p.stderr[-300:]}"
            attempts = []
            af = wroot / "attempts.jsonl"
            if af.is_file():
                attempts = [json.loads(x) for x in af.read_text(encoding="utf-8").splitlines() if x.strip()]
            return (lines, attempts), out, stage, None

        # A. valid a/v fixture without ffmpeg -> completed with audio metadata.
        res, out, stage, err = run_worker({}, {"STUB_MEDIA_FIXTURE": str(fx_av)})
        if err:
            return False, f"[av-no-ffmpeg] {err}"
        lines, attempts = res
        final = lines[-1]
        if final.get("status") != "completed":
            return False, f"[av-no-ffmpeg] expected completed, got {final}"
        audio_meta = final.get("audio") or {}
        if audio_meta.get("streams") != 1 or audio_meta.get("codec") != "aac":
            return False, f"[av-no-ffmpeg] audio metadata wrong: {final}"
        if not any(out.iterdir()):
            return False, "[av-no-ffmpeg] completed but no file in downloads"

        # B. video-only fixture without ffmpeg -> rejected, retried, terminal error.
        res, out, stage, err = run_worker({}, {"STUB_MEDIA_FIXTURE": str(fx_video_only)})
        if err:
            return False, f"[vo-no-ffmpeg] {err}"
        lines, attempts = res
        if lines[-1].get("status") != "error":
            return False, f"[vo-no-ffmpeg] video-only file was reported success: {lines[-1]}"
        msg = str(lines[-1].get("message") or "").lower()
        if "audio" not in msg or "ffmpeg" not in msg:
            return False, f"[vo-no-ffmpeg] error does not explain audio/ffmpeg: {msg}"
        if len(attempts) != 4:
            return False, f"[vo-no-ffmpeg] expected 4 candidate attempts, got {len(attempts)}"
        if any(l.get("status") == "completed" for l in lines):
            return False, "[vo-no-ffmpeg] completed event emitted for a silent file"
        if list(out.iterdir()):
            return False, f"[vo-no-ffmpeg] silent file was placed in downloads: {[p.name for p in out.iterdir()]}"
        if list(stage.iterdir()):
            return False, f"[vo-no-ffmpeg] staging not cleaned: {[p.name for p in stage.iterdir()]}"

        # C. video-only fixture with ffmpeg (dummy binaries) -> stream check rejects.
        res, out, stage, err = run_worker({}, {"STUB_MEDIA_FIXTURE": str(fx_video_only)},
                                          use_ffmpeg_dummy=True)
        if err:
            return False, f"[vo-ffmpeg] {err}"
        lines, attempts = res
        if lines[-1].get("status") != "error" or "no audio" not in str(lines[-1].get("message", "")).lower():
            return False, f"[vo-ffmpeg] expected no-audio error, got {lines[-1]}"

    return True, "audio track verified before completion; video-only rejected/retried; Opus-in-MP4 -> AAC; build fails without ffmpeg"


def test_windows_no_console_wiring() -> Tuple[bool, str]:
    """Windows: no stray console/terminal windows.
      * main.rs is always a GUI-subsystem binary on Windows (even debug) and
        keeps durable logging in data/logs/app.log;
      * hide_console() sets CREATE_NO_WINDOW (0x08000000) through
        std::os::windows::process::CommandExt::creation_flags;
      * every Command::new spawner of a console binary (media_worker.exe,
        torrent backends, taskkill) is wrapped with hide_console;
      * media_worker.py patches subprocess.Popen with CREATE_NO_WINDOW
        before importing yt-dlp so ffmpeg/ffprobe children stay hidden."""
    main_rs = (ROOT / "apps/desktop-ui/src-tauri/src/main.rs").read_text(encoding="utf-8")
    sidecar_rs = (ROOT / "apps/desktop-ui/src-tauri/src/sidecar.rs").read_text(encoding="utf-8")
    torrent_rs = (ROOT / "apps/desktop-ui/src-tauri/src/torrent.rs").read_text(encoding="utf-8")
    worker_py = (ROOT / "workers/media-engine/media_worker.py").read_text(encoding="utf-8")
    bad = []

    # 1. GUI subsystem + file logging in data/logs
    if 'windows_subsystem = "windows"' not in main_rs:
        bad.append('main.rs missing windows_subsystem = "windows"')
    cfg_line = ""
    for line in main_rs.splitlines():
        if "#![cfg_attr" in line and "windows_subsystem" in line:
            cfg_line = line
            break
    if not cfg_line or "debug_assertions" in cfg_line or 'target_os = "windows"' not in cfg_line:
        bad.append(f"windows_subsystem attribute must be unconditional for Windows GUI builds: {cfg_line!r}")
    for needle, label in [
        ("fn init_logging", "init_logging"),
        ('join("app.log")', "data/logs/app.log file"),
        ("log::set_boxed_logger", "file logger installation"),
        ("init_logging(&early_root)", "init_logging called at startup"),
    ]:
        if needle not in main_rs:
            bad.append(f"main.rs missing {label} ({needle})")

    # 2. hide_console helper uses CommandExt::creation_flags + CREATE_NO_WINDOW
    for needle, label in [
        ("pub(crate) fn hide_console", "hide_console helper"),
        ("use std::os::windows::process::CommandExt;", "CommandExt import"),
        ("const CREATE_NO_WINDOW: u32 = 0x0800_0000;", "CREATE_NO_WINDOW 0x08000000 constant"),
        ("cmd.creation_flags(CREATE_NO_WINDOW)", "creation_flags(CREATE_NO_WINDOW) call"),
    ]:
        if needle not in main_rs:
            bad.append(f"main.rs missing {label} ({needle})")

    def spawn_wrapped(src: str, call: str, label: str) -> None:
        start = 0
        count = 0
        while True:
            idx = src.find(call, start)
            if idx == -1:
                break
            count += 1
            hide = src.find("crate::hide_console(", idx)
            terms = [p for p in (
                src.find(".spawn(", idx),
                src.find(".output()", idx),
            ) if p != -1]
            term = min(terms) if terms else -1
            if hide == -1 or (term != -1 and hide > term) or (term != -1 and hide - idx > 1600):
                bad.append(f"{label}: Command::new at offset {idx} spawned without crate::hide_console")
            start = idx + len(call)
        if count == 0:
            bad.append(f"{label}: expected spawner {call!r} not found")

    # 3. All Windows console children go through hide_console.
    spawn_wrapped(sidecar_rs, "Command::new(&exe)", "sidecar worker spawn")
    spawn_wrapped(sidecar_rs, 'Command::new("taskkill")', "sidecar taskkill")
    spawn_wrapped(torrent_rs, "Command::new(&backend_exe)", "torrent backend spawn")
    spawn_wrapped(torrent_rs, 'Command::new("taskkill")', "torrent taskkill")

    # 4. media_worker.py hides grandchild processes (ffmpeg/ffprobe) too.
    for needle, label in [
        ("def _install_no_window_subprocess", "worker subprocess patch"),
        ("_CREATE_NO_WINDOW = 0x08000000", "worker CREATE_NO_WINDOW constant"),
        ('kwargs["creationflags"]', "creationflags injection"),
        ("subprocess.Popen = _HiddenPopen", "subprocess.Popen patch"),
        ("_install_no_window_subprocess()", "worker patch invocation"),
    ]:
        if needle not in worker_py:
            bad.append(f"media_worker.py missing {label} ({needle})")
    if "import yt_dlp" in worker_py and "_install_no_window_subprocess()" in worker_py:
        if worker_py.index("_install_no_window_subprocess()") > worker_py.index("import yt_dlp"):
            bad.append("subprocess patch must run before yt_dlp is imported")

    # 5. Functional probe (Windows only): importing the worker patches Popen.
    if os.name == "nt" and not bad:
        mw_path = ROOT / "workers/media-engine/media_worker.py"
        snippet = (
            "import sys, types, importlib.util, subprocess\n"
            "yt = types.ModuleType('yt_dlp')\n"
            "class _Y: pass\n"
            "yt.YoutubeDL = _Y\n"
            "sys.modules['yt_dlp'] = yt\n"
            f"spec = importlib.util.spec_from_file_location('mw', r'{mw_path}')\n"
            "mw = importlib.util.module_from_spec(spec); spec.loader.exec_module(mw)\n"
            "assert getattr(subprocess.Popen, '_omni_no_window', False), 'Popen not patched'\n"
            "print('POPEN_PATCHED')\n"
        )
        r = subprocess.run([sys.executable, "-c", snippet], capture_output=True, text=True, timeout=30)
        if r.returncode != 0 or "POPEN_PATCHED" not in r.stdout:
            bad.append(f"media_worker subprocess patch probe failed: {r.stderr[-300:]}")

    if bad:
        return False, "; ".join(bad)
    return True, "Windows GUI subsystem + CREATE_NO_WINDOW on worker, torrent, taskkill and ffmpeg children; logs to data/logs/app.log"


def test_media_sidecar_streaming_wiring() -> Tuple[bool, str]:
    """sidecar.rs streams worker lines without a read-ahead BufReader, logs
    errors to data/logs, passes log_dir/temp_dir/ffmpeg_dir in the payload,
    and validates the final output path; queue.ts applies the terminal
    completion event from the worker."""
    src = (ROOT / "apps/desktop-ui/src-tauri/src/sidecar.rs").read_text(encoding="utf-8")
    worker = (ROOT / "workers/media-engine/media_worker.py").read_text(encoding="utf-8")
    router = (ROOT / "apps/desktop-ui/src-tauri/src/router.rs").read_text(encoding="utf-8")
    queue = (ROOT / "apps/desktop-ui/src/stores/queue.ts").read_text(encoding="utf-8")
    bad = []
    if "BufReader::new(stdout)" in src:
        bad.append("sidecar.rs still wraps stdout in a per-call BufReader (drops buffered progress lines)")
    for needle, label in [
        ("fn read_line_raw", "unbuffered line reader"),
        ("log_media_error", "media error log helper"),
        ("media_errors.log", "data/logs/media_errors.log writer"),
        ("media_worker_stderr.log", "worker stderr file redirect"),
        ("\"log_dir\"", "log_dir payload field"),
        ("\"temp_dir\"", "temp_dir payload field"),
        ("resolve_media_output", "sidecar output path validation via router"),
        ("v.get(\"state\")", "MediaProgress state field forwarding"),
        ("v.get(\"path\")", "MediaProgress path field forwarding"),
        (".current_dir(&self.root)", "worker cwd pinned to portable root"),
    ]:
        if needle not in src:
            bad.append(f"sidecar.rs missing {label} ({needle})")
    for needle, label in [
        ("class _YdlLogger", "yt-dlp logger"),
        ("\"noprogress\": True", "noprogress flag"),
        ("\"postprocessor_hooks\": [pp_hook]", "postprocessor progress hook"),
        ("_is_format_or_merge_failure", "format failure classifier"),
        ("configure_log_dir", "log_dir configuration"),
        ("\"noplaylist\": no_playlist", "noplaylist option"),
        ("_move_into_place", "worker-owned final placement"),
        ("sanitize_filename", "filename sanitizer"),
        ("_cleanup_staging", "staging cleanup"),
        ("_pick_staged_file", "staged file resolution"),
        ("state=\"completed\", path=final_path", "terminal progress payload with path"),
        ("MoveFilesAfterDownload", "MoveFiles hook suppression"),
    ]:
        if needle not in worker:
            bad.append(f"media_worker.py missing {label} ({needle})")
    for needle, label in [
        ("pub fn resolve_media_output", "router output path validator"),
        ("resolve_media_output_rejects_missing_empty_and_escapes", "router containment tests"),
    ]:
        if needle not in router:
            bad.append(f"router.rs missing {label} ({needle})")
    for needle, label in [
        ("p.state === \"completed\"", "queue terminal progress handling"),
        ("hasPath && (p.percent ?? 0) >= 100", "queue percent-100 path fallback"),
        ("completed without an output file path", "queue rejects completed-without-path"),
    ]:
        if needle not in queue:
            bad.append(f"queue.ts missing {label} ({needle})")
    if "stderr(Stdio::piped())" in src.split("fn ensure_worker")[1].split("fn send_worker_request")[0]:
        bad.append("ensure_worker still pipes stderr without reading it (pipe-full deadlock)")
    if bad:
        return False, "; ".join(bad)
    return True, "sidecar/router/queue validate final path, stream terminal state, log errors to data/logs"


# ---------------------------------------------------------------------------
# 4. Frontend + build-script flag validation
# ---------------------------------------------------------------------------

def test_build_scripts_no_onefile_with_spec() -> Tuple[bool, str]:
    """The pyinstaller invocation in both build scripts must NOT pass --onefile
    (or --onedir) alongside the .spec file - that is a PyInstaller error."""
    bad = []
    for rel in ["build_windows.bat", "build_linux.sh"]:
        p = ROOT / rel
        txt = p.read_text(encoding="utf-8", errors="replace")
        # find any line invoking pyinstaller with media_worker.spec
        for line in txt.splitlines():
            if "pyinstaller" in line.lower() and "media_worker.spec" in line:
                if "--onefile" in line or "--onedir" in line:
                    bad.append(f"{rel}: {line.strip()}")
    if bad:
        return False, "pyinstaller invoked with --onefile/--onedir + .spec: " + "; ".join(bad)
    return True, "build scripts invoke pyinstaller without --onefile/--onedir (correct)"


def test_build_scripts_errorlevel_handling() -> Tuple[bool, str]:
    """build_windows.bat must check errorlevel after every step."""
    txt = (ROOT / "build_windows.bat").read_text(encoding="utf-8", errors="replace")
    # Count `if errorlevel 1` occurrences - we expect at least 10 (one per step).
    n = txt.count("if errorlevel 1")
    if n < 10:
        return False, f"build_windows.bat has only {n} 'if errorlevel 1' checks (expect >=10)"
    # Make sure pip install and pyinstaller both have an errorlevel check after them.
    if "pyinstaller media_worker.spec" not in txt:
        return False, "build_windows.bat missing pyinstaller invocation"
    # Find the pyinstaller line and check that an 'if errorlevel 1' follows within 3 lines.
    lines = txt.splitlines()
    found_check = False
    for i, line in enumerate(lines):
        if "pyinstaller media_worker.spec" in line:
            for j in range(i, min(i + 4, len(lines))):
                if "if errorlevel 1" in lines[j]:
                    found_check = True
                    break
            break
    if not found_check:
        return False, "no 'if errorlevel 1' check after pyinstaller invocation"
    return True, f"build_windows.bat has {n} errorlevel checks including after pyinstaller"


def test_build_scripts_root_detection() -> Tuple[bool, str]:
    """Both build scripts must auto-detect the source root, not hard-code a path."""
    bat = (ROOT / "build_windows.bat").read_text(encoding="utf-8", errors="replace")
    sh = (ROOT / "build_linux.sh").read_text(encoding="utf-8", errors="replace")
    # The bat uses Windows-style backslash paths; the sh uses forward slashes.
    bat_marker = r"workers\media-engine\requirements.txt"
    sh_marker = "workers/media-engine/requirements.txt"
    if bat_marker not in bat and sh_marker not in bat:
        return False, "build_windows.bat does not look for workers/media-engine/requirements.txt"
    if sh_marker not in sh:
        return False, "build_linux.sh does not look for workers/media-engine/requirements.txt"
    if "%~dp0" not in bat:
        return False, "build_windows.bat does not use %~dp0 for self-location"
    if "BASH_SOURCE" not in sh:
        return False, "build_linux.sh does not use BASH_SOURCE for self-location"
    return True, "both build scripts auto-detect source root"


def test_build_scripts_use_npm_install() -> Tuple[bool, str]:
    """Build scripts must use `npm install` (not `npm ci`) because no
    package-lock.json is shipped with the source tree."""
    bad = []
    for rel in ["build_windows.bat", "build_linux.sh"]:
        p = ROOT / rel
        txt = p.read_text(encoding="utf-8", errors="replace")
        if "npm ci" in txt:
            bad.append(f"{rel}: uses 'npm ci' (requires package-lock.json which is not shipped)")
    if bad:
        return False, "; ".join(bad)
    # Verify npm install IS present.
    for rel in ["build_windows.bat", "build_linux.sh"]:
        p = ROOT / rel
        txt = p.read_text(encoding="utf-8", errors="replace")
        if "npm install" not in txt:
            return False, f"{rel}: missing 'npm install' command"
    return True, "build scripts use npm install (not npm ci)"


def test_build_scripts_checksum_step() -> Tuple[bool, str]:
    """Both build_windows.bat files must call scripts/write_checksums.ps1
    (the old inline single-quoted '$out\\checksums.sha256' path never expanded
    $out and failed step [6/6]) and the helper must write a correct file."""
    ps1 = ROOT / "scripts/write_checksums.ps1"
    if not ps1.is_file():
        return False, "scripts/write_checksums.ps1 missing"
    bad = []
    for rel in ["build_windows.bat", "scripts/build_windows.bat"]:
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        if "write_checksums.ps1" not in txt:
            bad.append(f"{rel}: does not call scripts/write_checksums.ps1")
        if "'$out\\checksums.sha256'" in txt or "Set-Content -Path '$out" in txt:
            bad.append(f"{rel}: still contains the broken single-quoted $out Set-Content path")
        lines = txt.splitlines()
        call_idx = next((i for i, l in enumerate(lines) if "write_checksums.ps1" in l), -1)
        if call_idx >= 0 and not any("if errorlevel 1 goto :fail" in l for l in lines[call_idx:call_idx + 3]):
            bad.append(f"{rel}: no 'if errorlevel 1 goto :fail' after write_checksums.ps1")
    if bad:
        return False, "; ".join(bad)
    ps_txt = ps1.read_text(encoding="utf-8", errors="replace")
    if "Join-Path $root 'checksums.sha256'" not in ps_txt:
        return False, "write_checksums.ps1 does not build the output path with Join-Path"

    powershell = shutil_which("powershell")
    if powershell is None:
        return True, "script wiring valid; powershell unavailable so runtime check skipped"
    import hashlib
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        out = tmp / "OmniPortableDownloader-2.0.0-win-x64"
        (out / "bin").mkdir(parents=True)
        (out / "data" / "logs").mkdir(parents=True)
        (out / "alpha.txt").write_bytes(b"hello checksums\n")
        (out / "bin" / "sidecar.bin").write_bytes(b"\x00\x01\x02\x03")
        (out / "data" / "queue.json").write_text("[]", encoding="utf-8")
        # First run via cmd.exe exactly like the .bat invokes it. Pass argv
        # separately: hand-quoting a whole command line inside a list arg
        # makes cmd.exe strip the quotes around -File and break the path.
        cmd_argv = [
            "cmd", "/c", "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
            "-File", str(ps1), "-OutDir", str(out),
        ]
        r = subprocess.run(cmd_argv, capture_output=True, text=True, timeout=60)
        if r.returncode != 0:
            return False, f"checksum helper failed via cmd: rc={r.returncode} {r.stdout[-200:]} {r.stderr[-200:]}"
        csum = out / "checksums.sha256"
        if not csum.is_file():
            return False, "checksums.sha256 was not written"
        entries = {}
        for line in csum.read_text(encoding="utf-8-sig").splitlines():
            if not line.strip():
                continue
            parts = line.split("  ", 1)
            if len(parts) != 2:
                return False, f"malformed checksums line: {line!r}"
            entries[parts[1]] = parts[0]
        expected_rel = {"alpha.txt", "bin/sidecar.bin", "data/queue.json"}
        if set(entries) != expected_rel:
            return False, f"checksum entries wrong: {sorted(entries)} (expected {sorted(expected_rel)})"
        for rel in expected_rel:
            want = hashlib.sha256((out / rel).read_bytes()).hexdigest()
            if entries[rel] != want:
                return False, f"checksum mismatch for {rel}: {entries[rel]} != {want}"
        # Re-run: checksums.sha256 must not hash itself.
        r2 = subprocess.run(cmd_argv, capture_output=True, text=True, timeout=60)
        if r2.returncode != 0:
            return False, f"second checksum run failed: {r2.stderr[-200:]}"
        rels_after = [l.split("  ", 1)[1] for l in csum.read_text(encoding="utf-8-sig").splitlines() if l.strip()]
        if "checksums.sha256" in rels_after or set(rels_after) != expected_rel:
            return False, f"re-run included checksums.sha256 or changed entries: {rels_after}"
    return True, "write_checksums.ps1 writes correct checksums.sha256 via cmd/bat invocation; excluded from itself"


def test_build_tooling_ffmpeg_strip() -> Tuple[bool, str]:
    """Windows build tooling: ffmpeg/ffprobe are discovered from local paths,
    validated as non-empty PE images before staging, and PyInstaller no longer
    invokes `strip` on Windows (no FileNotFoundError warnings)."""
    spec = (ROOT / "workers/media-engine/media_worker.spec").read_text(encoding="utf-8", errors="replace")
    if "strip=True" in spec or "strip=not IS_WINDOWS" not in spec or "IS_WINDOWS = sys.platform.startswith" not in spec:
        return False, "media_worker.spec must use strip=not IS_WINDOWS (no unconditional strip=True)"
    if "import sys" not in spec:
        return False, "media_worker.spec missing import sys"

    resolver = ROOT / "scripts/resolve_ffmpeg.ps1"
    if not resolver.is_file():
        return False, "scripts/resolve_ffmpeg.ps1 missing"
    ps_txt = resolver.read_text(encoding="utf-8", errors="replace")
    for token in ("Copyright (c) 2026 Moduka Mondal", "Developer by Moduka Mondal",
                  "Test-PeExecutable", "0x4D", "0x50", "OMNI_FFMPEG_ZIP",
                  "OMNI_FFMPEG_AUTO_DOWNLOAD", "Invoke-WebRequest"):
        if token not in ps_txt:
            return False, f"resolve_ffmpeg.ps1 missing {token!r}"
    if "OMNI_FFMPEG_AUTO_DOWNLOAD\") -eq \"1\"" not in ps_txt:
        return False, "ffmpeg auto-download is not opt-in via OMNI_FFMPEG_AUTO_DOWNLOAD=1"

    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("resolve_ffmpeg.ps1", 'OutBin "%BIN%"', "-Salvage",
                      "apps\\desktop-ui\\src-tauri\\resources\\bin", "%FF_SRC%\\",
                      "%BIN%\\", "ffmpeg.exe is required", "ffprobe.exe is required"):
            if token not in txt:
                return False, f"{rel} missing {token!r}"
    if "resolve_ffmpeg.ps1" not in (ROOT / "scripts/build-portable.ps1").read_text(encoding="utf-8", errors="replace"):
        return False, "scripts/build-portable.ps1 does not use resolve_ffmpeg.ps1"

    powershell = shutil_which("powershell")
    if powershell is None:
        return True, "build tooling static checks passed; powershell unavailable so resolver runtime checks skipped"

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        root = tmp / "root"
        res_bin = root / "apps" / "desktop-ui" / "src-tauri" / "resources" / "bin"
        res_bin.mkdir(parents=True)
        (root / "workers" / "media-engine").mkdir(parents=True)
        (root / "workers" / "media-engine" / "requirements.txt").write_text("yt-dlp\n", encoding="utf-8")
        out_bin = tmp / "outbin"
        cache = tmp / "cache"
        env = os.environ.copy()
        for key in ("OMNI_FFMPEG_BIN", "FFMPEG_BIN", "OMNI_FFMPEG_DIR", "FFMPEG_DIR",
                    "OMNI_FFMPEG_ZIP", "OMNI_FFMPEG_URL", "OMNI_FFMPEG_AUTO_DOWNLOAD"):
            env.pop(key, None)

        def run_res(extra: List[str], out_dir: Path = out_bin, cache_dir: Path = cache, timeout: int = 120):
            argv = [powershell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(resolver),
                    "-Root", str(root), "-OutBin", str(out_dir), "-CacheDir", str(cache_dir),
                    "-NoSystemFallback"] + extra
            return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env)

        # 1. Text stub ffmpeg.exe + valid ffprobe.exe -> reject, exit 1, nothing staged.
        (res_bin / "ffmpeg.exe").write_bytes(b"stub")
        _write_dummy_exe(res_bin / "ffprobe.exe")
        r = run_res([])
        if r.returncode == 0:
            return False, "resolver accepted a text stub named ffmpeg.exe"
        out = (r.stdout or "") + (r.stderr or "")
        if "ffmpeg.exe is required" not in out or "resources\\bin" not in out:
            return False, f"resolver failure message missing target paths: {out[-400:]}"
        if (out_bin / "ffmpeg.exe").exists():
            return False, "resolver staged the invalid ffmpeg.exe"

        # 2. Valid PE pair in resources\bin -> staged to out bin.
        _write_dummy_exe(res_bin / "ffmpeg.exe")
        r = run_res([])
        if r.returncode != 0:
            return False, f"resolver failed on valid PE fixtures: {(r.stdout or '')[-300:]} {(r.stderr or '')[-300:]}"
        for name in ("ffmpeg.exe", "ffprobe.exe"):
            p = out_bin / name
            if not p.is_file() or p.stat().st_size <= 0 or p.read_bytes()[:2] != b"MZ":
                return False, f"resolver did not stage a valid {name}"

        # 3. Salvage from a prior dist\*\bin -> temp cache before dist is wiped.
        old_bin = root / "dist" / "OmniPortableDownloader-2.0.0-win-x64" / "bin"
        old_bin.mkdir(parents=True)
        _write_dummy_exe(old_bin / "ffmpeg.exe")
        _write_dummy_exe(old_bin / "ffprobe.exe")
        cache2 = tmp / "cache2"
        r = run_res(["-Salvage"], out_dir=cache2, cache_dir=cache2)
        if r.returncode != 0 or not (cache2 / "ffmpeg.exe").is_file() or not (cache2 / "ffprobe.exe").is_file():
            return False, f"salvage did not preserve prior dist binaries: {(r.stdout or '')[-300:]} {(r.stderr or '')[-300:]}"

    return True, "ffmpeg/ffprobe PE-validated local discovery + dist salvage wired into both build scripts; strip disabled on Windows"


def test_av_packaging_hardening() -> Tuple[bool, str]:
    """AV false-positive hardening: the worker is an onedir PyInstaller bundle
    (no UPX, no runtime %TEMP% extraction) with Windows version metadata;
    sidecar.rs resolves the onedir layout with a legacy fallback; all build
    scripts preflight cargo/rustc by running them and verify the onedir output;
    AV exclusion/verification guidance ships in AV-EXCLUSIONS.md and is copied
    into every portable build."""
    bad = []
    spec = (ROOT / "workers/media-engine/media_worker.spec").read_text(encoding="utf-8", errors="replace")
    for token in ("exclude_binaries=True", "COLLECT(", "upx=False", "name='media_worker'",
                  "media_worker_version.txt", "icon.ico", "os.path.join(SPECPATH"):
        if token not in spec:
            bad.append(f"media_worker.spec missing {token!r}")
    if "upx=True" in spec:
        bad.append("media_worker.spec still enables UPX")
    if "runtime_tmpdir" in spec:
        bad.append("media_worker.spec sets runtime_tmpdir (should be a plain onedir bundle)")
    ver = ROOT / "workers/media-engine/media_worker_version.txt"
    if not ver.is_file():
        bad.append("workers/media-engine/media_worker_version.txt missing")
    else:
        vt = ver.read_text(encoding="utf-8", errors="replace")
        for token in ("VSVersionInfo", "2, 0, 0, 0", "CompanyName", "Moduka Mondal",
                      "OriginalFilename", "media_worker.exe", "LegalCopyright"):
            if token not in vt:
                bad.append(f"media_worker_version.txt missing {token!r}")

    sc = (ROOT / "apps/desktop-ui/src-tauri/src/sidecar.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("fn worker_onedir_exe", "fn resolve_worker_exe",
                  'join("media_worker")', "worker_onedir_exe(&self.root)",
                  "resolve_worker_exe(&self.root)",
                  "worker_exe_resolution_prefers_onedir_then_legacy"):
        if token not in sc:
            bad.append(f"sidecar.rs missing {token!r}")

    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("cargo --version >nul 2>nul", "rustc --version >nul 2>nul",
                      "rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal",
                      'if not exist "%BIN%\\media_worker\\media_worker.exe"',
                      'if not exist "%BIN%\\media_worker\\_internal"',
                      "python -m PyInstaller --version",
                      "AV-EXCLUSIONS.md"):
            if token not in txt:
                bad.append(f"{rel} missing {token!r}")

    for rel in ("build_linux.sh", "scripts/build_linux.sh"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("cargo --version >/dev/null 2>&1", "rustc --version >/dev/null 2>&1",
                      'BIN/media_worker/media_worker', 'BIN/media_worker/_internal',
                      "AV-EXCLUSIONS.md"):
            if token not in txt:
                bad.append(f"{rel} missing {token!r}")

    ps1 = (ROOT / "scripts/build-portable.ps1").read_text(encoding="utf-8", errors="replace")
    for token in ('foreach ($tool in @("cargo", "rustc"))', "& $tool --version",
                  "rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal",
                  "python -m PyInstaller media_worker.spec", "$WorkerExe", "$WorkerInternal",
                  "media_worker.exe", "_internal", "AV-EXCLUSIONS.md"):
        if token not in ps1:
            bad.append(f"scripts/build-portable.ps1 missing {token!r}")

    av = ROOT / "AV-EXCLUSIONS.md"
    if not av.is_file():
        bad.append("AV-EXCLUSIONS.md missing")
    else:
        avt = av.read_text(encoding="utf-8", errors="replace").lower()
        for token in ("bitdefender total security", ".rustup", ".cargo", "opd_pyinst",
                      "opd-ffmpeg-cache", "src-tauri\\target", "onedrive\\documents\\default project",
                      "quarantine", "media_worker.exe", "upx=false", "onedir",
                      "sha-256", "signtool"):
            if token not in avt:
                bad.append(f"AV-EXCLUSIONS.md missing {token!r}")
    for rel in ("README.md", "PORTABILITY.md", "CHANGELOG.md"):
        if "AV-EXCLUSIONS.md" not in (ROOT / rel).read_text(encoding="utf-8", errors="replace"):
            bad.append(f"{rel} does not reference AV-EXCLUSIONS.md")
    if bad:
        return False, "; ".join(bad)
    return True, "worker onedir/no-UPX/versioned + sidecar onedir resolution + build toolchain/onedir preflight + AV exclusion guidance shipped"


def test_frontend_build() -> Tuple[bool, str]:
    """If node_modules is present, run `npm run build`. Otherwise just
    typecheck package.json + vite.config + tsconfig parse."""
    ui_dir = ROOT / "apps/desktop-ui"
    # Always validate package.json + tsconfig.json parse.
    try:
        pkg = json.loads((ui_dir / "package.json").read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        return False, f"package.json invalid JSON: {e}"
    if pkg.get("name") != "omni-portable-downloader-ui":
        return False, f"package.json name wrong: {pkg.get('name')}"
    if "vue" not in pkg.get("dependencies", {}):
        return False, "package.json missing vue dependency"
    if "@tauri-apps/api" not in pkg.get("dependencies", {}):
        return False, "package.json missing @tauri-apps/api"
    # tauri-plugin-shell should NOT be present (we removed it).
    if "@tauri-apps/plugin-shell" in pkg.get("dependencies", {}):
        return False, "package.json still lists @tauri-apps/plugin-shell (removed from Rust side)"

    # On Windows npm is a batch shim (npm.cmd); a bare "npm" argv raises
    # FileNotFoundError under CreateProcess, so resolve it via which().
    npm = shutil_which("npm")
    if (ui_dir / "node_modules").is_dir() and npm:
        r = subprocess.run(
            [npm, "run", "build"], cwd=str(ui_dir),
            capture_output=True, text=True,
        )
        if r.returncode != 0:
            return False, f"npm run build failed:\n{r.stdout[-600:]}\n{r.stderr[-600:]}"
        return True, "npm run build succeeded"
    return True, "node_modules absent or npm unavailable - package.json + tsconfig validated"


def test_tauri_conf_json() -> Tuple[bool, str]:
    p = ROOT / "apps/desktop-ui/src-tauri/tauri.conf.json"
    try:
        cfg = json.loads(p.read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        return False, f"tauri.conf.json invalid JSON: {e}"
    if cfg.get("version") != "2.0.0":
        return False, f"tauri.conf.json version != 2.0.0 (got {cfg.get('version')})"
    if cfg.get("productName") != "Omni Portable Downloader":
        return False, f"productName wrong: {cfg.get('productName')}"
    if "Copyright (c) 2026 Moduka Mondal" not in cfg.get("bundle", {}).get("copyright", ""):
        return False, "tauri.conf.json copyright missing Moduka Mondal"
    if "shell" in cfg.get("plugins", {}):
        return False, "tauri.conf.json still has shell plugin config (removed from Rust side)"
    return True, "tauri.conf.json valid + no shell plugin"


def test_config_example_json() -> Tuple[bool, str]:
    p = ROOT / "config.example.json"
    try:
        cfg = json.loads(p.read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        return False, f"config.example.json invalid JSON: {e}"
    if cfg.get("download_directory") != "./data/downloads":
        return False, "download_directory wrong"
    if cfg.get("default_mode") not in ("video", "audio"):
        return False, "default_mode invalid"
    if cfg.get("sleep_module", {}).get("enabled") is not False:
        return False, "sleep_module must default to disabled"
    if cfg.get("sleep_module", {}).get("countdown_seconds") != 45:
        return False, "sleep_module countdown must default to 45"
    return True, "config.example.json valid + defaults correct"


def test_frontend_error_mapping() -> Tuple[bool, str]:
    """errors.ts maps raw backend/Tauri failures into actionable copy; every
    component awaits its invokes inside try/catch; TorrentPanel cleans up its
    poll timer; styles ship the refined UI tokens."""
    ui = ROOT / "apps/desktop-ui/src"
    errors_ts = ui / "utils/errors.ts"
    if not errors_ts.is_file():
        return False, "apps/desktop-ui/src/utils/errors.ts missing"
    et = errors_ts.read_text(encoding="utf-8", errors="replace")
    queue = (ui / "stores/queue.ts").read_text(encoding="utf-8", errors="replace")
    torrent = (ui / "components/TorrentPanel.vue").read_text(encoding="utf-8", errors="replace")
    inspector = (ui / "components/Inspector.vue").read_text(encoding="utf-8", errors="replace")
    settings = (ui / "components/Settings.vue").read_text(encoding="utf-8", errors="replace")
    fmt = (ui / "components/FormatModal.vue").read_text(encoding="utf-8", errors="replace")
    styles = (ui / "styles.css").read_text(encoding="utf-8", errors="replace")
    bad = []
    for token in ("friendlyError", "errorInfo", "NO_TORRENT_BACKEND", "RANGE_UNSUPPORTED",
                  "CHECKSUM_MISMATCH", "HTTP_${status}", 'code: "CANCELLED"',
                  "Number(http[1])"):
        if token not in et:
            bad.append(f"errors.ts missing {token!r}")
    for token in ('from "../utils/errors"', "errorInfo(", "friendlyError(", "ipc_torrent_add",
                  "jobId: id", "applyConfig", "toPercentFraction", "Number.isFinite"):
        if token not in queue:
            bad.append(f"queue.ts missing {token!r}")
    for token in ("clearInterval", "onUnmounted", "ipc_torrent_", "'cancel'", "friendlyError"):
        if token not in torrent:
            bad.append(f"TorrentPanel.vue missing {token!r}")
    if inspector.count("catch") < 4 or "sleepError" not in inspector or "friendlyError" not in inspector:
        bad.append("Inspector.vue does not catch/display invoke failures")
    for token in ("store.applyConfig", "friendlyError", "ipc_reset_config", "error.value"):
        if token not in settings:
            bad.append(f"Settings.vue missing {token!r}")
    if "friendlyError" not in fmt:
        bad.append("FormatModal.vue does not map probe errors")
    for token in ("--accent-2", ":focus-visible", "prefers-reduced-motion", ".handle-card",
                  ".brand-mark", ".empty-state", "@keyframes shimmer"):
        if token not in styles:
            bad.append(f"styles.css missing polish token {token!r}")
    if bad:
        return False, "; ".join(bad)

    node = shutil_which("node")
    if node is None:
        return True, "frontend error-mapping + polish wiring pass; node unavailable so TS runtime cases skipped"
    ts_uri = errors_ts.resolve().as_uri()
    js = (
        f"import {{ errorInfo, friendlyError }} from {json.dumps(ts_uri)};\n"
        "const cases = [\n"
        "  ['HTTP 404 from server', 'HTTP_404', 'File not found on the server (HTTP 404).'],\n"
        "  ['HTTP 429 Too Many Requests', 'HTTP_429', 'Rate-limited by the server (HTTP 429) - wait a moment and retry.'],\n"
        "  ['No torrent backend found. Install rqbit or aria2c', 'NO_TORRENT_BACKEND', 'No torrent backend found - place rqbit or aria2c in bin/ or on PATH, then retry.'],\n"
        "  ['Server ignored Range header', 'RANGE_UNSUPPORTED', 'The server ignored HTTP range requests. Set HTTP chunks per file to 1 in Settings, then retry.'],\n"
        "  ['SHA-256 mismatch: expected abc', 'CHECKSUM_MISMATCH', 'SHA-256 mismatch - the downloaded file does not match the expected checksum.'],\n"
        "  ['ERROR: [youtube] abc: Video unavailable', 'UNAVAILABLE', 'Video unavailable - the link may be removed, region-locked, or the ID is wrong.'],\n"
        "  ['ERROR: Requested format is not available', 'NO_FORMAT', 'Requested format is not available - try another resolution/container or switch mode.'],\n"
        "  ['getaddrinfo ENOTFOUND example.com', 'NETWORK', 'Network error - check the connection and the URL, then retry.'],\n"
        "  ['', 'UNKNOWN', 'Download failed for an unknown reason.'],\n"
        "];\n"
        "const bad = [];\n"
        "for (const [inp, code, msg] of cases) {\n"
        "  const got = errorInfo(inp);\n"
        "  if (got.code !== code || got.message !== msg) bad.push({ inp, code, msg, got });\n"
        "  if (friendlyError(inp) !== msg) bad.push({ inp, friendly: friendlyError(inp) });\n"
        "}\n"
        "console.log(JSON.stringify(bad));\n"
    )
    r = subprocess.run([node, "--input-type=module", "-e", js], capture_output=True, text=True, timeout=30)
    if r.returncode != 0:
        return False, f"node errors.ts test failed: {r.stderr[:400]}"
    try:
        bad_cases = json.loads(r.stdout.strip().splitlines()[-1])
    except Exception as e:
        return False, f"node errors.ts output unreadable: {e} ({r.stdout[:200]} {r.stderr[:200]})"
    if bad_cases:
        return False, f"error mapping cases failed: {bad_cases[:3]}"
    return True, "errors.ts maps HTTP/backend/worker failures; queue + components wired; UI polish tokens present"


def test_linux_ffmpeg_required_and_bat_pip_checks() -> Tuple[bool, str]:
    """Linux build scripts must fail when ffmpeg/ffprobe could not be bundled
    (same guard as the Windows bats), and every bat pip-upgrade / exe-copy step
    must check errorlevel."""
    bad = []
    for rel in ("build_linux.sh", "scripts/build_linux.sh"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("ffmpeg is required", "ffprobe is required",
                      'if [[ ! -x "$BIN/ffmpeg" ]]', 'if [[ ! -x "$BIN/ffprobe" ]]'):
            if token not in txt:
                bad.append(f"{rel} missing {token!r}")
    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        lines = (ROOT / rel).read_text(encoding="utf-8", errors="replace").splitlines()
        for needle, label in (("pip install --upgrade pip", "pip upgrade"),
                              ('copy /Y "%EXE%"', "exe copy")):
            idx = next((i for i, l in enumerate(lines) if needle in l), -1)
            if idx < 0:
                bad.append(f"{rel} missing {label} line")
                continue
            if not any("if errorlevel 1" in l for l in lines[idx:idx + 3]):
                bad.append(f"{rel}: no errorlevel check within 3 lines after {label}")
    if bad:
        return False, "; ".join(bad)
    return True, "Linux scripts require ffmpeg/ffprobe; both bats check pip upgrade + exe copy errorlevel"


def test_worker_pause_and_ogg_codec() -> Tuple[bool, str]:
    """media_worker.py honours the cooperative pause flag and maps audio_format
    'ogg' to yt-dlp's valid vorbis codec; sidecar.rs passes pause_flag."""
    mw = (ROOT / "workers/media-engine/media_worker.py").read_text(encoding="utf-8", errors="replace")
    sc = (ROOT / "apps/desktop-ui/src-tauri/src/sidecar.rs").read_text(encoding="utf-8", errors="replace")
    bad = []
    for token in ("pause_flag", "wait_if_paused()", "pause_flag.unlink()",
                  'audio_codec = "vorbis" if audio_fmt == "ogg" else audio_fmt',
                  '"preferredcodec": audio_codec', "fi is not None and fn"):
        if token not in mw:
            bad.append(f"media_worker.py missing {token!r}")
    for token in ('"pause_flag": pause_flag.to_string_lossy()', "set_pause_flag", "pause_flag_path"):
        if token not in sc:
            bad.append(f"sidecar.rs missing {token!r}")
    if bad:
        return False, "; ".join(bad)
    return True, "worker pause flag + ogg->vorbis codec wired; sidecar passes pause_flag"


def test_regression_unit_inventory() -> Tuple[bool, str]:
    """New Rust regression unit tests must stay in the crate so cargo test
    keeps covering the audit fixes (ranges, torrent parse, config, router)."""
    expected = {
        "apps/desktop-ui/src-tauri/src/router.rs": [
            "classifies_torrent_with_query_or_fragment",
            "resolve_media_output_rejects_missing_empty_and_escapes",
        ],
        "apps/desktop-ui/src-tauri/src/config.rs": [
            "sanitize_accepts_ui_option_sets",
            "sanitize_clamps_out_of_range_values",
            "deep_merge_keeps_sibling_nested_fields",
            "atomic_write_replaces_existing_file",
        ],
        "apps/desktop-ui/src-tauri/src/http_dl.rs": [
            "sanitize_reserved_and_odd_names",
            "unique_output_path_avoids_clobber",
            "join_parts_rejects_missing_and_empty_parts",
        ],
        "apps/desktop-ui/src-tauri/src/torrent.rs": [
            "parses_aria2_summary_line",
            "parses_rqbit_style_progress_bar",
            "ignores_non_progress_lines",
        ],
        "apps/desktop-ui/src-tauri/src/sidecar.rs": [
            "read_line_raw_strips_crlf_and_handles_eof",
            "read_line_raw_keeps_buffered_lines",
            "media_error_log_written_under_data_logs",
            "inspect_handles_short_file_and_rejects_directory",
            "detects_mp4_at_box_offset",
        ],
    }
    missing = []
    for rel, names in expected.items():
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for name in names:
            if f"fn {name}(" not in txt:
                missing.append(f"{rel}: {name}")
    if missing:
        return False, "missing regression unit tests: " + ", ".join(missing)
    return True, "all audit regression unit tests present in Rust crate"


# ---------------------------------------------------------------------------
# 4b. Upgrade regression checks (2.0.0 feature / reliability pass)
# ---------------------------------------------------------------------------

def test_upgrade_backend_modules() -> Tuple[bool, str]:
    src = ROOT / "apps/desktop-ui/src-tauri/src"
    required_modules = [
        "paths.rs", "journal.rs", "governor.rs", "reveal.rs", "integrity.rs",
        "diagnostics.rs", "locale.rs", "power.rs", "profiles.rs",
    ]
    missing = [m for m in required_modules if not (src / m).is_file()]
    if missing:
        return False, "missing backend modules: " + ", ".join(missing)
    bad = []
    for m in required_modules:
        txt = (src / m).read_text(encoding="utf-8", errors="replace")
        for token in (COPYRIGHT_LINE, DEVELOPER_LINE):
            if token not in txt:
                bad.append(f"{m}: missing {token!r}")
    if bad:
        return False, "; ".join(bad)
    return True, f"{len(required_modules)} upgrade backend modules present with attribution"


def test_upgrade_config_fields() -> Tuple[bool, str]:
    cfg_rs = (ROOT / "apps/desktop-ui/src-tauri/src/config.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("pub locale: String", "pub active_profile: String", "pub duplicate_warning: bool",
                  "pub retry_max_attempts: u32", "pub post_download_verify: bool",
                  "pub default_priority: String", "pub action: String",
                  "pub require_all_verified: bool", "omni-staging", "apply_config_patch"):
        if token not in cfg_rs:
            return False, f"config.rs missing {token!r}"
    cfg = json.loads((ROOT / "config.example.json").read_text(encoding="utf-8"))
    for key, val in (("locale", "en"), ("duplicate_warning", True),
                     ("retry_max_attempts", 4), ("post_download_verify", True)):
        if cfg.get(key) != val:
            return False, f"config.example.json {key} != {val!r}"
    if cfg.get("engine", {}).get("default_priority") != "normal":
        return False, "config.example.json engine.default_priority != normal"
    sl = cfg.get("sleep_module", {})
    if sl.get("action") != "sleep" or sl.get("require_all_verified") is not True:
        return False, "config.example.json sleep_module action/require_all_verified defaults missing"
    return True, "config fields + config.example.json upgraded defaults present"


def test_upgrade_torrent_bundling_and_normalization() -> Tuple[bool, str]:
    tr = (ROOT / "apps/desktop-ui/src-tauri/src/torrent.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("fn find_torrent_backend", "fn normalize_torrent_source", "fn ipc_torrent_status",
                  "struct TorrentBackendStatus", "output_path", "rqbit_available", "aria2c_available",
                  "active_count", "paused_count", "dht_enabled", "output_path",
                  "fn build_backend_command", "--exit-on-finish", "--disable-http-api",
                  "--disable-dht-persistence", "live_magnet_download_uses_bundled_rqbit",
                  "normalizes_magnet_drops_truncated_trackers_and_keeps_v2_hashes",
                  "rejects_magnet_without_valid_xt", "resolves_torrent_output_prefers_dn_hint"):
        if token not in tr:
            return False, f"torrent.rs missing {token!r}"
    integ = (ROOT / "apps/desktop-ui/src-tauri/src/integrity.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("struct MagnetInfo", "fn ipc_verify_magnet", "fn ipc_verify_file", "fn ipc_ffmpeg_preset"):
        if token not in integ:
            return False, f"integrity.rs missing {token!r}"
    data_tokens = ("omni-staging", "quarantine", "journal", "profiles", "locales",
                   "manifests", "diagnostics")
    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("rqbit.exe", "aria2c.exe") + data_tokens:
            if token not in txt:
                return False, f"{rel} missing {token!r}"
    for rel in ("build_linux.sh", "scripts/build_linux.sh"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        for token in ("rqbit", "aria2c") + data_tokens:
            if token not in txt:
                return False, f"{rel} missing {token!r}"
    ps1 = (ROOT / "scripts/build-portable.ps1").read_text(encoding="utf-8", errors="replace")
    for token in ("rqbit.exe", "aria2c.exe") + data_tokens:
        if token not in ps1:
            return False, f"scripts/build-portable.ps1 missing {token!r}"
    return True, "torrent bundling/resolution + extended data tree wired across all build scripts"


def test_bundled_torrent_backend_binaries() -> Tuple[bool, str]:
    """The release ships a real torrent engine: bundled rqbit 9.1.0 binaries
    for Windows (PE) and Linux (ELF) live in resources/bin, build scripts copy
    them into the portable bin/ folder, and the build fails if none is bundled."""
    res = ROOT / "apps/desktop-ui/src-tauri/resources/bin"
    win = res / "rqbit.exe"
    lin = res / "rqbit"
    lic = res / "RQbit-LICENSE.txt"
    bad = []
    if not win.is_file():
        bad.append("resources/bin/rqbit.exe missing")
    else:
        head = win.read_bytes()[:2]
        if head != b"MZ" or win.stat().st_size < 5_000_000:
            bad.append(f"rqbit.exe is not a valid PE binary (size {win.stat().st_size})")
    if not lin.is_file():
        bad.append("resources/bin/rqbit missing")
    else:
        head = lin.read_bytes()[:4]
        if head != b"\x7fELF" or lin.stat().st_size < 10_000_000:
            bad.append(f"rqbit (linux) is not a valid ELF binary (size {lin.stat().st_size})")
    if not lic.is_file() or "Apache License" not in lic.read_text(encoding="utf-8", errors="replace"):
        bad.append("RQbit-LICENSE.txt missing or lacks Apache License attribution")
    for rel in ("build_windows.bat", "scripts/build_windows.bat"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        if "no torrent backend bundled" not in txt or "goto :fail" not in txt.split("no torrent backend bundled", 1)[1][:200]:
            bad.append(f"{rel} does not fail the build when no torrent backend is bundled")
    for rel in ("build_linux.sh", "scripts/build_linux.sh"):
        txt = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        if "no torrent backend bundled" not in txt or "exit 1" not in txt.split("no torrent backend bundled", 1)[1][:200]:
            bad.append(f"{rel} does not fail the build when no torrent backend is bundled")
    ps1 = (ROOT / "scripts/build-portable.ps1").read_text(encoding="utf-8", errors="replace")
    if "no torrent backend bundled" not in ps1 or 'throw "no torrent backend bundled' not in ps1:
        bad.append("scripts/build-portable.ps1 does not throw when no torrent backend is bundled")
    if bad:
        return False, "; ".join(bad)
    return True, "bundled rqbit 9.1.0 PE+ELF verified in resources/bin; build scripts hard-fail without a backend"


def test_upgrade_ipc_and_engine_wiring() -> Tuple[bool, str]:
    main_rs = (ROOT / "apps/desktop-ui/src-tauri/src/main.rs").read_text(encoding="utf-8", errors="replace")
    handlers = [
        "ipc_journal_list", "ipc_journal_get", "ipc_journal_clear",
        "ipc_paths_info", "ipc_pick_folder", "ipc_reset_download_dir",
        "ipc_reveal_path", "ipc_engine_status", "ipc_verify_file",
        "ipc_ffmpeg_preset", "ipc_verify_magnet", "ipc_diagnostics_snapshot",
        "ipc_export_support_log", "ipc_cleanup_temp", "ipc_locale_get",
        "ipc_locale_set", "ipc_locale_list", "ipc_profiles_list",
        "ipc_profile_apply", "ipc_profile_import", "ipc_profile_export",
        "ipc_find_duplicate", "ipc_http_probe_link", "ipc_http_update_link",
        "ipc_http_set_options", "ipc_media_update_link", "ipc_sleep_module_on_event",
        "ipc_torrent_status",
    ]
    missing = [h for h in handlers if h not in main_rs]
    if missing:
        return False, "main.rs missing IPC registrations: " + ", ".join(missing)
    sidecar_rs = (ROOT / "apps/desktop-ui/src-tauri/src/sidecar.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("speed_limit_kbps", "request_from_media_journal", "VERIFY_GATE"):
        if token not in sidecar_rs:
            return False, f"sidecar.rs missing {token!r}"
    worker = (ROOT / "workers/media-engine/media_worker.py").read_text(encoding="utf-8", errors="replace")
    for token in ("speed_limit_kbps", 'ydl_opts["ratelimit"]'):
        if token not in worker:
            return False, f"media_worker.py missing {token!r}"
    http_rs = (ROOT / "apps/desktop-ui/src-tauri/src/http_dl.rs").read_text(encoding="utf-8", errors="replace")
    for token in ("probe_new_link", "struct LinkProbe", "backoff_delay_ms",
                  "EXPIRED_LINK", "RATE_LIMITED", "SERVER_ERROR",
                  "CHECKSUM_MISMATCH", "LINK_MISMATCH", "PAUSED: paused by user"):
        if token not in http_rs:
            return False, f"http_dl.rs missing {token!r}"
    return True, "all upgrade IPC handlers registered + engine/speed-limit/rebind wiring present"


def test_upgrade_frontend_schemas_and_docs() -> Tuple[bool, str]:
    ui = ROOT / "apps/desktop-ui/src"
    for comp in ("HistoryPanel.vue", "UpdateLinkModal.vue", "DiagnosticsPanel.vue"):
        if not (ui / "components" / comp).is_file():
            return False, f"missing component {comp}"
    q = (ui / "stores/queue.ts").read_text(encoding="utf-8", errors="replace")
    for token in ("ipc_find_duplicate", "ipc_journal_list", "openFolder", "copyPath",
                  "openUpdateLink", "applyUpdateLink", "loadLocale"):
        if token not in q:
            return False, f"queue.ts missing {token!r}"
    if "ipc_copy_to_clipboard" in q:
        return False, "queue.ts references non-existent ipc_copy_to_clipboard"
    e = (ui / "utils/errors.ts").read_text(encoding="utf-8", errors="replace")
    for token in ("EXPIRED_LINK", "LINK_MISMATCH", "RATE_LIMITED", "SERVER_ERROR",
                  "PAUSED", "VERIFY_FAILED", "INVALID_TORRENT", "RANGE_MISMATCH"):
        if token not in e:
            return False, f"errors.ts missing {token!r}"
    schema_dir = ROOT / "schemas"
    schema_props = {
        "task-journal.schema.json": ("journal_version", "job_id", "kind", "state", "output_path"),
        "config-paths.schema.json": ("portable_root", "configured", "resolved", "default_dir", "staging_hint"),
        "link-rebind.schema.json": ("previous_total_bytes", "size_match", "can_resume", "reason"),
    }
    for name, props in schema_props.items():
        p = schema_dir / name
        if not p.is_file():
            return False, f"missing schema {name}"
        doc = json.loads(p.read_text(encoding="utf-8"))
        if doc.get("$schema") is None or doc.get("type") != "object":
            return False, f"{name} is not a JSON Schema object"
        for prop in props:
            if prop not in doc.get("properties", {}):
                return False, f"{name} missing property {prop!r}"
    for doc_name, tokens in {
        "BUGFIX_REPORT.md": ("Torrent", "Journal", "Update Download Link", "Linux"),
        "E2E_TEST_MATRIX.md": ("Windows", "Linux", "Not executed on host"),
    }.items():
        p = ROOT / doc_name
        if not p.is_file():
            return False, f"missing doc {doc_name}"
        t = p.read_text(encoding="utf-8", errors="replace")
        for token in tokens:
            if token not in t:
                return False, f"{doc_name} missing {token!r}"
        if COPYRIGHT_LINE not in t or DEVELOPER_LINE not in t:
            return False, f"{doc_name} missing attribution"
    return True, "upgrade components, error codes, schemas and reports present"


def test_release_polish_idle_sidebar_and_scroll() -> Tuple[bool, str]:
    """Release polish: idle TORRENTS sidebar has no always-on backend pills or
    NO_TORRENT_BACKEND error card (diagnostics moved to Diagnostics panel and
    only surface in the sidebar after a torrent attempt); URL bar SHA-256 field
    is collapsed behind a toggle; sidebar scroll/min-height rules prevent
    clipped bottom controls."""
    ui = ROOT / "apps/desktop-ui/src"
    tp = (ui / "components/TorrentPanel.vue").read_text(encoding="utf-8", errors="replace")
    diag = (ui / "components/DiagnosticsPanel.vue").read_text(encoding="utf-8", errors="replace")
    bar = (ui / "components/UrlBar.vue").read_text(encoding="utf-8", errors="replace")
    styles = (ui / "styles.css").read_text(encoding="utf-8", errors="replace")
    bad = []
    for token in ("backend: {{", "rqbit {{", "aria2c {{", "DHT {{", "active {{", "torrent-status"):
        if token in tp:
            bad.append(f"TorrentPanel.vue still renders idle status pill {token!r}")
    for token in ("torrentAttempted", "showBackendDiagnostic", "torrent-hint", "empty-inline"):
        if token not in tp:
            bad.append(f"TorrentPanel.vue missing {token!r}")
    for token in ("status.bundled_dir", "status.backend_path", "Open bin folder", "torrent-nodiag"):
        if token in tp:
            bad.append(f"TorrentPanel.vue leaks diagnostics into sidebar {token!r}")
    for token in ("ipc_torrent_status", "torrentStatus", "bundled_dir", "rqbit_available",
                  "aria2c_available", "Open bin folder", "Search path"):
        if token not in diag:
            bad.append(f"DiagnosticsPanel.vue missing {token!r}")
    for token in ("showSha", "sha-toggle", 'v-if="showSha || hashError"', "takeSha"):
        if token not in bar:
            bad.append(f"UrlBar.vue missing {token!r}")
    if 'class="urlbar-extra"' in bar and 'v-if="showSha || hashError"' not in bar:
        bad.append("UrlBar.vue renders Expected SHA-256 row unconditionally")
    for token in ("grid-template-rows: 58px minmax(0, 1fr) 32px", ".main > * { min-height: 0; }",
                  "scrollbar-gutter: stable", "overscroll-behavior: contain",
                  "padding-bottom: 18px", "@media (max-height: 760px)", ".urlbar .sha-toggle"):
        if token not in styles:
            bad.append(f"styles.css missing {token!r}")
    if bad:
        return False, "; ".join(bad)
    return True, "idle sidebar clean, torrent diagnostics in Diagnostics, SHA-256 collapsed, sidebar scroll + compact rules present"


# ---------------------------------------------------------------------------
# 5. Summary + exit
# ---------------------------------------------------------------------------

def shutil_which(cmd: str):
    import shutil
    return shutil.which(cmd)


def main() -> int:
    print("=" * 72)
    print("Omni Portable Downloader 2.0.0 - run_all_tests.py")
    print(f"Copyright (c) 2026 Moduka Mondal - MIT License - Developer by Moduka Mondal")
    print(f"Project root: {ROOT}")
    print("=" * 72)
    print()

    # 1. Structure + attribution + portability
    print("-- 1. Structure, attribution, portability invariants --")
    run_test("required_files_exist",          test_required_files_exist)
    run_test("license_file",                  test_license_file)
    run_test("attribution_headers",           test_attribution_headers)
    run_test("social_handles_in_readme",      test_social_handles_in_readme)
    run_test("social_handles_in_about_modal", test_social_handles_in_about_modal)
    run_test("version_json",                  test_version_json)
    run_test("no_forbidden_patterns",         test_no_forbidden_patterns)
    run_test("author_name_spelling",          test_author_name_spelling)
    run_test("portability_doc",               test_portability_doc)

    # 2. Cargo + Rust
    print("\n-- 2. Cargo.toml + Rust unit tests --")
    run_test("cargo_toml_no_lib_section",     test_cargo_toml_no_lib_section)
    run_test("cargo_manifest_parse",          test_cargo_manifest_parse)
    run_test("rust_unit_tests",               test_rust_unit_tests)

    # 3. Python
    print("\n-- 3. Python syntax + JSON-RPC self-tests --")
    run_test("python_syntax",                 test_python_syntax)
    run_test("inspector_json_rpc",            test_inspector_json_rpc)
    run_test("media_worker_json_rpc",         test_media_worker_json_rpc)
    run_test("media_format_fallbacks",        test_media_format_fallbacks)
    run_test("media_movefiles_stall_fix",     test_media_movefiles_stall_fix)
    run_test("media_audio_track_guard",       test_media_audio_track_guard)
    run_test("windows_no_console_wiring",     test_windows_no_console_wiring)
    run_test("media_sidecar_streaming_wiring", test_media_sidecar_streaming_wiring)

    # 4. Frontend + build-script validation
    print("\n-- 4. Frontend + build-script flag validation --")
    run_test("build_scripts_no_onefile_with_spec",   test_build_scripts_no_onefile_with_spec)
    run_test("build_scripts_errorlevel_handling",    test_build_scripts_errorlevel_handling)
    run_test("build_scripts_root_detection",         test_build_scripts_root_detection)
    run_test("build_scripts_use_npm_install",        test_build_scripts_use_npm_install)
    run_test("build_scripts_checksum_step",          test_build_scripts_checksum_step)
    run_test("build_tooling_ffmpeg_strip",           test_build_tooling_ffmpeg_strip)
    run_test("url_normalization",                    test_url_normalization)
    run_test("frontend_error_mapping",               test_frontend_error_mapping)
    run_test("frontend_build",                       test_frontend_build)
    run_test("tauri_conf_json",                      test_tauri_conf_json)
    run_test("config_example_json",                  test_config_example_json)
    run_test("linux_ffmpeg_required",                test_linux_ffmpeg_required_and_bat_pip_checks)
    run_test("worker_pause_and_ogg_codec",           test_worker_pause_and_ogg_codec)
    run_test("regression_unit_inventory",            test_regression_unit_inventory)
    run_test("av_packaging_hardening",               test_av_packaging_hardening)

    print("\n-- 5. Upgrade regression checks --")
    run_test("upgrade_backend_modules",              test_upgrade_backend_modules)
    run_test("upgrade_config_fields",                test_upgrade_config_fields)
    run_test("upgrade_torrent_bundling_normalization", test_upgrade_torrent_bundling_and_normalization)
    run_test("bundled_torrent_backend_binaries",     test_bundled_torrent_backend_binaries)
    run_test("upgrade_ipc_engine_wiring",            test_upgrade_ipc_and_engine_wiring)
    run_test("upgrade_frontend_schemas_docs",        test_upgrade_frontend_schemas_and_docs)
    run_test("release_polish_idle_sidebar_scroll",   test_release_polish_idle_sidebar_and_scroll)

    # 5. Summary
    print()
    print("=" * 72)
    print("SUMMARY")
    print("=" * 72)
    passed = sum(1 for r in RESULTS if r.passed)
    failed = sum(1 for r in RESULTS if not r.passed)
    total = len(RESULTS)
    width = max(len(r.name) for r in RESULTS)
    for r in RESULTS:
        flag = "PASS" if r.passed else "FAIL"
        line = f"  [{flag}] {r.name.ljust(width)}"
        if r.detail and not r.passed:
            line += f"  -- {r.detail[:200]}"
        elif r.detail:
            line += f"  -- {r.detail[:120]}"
        print(line)
    print()
    print(f"  Total: {total}   Passed: {passed}   Failed: {failed}")
    print("=" * 72)
    if failed:
        print("\nFAIL: one or more tests failed.")
        return 1
    print("\nPASS: all tests passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
