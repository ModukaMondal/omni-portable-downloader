#!/usr/bin/env bash
# ===========================================================================
# Omni Portable Downloader 2.0.0 - Linux x64 build script (bash version)
# Copyright (c) 2026 Moduka Mondal - MIT License - Developer by Moduka Mondal
# ===========================================================================
#
# Auto-detects the source root by looking for workers/media-engine/
# requirements.txt relative to this script. Works whether the script is:
#   * at the Complete Edition top level (source is in ./source-code)
#   * inside source-code/scripts/           (source is parent of scripts/)
#   * at the repo root                      (source is the script's dir)
#
# Requirements: Rust (rustup), Node 18+, Python 3.10+, ffmpeg+ffprobe
# (with libx264/aac/libmp3lame) on PATH or in
# apps/desktop-ui/src-tauri/resources/bin/, plus Tauri Linux prerequisites:
#   sudo apt install -y libwebkit2gtk-4.1-dev libssl-dev librsvg2-dev \
#     build-essential curl wget file
# ===========================================================================

set -euo pipefail

VERSION="2.0.0"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# --- 0. Auto-detect the source root ----------------------------------------
ROOT=""
for CAND in "$SCRIPT_DIR/source-code" "$SCRIPT_DIR/.." "$SCRIPT_DIR"; do
    if [[ -f "$CAND/workers/media-engine/requirements.txt" ]]; then
        ROOT="$(cd "$CAND" && pwd)"
        break
    fi
done

if [[ -z "$ROOT" ]]; then
    echo "ERROR: Could not locate the source tree." >&2
    echo "Looked for workers/media-engine/requirements.txt relative to:" >&2
    echo "  $SCRIPT_DIR/source-code/" >&2
    echo "  $SCRIPT_DIR/../" >&2
    echo "  $SCRIPT_DIR/" >&2
    echo "" >&2
    echo "Place build_linux.sh inside the source-code/ folder, or at the" >&2
    echo "Complete Edition top level next to source-code/, then run it again." >&2
    exit 1
fi

OUT="$ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64"
BIN="$OUT/bin"
FF_SRC="$ROOT/apps/desktop-ui/src-tauri/resources/bin"

echo "== Omni Portable Downloader $VERSION - Linux build =="
echo "Source root: $ROOT"
echo "Output:      $OUT"
echo ""

# --- 0b. Pre-flight checks ---------------------------------------------------
command -v cargo >/dev/null 2>&1 || { echo "ERROR: cargo not found. Install Rust from https://rustup.rs" >&2; exit 1; }
command -v node   >/dev/null 2>&1 || { echo "ERROR: node not found. Install Node 18+ from https://nodejs.org" >&2; exit 1; }
command -v python3 >/dev/null 2>&1 || { echo "ERROR: python3 not found. Install Python 3.10+." >&2; exit 1; }
if ! cargo --version >/dev/null 2>&1; then
    echo "ERROR: cargo is on PATH but the active Rust toolchain cannot run. Repair with: rustup toolchain install stable --profile minimal && rustup default stable" >&2
    exit 1
fi
if ! rustc --version >/dev/null 2>&1; then
    echo "ERROR: rustc is not runnable in the active Rust toolchain. Run: rustup default stable" >&2
    exit 1
fi

if ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
    echo "WARNING: webkit2gtk-4.1 not found. On Debian/Ubuntu:" >&2
    echo "  sudo apt install -y libwebkit2gtk-4.1-dev libssl-dev librsvg2-dev build-essential" >&2
    echo "The Tauri build will fail until this is installed." >&2
fi

# --- 1. Clean + scaffold ----------------------------------------------------
echo "[1/6] Cleaning and scaffolding output folder"
rm -rf "$ROOT/dist"
mkdir -p "$OUT" "$BIN"
for d in downloads torrents logs tmp webview journal quarantine profiles locales manifests diagnostics tmp/omni-staging; do
    mkdir -p "$OUT/data/$d"
done

# --- 2. Build the Python media worker sidecar -------------------------------
echo "[2/6] Building media_worker sidecar (PyInstaller)"
pushd "$ROOT/workers/media-engine" >/dev/null
python3 -m pip install --upgrade pip
python3 -m pip install -r requirements.txt
pyinstaller media_worker.spec --noconfirm \
    --distpath "$BIN" --workpath /tmp/opd_pyinst
if [[ ! -x "$BIN/media_worker/media_worker" ]]; then
    echo "ERROR: PyInstaller did not produce $BIN/media_worker/media_worker" >&2
    exit 1
fi
if [[ ! -d "$BIN/media_worker/_internal" ]]; then
    echo "ERROR: PyInstaller onedir support folder missing: $BIN/media_worker/_internal" >&2
    exit 1
fi
popd >/dev/null

# --- 3. Bundle ffmpeg / ffprobe + verify codecs ----------------------------
echo "[3/6] Bundling ffmpeg / ffprobe"
if [[ -x "$FF_SRC/ffmpeg" ]];  then cp "$FF_SRC/ffmpeg"  "$BIN/ffmpeg";  fi
if [[ -x "$FF_SRC/ffprobe" ]]; then cp "$FF_SRC/ffprobe" "$BIN/ffprobe"; fi

