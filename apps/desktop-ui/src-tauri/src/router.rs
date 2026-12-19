// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// router.rs - Universal Input Router.
//
// Classifies a raw URL/string into one of three download routes:
//   1. TorrentOrMagnet       -> librqbit
//   2. DirectChunkedHttp      -> http_dl.rs (multi-chunk, resumable, SHA-256)
//   3. MediaPlatformExtractor -> sidecar media_worker (yt-dlp + ffmpeg)
//
// The classification is conservative: anything that isn't obviously a torrent
// or a direct file URL is sent to the media extractor, which can decide for
// itself whether a URL is actually supported. Every input is normalized first
// so a glued paste such as
//   https://www.youtube.com/watch?v=IDhttps://www.youtube.com/watch?v=ID
// collapses to the first single URL and never reaches a downloader.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadRoute {
    TorrentOrMagnet,
    DirectChunkedHttp,
    MediaPlatformExtractor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassifyResult {
    pub route: DownloadRoute,
    pub normalized_url: String,
    pub reason: String,
}

/// Reduce arbitrary clipboard text to one clean link.
///
/// Steps mirror apps/desktop-ui/src/utils/url.ts:
///   1. trim + strip wrapping quotes/brackets,
///   2. keep the first whitespace-delimited token,
///   3. cut at a second embedded scheme unless it follows a query delimiter
///      (`= & ? / % : @ +`) so a URL embedded in a query parameter survives,
///   4. collapse an exact doubled paste ("URLURL" -> "URL").
pub fn normalize_url(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    s = s
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .to_string();
    if s.is_empty() {
        return s;
    }
    if let Some(tok) = s.split_whitespace().next() {
        s = tok.to_string();
    }

    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let schemes: [&str; 4] = ["https://", "http://", "magnet:?", "ftp://"];
    let mut seen_first = false;
    let mut cut_at: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched_len: Option<usize> = None;
        for sc in &schemes {
            if bytes[i..].starts_with(sc.as_bytes()) {
                matched_len = Some(sc.len());
                break;
            }
        }
        if let Some(slen) = matched_len {
            if !seen_first {
                seen_first = true;
                i += slen;
                continue;
            }
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let embedded = matches!(
                prev,
                b'=' | b'&' | b'?' | b'/' | b'%' | b':' | b'@' | b'+'
            );
            if !embedded {
                cut_at = Some(i);
                break;
            }
            i += slen;
            continue;
        }
        i += 1;
    }
    if let Some(idx) = cut_at {
        if s.is_char_boundary(idx) {
            s.truncate(idx);
        }
    }

    for _ in 0..4 {
        let n = s.len();
        if n < 8 || n % 2 != 0 {
            break;
        }
        let half = n / 2;
        if s.is_char_boundary(half) && s[..half] == s[half..] {
            s.truncate(half);
        } else {
            break;
        }
    }
    s.trim().to_string()
}

pub fn detect_route(raw_url: &str) -> DownloadRoute {
    let normalized = normalize_url(raw_url);
    let lower = normalized.to_lowercase();
    let trimmed = lower.as_str();
    // Query strings and fragments must not hide a .torrent path or a direct
    // file extension (e.g. /file.torrent?token=abc or /big.zip#part1).
    let path_part = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed);

    if trimmed.starts_with("magnet:?") || path_part.ends_with(".torrent") {
        return DownloadRoute::TorrentOrMagnet;
    }

    let direct_extensions = [
        ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz",
        ".exe", ".msi", ".iso", ".dmg", ".deb", ".rpm", ".appimage",
        ".apk", ".pdf", ".bin", ".img", ".toast", ".vhd", ".vhdx",
    ];
    if direct_extensions.iter().any(|ext| path_part.ends_with(ext)) {
        return DownloadRoute::DirectChunkedHttp;
    }

    DownloadRoute::MediaPlatformExtractor
}

/// Lexically normalize a path (resolve `.` and `..` without touching disk).
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

/// Validate and resolve the output path reported by the media worker.
///
/// This is the path the UI stores as `outPath` when a job reaches
/// `completed`. Rules:
///   * empty -> error;
///   * relative paths resolve against the portable root;
///   * the normalized path must stay inside `<root>/data/downloads` (no
///     `..` traversal or absolute path outside the tree);
///   * the file must exist and be non-empty (a 0-byte leftover is a failed
///     MoveFiles, not a finished download).
///
/// Returning `Err` makes sidecar.rs turn the result into a visible error
/// with the path logged to data/logs/media_errors.log instead of letting a
/// job hang or claim completion for a file that is not on disk.
/// Test-only default-root wrapper; production callers use
/// [`resolve_media_output_in`] with the configurable download directory.
#[cfg(test)]
pub fn resolve_media_output(root: &Path, reported: &str) -> Result<PathBuf, String> {
    let downloads = normalize_path(&root.join("data").join("downloads"));
    resolve_media_output_in(root, &downloads, reported)
}

/// Configurable-destination variant: media jobs honour `download_directory`
/// (including an absolute external drive/mount), so containment is checked
/// against the resolved download root rather than always data/downloads.
pub fn resolve_media_output_in(
    root: &Path,
    downloads_root: &Path,
    reported: &str,
) -> Result<PathBuf, String> {
    let raw = reported.trim();
    if raw.is_empty() {
        return Err("media worker reported an empty output path".into());
    }
    let downloads = normalize_path(downloads_root);
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let normalized = normalize_path(&joined);

    // Component-wise containment on the normalized paths. Lowercasing both
    // strings would wrongly accept /Root/Data/Downloads on case-sensitive
    // Linux/macOS paths where that is a different directory.
    let inside = normalized.starts_with(&downloads) && normalized != downloads;
    if !inside {
        return Err(format!(
            "media output path is outside data/downloads (configured download dir {}): {}",
            downloads.display(),
            normalized.display()
        ));
    }
    match std::fs::metadata(&normalized) {
        Ok(meta) if meta.is_file() => {
            if meta.len() == 0 {
                Err(format!(
                    "media output file is empty (incomplete move): {}",
                    normalized.display()
                ))
            } else {
                Ok(normalized)
            }
        }
        Ok(_) => Err(format!(
            "media output path is not a file: {}",
            normalized.display()
        )),
        Err(e) => Err(format!(
            "media output file missing after completed status: {} ({e})",
            normalized.display()
        )),
    }
}