if [[ ! -x "$BIN/ffmpeg" ]]  && command -v ffmpeg  >/dev/null 2>&1; then cp "$(command -v ffmpeg)"  "$BIN/ffmpeg";  fi
if [[ ! -x "$BIN/ffprobe" ]] && command -v ffprobe >/dev/null 2>&1; then cp "$(command -v ffprobe)" "$BIN/ffprobe"; fi
chmod +x "$BIN"/* 2>/dev/null || true

if [[ -x "$BIN/ffmpeg" ]]; then
    encoders="$("$BIN/ffmpeg" -hide_banner -encoders 2>&1 || true)"
    for codec in libx264 aac libmp3lame; do
        if ! echo "$encoders" | grep -q "$codec"; then
            echo "WARNING: ffmpeg is missing encoder: $codec" >&2
        fi
    done
fi

if [[ ! -x "$BIN/ffmpeg" ]]; then
    echo "ERROR: ffmpeg is required - without it separate video+audio streams cannot be merged." >&2
    echo "Place an executable ffmpeg in $BIN/ (or $FF_SRC/) or install it on PATH, then re-run." >&2
    exit 1
fi
if [[ ! -x "$BIN/ffprobe" ]]; then
    echo "ERROR: ffprobe is required - the worker verifies every download has an audio track." >&2
    echo "Place an executable ffprobe in $BIN/ (or $FF_SRC/) or install it on PATH, then re-run." >&2
    exit 1
fi

# --- 3b. Bundle torrent backends (rqbit / aria2c) into bin/ ---------------
# Runtime lookup checks <portable root>/bin first, then PATH. rqbit 9.1.0 is
# shipped in resources/bin and is REQUIRED: a build without a backend fails
# here instead of producing a dist where every magnet/.torrent job reports
# NO_TORRENT_BACKEND.
if [[ -x "$FF_SRC/rqbit" ]]; then cp "$FF_SRC/rqbit" "$BIN/rqbit"; chmod +x "$BIN/rqbit"; fi
if [[ -x "$FF_SRC/aria2c" ]]; then cp "$FF_SRC/aria2c" "$BIN/aria2c"; chmod +x "$BIN/aria2c"; fi
if [[ -f "$FF_SRC/RQbit-LICENSE.txt" ]]; then cp "$FF_SRC/RQbit-LICENSE.txt" "$BIN/RQbit-LICENSE.txt"; fi
if [[ ! -x "$BIN/rqbit" ]] && command -v rqbit >/dev/null 2>&1; then cp "$(command -v rqbit)" "$BIN/rqbit"; chmod +x "$BIN/rqbit"; fi
if [[ ! -x "$BIN/aria2c" ]] && command -v aria2c >/dev/null 2>&1; then cp "$(command -v aria2c)" "$BIN/aria2c"; chmod +x "$BIN/aria2c"; fi
if [[ -x "$BIN/rqbit" ]]; then echo "Bundled rqbit -> $BIN/rqbit"; fi
if [[ -x "$BIN/aria2c" ]]; then echo "Bundled aria2c -> $BIN/aria2c"; fi
if [[ ! -x "$BIN/rqbit" && ! -x "$BIN/aria2c" ]]; then
    echo "ERROR: no torrent backend bundled - rqbit from $FF_SRC/ is required." >&2
    echo "Restore resources/bin/rqbit in the source tree and re-run." >&2
    exit 1
fi

# --- 4. Build the Vue frontend ---------------------------------------------
echo "[4/6] Building Vue 3 frontend"
pushd "$ROOT/apps/desktop-ui" >/dev/null
npm install
npm run build
popd >/dev/null

# --- 5. Build the Tauri binary ---------------------------------------------
echo "[5/6] Building Tauri binary (release)"
pushd "$ROOT/apps/desktop-ui/src-tauri" >/dev/null
cargo build --release --features custom-protocol
BIN_PATH="$ROOT/apps/desktop-ui/src-tauri/target/release/omni-portable-downloader"
if [[ ! -x "$BIN_PATH" ]]; then
    echo "ERROR: Tauri binary not found at $BIN_PATH" >&2
    exit 1
fi
cp "$BIN_PATH" "$OUT/omni-portable-downloader"
chmod +x "$OUT/omni-portable-downloader"
popd >/dev/null

# --- 6. Copy docs + config + version + checksums --------------------------
echo "[6/6] Writing version + checksums"
cp "$ROOT/LICENSE"            "$OUT/"
cp "$ROOT/README.md"          "$OUT/"
cp "$ROOT/PORTABILITY.md"     "$OUT/"
cp "$ROOT/CHANGELOG.md"       "$OUT/"
cp "$ROOT/config.example.json" "$OUT/"
cp "$ROOT/AV-EXCLUSIONS.md"    "$OUT/"

echo "[]" > "$OUT/data/queue.json"

cat > "$OUT/version.json" <<EOF
{
  "version": "$VERSION",
  "platform": "linux-x64",
  "channel": "stable",
  "built_by": "Moduka Mondal",
  "license": "MIT",
  "copyright": "Copyright (c) 2026 Moduka Mondal"
}
EOF

(
  cd "$OUT"
  find . -type f -print0 | sort -z | while IFS= read -r -d '' f; do
    sha="$(sha256sum "$f" | awk '{print $1}')"
    rel="${f#./}"
    printf '%s  %s\n' "$sha" "$rel"
  done
) > "$OUT/checksums.sha256"

echo "Packaging tar.gz + zip..."
tar -C "$ROOT/dist" -czf \
    "$ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64.tar.gz" \
    "OmniPortableDownloader-$VERSION-linux-x64"

( cd "$ROOT/dist" && zip -qr \
    "OmniPortableDownloader-$VERSION-linux-x64.zip" \
    "OmniPortableDownloader-$VERSION-linux-x64" )

echo ""
echo "== Build complete =="
echo "  Portable folder: $OUT"
echo "  tar.gz:          $ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64.tar.gz"
echo "  zip:             $ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64.zip"
echo ""
echo "SHA-256 of the tar.gz:"
sha256sum "$ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64.tar.gz" | awk '{print $1}'
echo "SHA-256 of the zip:"
sha256sum "$ROOT/dist/OmniPortableDownloader-$VERSION-linux-x64.zip" | awk '{print $1}'