#[tauri::command]
pub fn ipc_classify_url(url: String) -> ClassifyResult {
    let normalized = normalize_url(&url);
    let route = detect_route(&normalized);
    let reason = match route {
        DownloadRoute::TorrentOrMagnet => "matched magnet:/ .torrent".into(),
        DownloadRoute::DirectChunkedHttp => "matched direct file extension".into(),
        DownloadRoute::MediaPlatformExtractor => "default route - media extractor".into(),
    };
    ClassifyResult {
        route,
        normalized_url: normalized,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_magnet() {
        assert_eq!(
            detect_route("magnet:?xt=urn:btih:abcd"),
            DownloadRoute::TorrentOrMagnet
        );
    }

    #[test]
    fn classifies_torrent_file() {
        assert_eq!(
            detect_route("https://example.com/file.torrent"),
            DownloadRoute::TorrentOrMagnet
        );
    }

    #[test]
    fn classifies_direct_zip() {
        assert_eq!(
            detect_route("https://example.com/big.zip?token=1"),
            DownloadRoute::DirectChunkedHttp
        );
    }

    #[test]
    fn classifies_torrent_with_query_or_fragment() {
        assert_eq!(
            detect_route("https://example.com/file.torrent?token=abc"),
            DownloadRoute::TorrentOrMagnet
        );
        assert_eq!(
            detect_route("https://example.com/file.torrent#frag"),
            DownloadRoute::TorrentOrMagnet
        );
        assert_eq!(
            detect_route("https://example.com/archive.zip#part"),
            DownloadRoute::DirectChunkedHttp
        );
    }

    #[test]
    fn classifies_youtube_as_media() {
        assert_eq!(
            detect_route("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            DownloadRoute::MediaPlatformExtractor
        );
    }

    #[test]
    fn normalizes_concatenated_youtube_url() {
        let doubled = "https://www.youtube.com/watch?v=abc123XYZ_9\
                        https://www.youtube.com/watch?v=abc123XYZ_9";
        assert_eq!(
            normalize_url(doubled),
            "https://www.youtube.com/watch?v=abc123XYZ_9"
        );
    }

    #[test]
    fn normalizes_whitespace_and_quotes() {
        assert_eq!(
            normalize_url("  \"https://youtu.be/abc\"  "),
            "https://youtu.be/abc"
        );
        assert_eq!(
            normalize_url("https://a.example/1\nhttps://b.example/2"),
            "https://a.example/1"
        );
        assert_eq!(normalize_url("   "), "");
    }

    #[test]
    fn keeps_url_embedded_in_query_value() {
        let url = "https://example.com/redirect?to=https://other.example/page";
        assert_eq!(normalize_url(url), url);
    }

    #[test]
    fn collapses_repeated_halves() {
        assert_eq!(
            normalize_url("https://example.com/xhttps://example.com/x"),
            "https://example.com/x"
        );
        assert_eq!(normalize_url("abcdefghabcdefgh"), "abcdefgh");
    }

    #[test]
    fn doubles_magnet_collapses() {
        let one = "magnet:?xt=urn:btih:0123456789abcdef";
        let doubled = format!("{one}{one}");
        assert_eq!(normalize_url(&doubled), one);
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omni-router-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data").join("downloads")).unwrap();
        dir
    }

    #[test]
    fn resolve_media_output_accepts_absolute_file_inside_downloads() {
        let root = temp_root("abs");
        let file = root.join("data").join("downloads").join("clip [abc].mp4");
        std::fs::write(&file, b"0123456789").unwrap();
        let got = resolve_media_output(&root, file.to_string_lossy().as_ref()).unwrap();
        assert_eq!(got, normalize_path(&file));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_media_output_accepts_relative_path() {
        let root = temp_root("rel");
        let file = root.join("data").join("downloads").join("song.mp3");
        std::fs::write(&file, b"1234").unwrap();
        let got = resolve_media_output(&root, "data/downloads/song.mp3").unwrap();
        assert_eq!(got, normalize_path(&file));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_media_output_rejects_missing_empty_and_escapes() {
        let root = temp_root("bad");
        let downloads = root.join("data").join("downloads");
        // missing
        let missing = downloads.join("nope.mp4");
        assert!(resolve_media_output(&root, missing.to_string_lossy().as_ref())
            .unwrap_err()
            .contains("missing"));
        // empty
        let empty = downloads.join("empty.mp4");
        std::fs::write(&empty, b"").unwrap();
        assert!(resolve_media_output(&root, empty.to_string_lossy().as_ref())
            .unwrap_err()
            .contains("empty"));
        // traversal out of downloads
        let outside = root.join("data").join("tmp").join("stuck.mp4");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, b"data").unwrap();
        let sneaky = format!("{}/../tmp/stuck.mp4", downloads.display());
        assert!(resolve_media_output(&root, &sneaky)
            .unwrap_err()
            .contains("outside data/downloads"));
        // absolute path outside the tree
        assert!(resolve_media_output(&root, outside.to_string_lossy().as_ref())
            .unwrap_err()
            .contains("outside data/downloads"));
        // directory, not a file
        assert!(resolve_media_output(&root, downloads.to_string_lossy().as_ref()).is_err());
        // empty report
        assert!(resolve_media_output(&root, "   ").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_media_output_in_accepts_external_download_root() {
        let root = temp_root("customroot");
        let external = std::env::temp_dir().join(format!("omni-router-extdrive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&external);
        std::fs::create_dir_all(&external).unwrap();
        let file = external.join("movie.mp4");
        std::fs::write(&file, b"bytes").unwrap();
        let got = resolve_media_output_in(&root, &external, file.to_string_lossy().as_ref()).unwrap();
        assert_eq!(got, normalize_path(&file));
        // A file inside the default data/downloads is now outside the custom root.
        let default_file = root.join("data").join("downloads").join("old.mp4");
        std::fs::create_dir_all(default_file.parent().unwrap()).unwrap();
        std::fs::write(&default_file, b"bytes").unwrap();
        assert!(resolve_media_output_in(&root, &external, default_file.to_string_lossy().as_ref())
            .unwrap_err()
            .contains("outside data/downloads"));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&external);
    }
}
