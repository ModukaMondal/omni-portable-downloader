// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// integrity.rs - post-download verification, quarantine, one-click FFmpeg
// presets and magnet URI verification.
//
// Quarantine: any completed artifact whose SHA-256 does not match the expected
// digest (or that a backend marked corrupt) is moved into ./data/quarantine/
// with a sidecar JSON reason file. It never stays in the downloads folder and
// never overwrites a good file.
//
// FFmpeg presets: remux / audio extraction / metadata / subtitle extraction,
// executed with the same hidden-console policy as every other child process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::config::PortaConfigState;
use crate::http_dl::sha256_of_file;
use crate::paths::{sanitize_component, unique_destination};
use crate::reveal::resolve_program;

// ---------------------------------------------------------------------------
// Quarantine + verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantineReason {
    pub original_path: String,
    pub quarantined_path: String,
    pub reason: String,
    pub sha256: Option<String>,
    pub expected_sha256: Option<String>,
    pub quarantined_at: u64,
}

/// Move a suspicious/corrupt artifact into ./data/quarantine/ and write a
/// reason sidecar. Same-volume rename first, copy+delete fallback.
pub fn quarantine_file(
    root: &Path,
    path: &Path,
    reason: &str,
    sha256: Option<&str>,
    expected_sha256: Option<&str>,
) -> Result<PathBuf, String> {
    let dir = root.join("data").join("quarantine");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create quarantine dir: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_component)
        .unwrap_or_else(|| "artifact".into());
    let tag = sanitize_component(reason);
    let ts = crate::journal::unix_now();
    let mut dest = dir.join(format!("{name}.{ts}.{tag}"));
    if dest.exists() {
        dest = unique_destination(&dir, &format!("{name}.{ts}.{tag}.{}", std::process::id()));
    }
    if let Err(first) = std::fs::rename(path, &dest) {
        std::fs::copy(path, &dest)
            .map_err(|e| format!("quarantine move failed ({} -> {}): {first}; copy: {e}", path.display(), dest.display()))?;
        std::fs::remove_file(path).map_err(|e| format!("quarantine source cleanup failed: {e}"))?;
    }
    let info = QuarantineReason {
        original_path: path.to_string_lossy().into_owned(),
        quarantined_path: dest.to_string_lossy().into_owned(),
        reason: reason.to_string(),
        sha256: sha256.map(String::from),
        expected_sha256: expected_sha256.map(String::from),
        quarantined_at: ts,
    };
    let sidecar = dest.with_extension("reason.json");
    let _ = crate::config::atomic_write_json(&sidecar, &info);
    Ok(dest)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityOutcome {
    pub path: String,
    pub sha256: String,
    pub verified: bool,
    pub quarantined_path: Option<String>,
    pub message: Option<String>,
}

/// Compute the SHA-256 of `path` and compare with `expected`. On mismatch the
/// file is quarantined and `quarantined_path` is returned instead of `path`.
pub fn verify_and_quarantine(
    root: &Path,
    path: &Path,
    expected_sha256: Option<&str>,
) -> Result<IntegrityOutcome, String> {
    let sha = sha256_of_file(path)?;
    let expected = expected_sha256
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    match expected {
        None => Ok(IntegrityOutcome {
            path: path.to_string_lossy().into_owned(),
            sha256: sha,
            verified: true,
            quarantined_path: None,
            message: None,
        }),
        Some(exp) if exp == sha.to_ascii_lowercase() => Ok(IntegrityOutcome {
            path: path.to_string_lossy().into_owned(),
            sha256: sha,
            verified: true,
            quarantined_path: None,
            message: None,
        }),
        Some(exp) => {
            let q = quarantine_file(root, path, "checksum_mismatch", Some(&sha), Some(&exp))?;
            Ok(IntegrityOutcome {
                path: path.to_string_lossy().into_owned(),
                sha256: sha.clone(),
                verified: false,
                quarantined_path: Some(q.to_string_lossy().into_owned()),
                message: Some(format!(
                    "SHA-256 mismatch: expected {exp}, got {sha}; file moved to quarantine"
                )),
            })
        }
    }
}

#[tauri::command]
pub fn ipc_verify_file(
    state: State<'_, PortaConfigState>,
    path: String,
    expected_sha256: Option<String>,
) -> Result<IntegrityOutcome, String> {
    let p = Path::new(&path);
    if !p.is_file() {
        return Err(format!("file not found: {path}"));
    }
    verify_and_quarantine(&state.root, p, expected_sha256.as_deref())
}

// ---------------------------------------------------------------------------
// FFmpeg one-click presets
// ---------------------------------------------------------------------------

pub const PRESET_NAMES: [&str; 8] = [
    "remux_mp4",
    "remux_mkv",
    "audio_mp3",
    "audio_wav",
    "audio_flac",
    "audio_aac",
    "metadata_strip",
    "subtitle_srt",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetResult {
    pub preset: String,
    pub input: String,
    pub output: String,
    pub bytes: u64,
    pub message: String,
}

/// Output extension and destination filename for a preset.
pub fn preset_output_name(preset: &str, input: &Path) -> Result<String, String> {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_component)
        .unwrap_or_else(|| "media".into());
    let name = match preset {
        "remux_mp4" => format!("{stem}.remux.mp4"),
        "remux_mkv" => format!("{stem}.remux.mkv"),
        "audio_mp3" => format!("{stem}.mp3"),
        "audio_wav" => format!("{stem}.wav"),
        "audio_flac" => format!("{stem}.flac"),
        "audio_aac" => format!("{stem}.m4a"),
        "metadata_strip" => format!("{stem}.clean.{}", input.extension().and_then(|e| e.to_str()).unwrap_or("bin")),
        "subtitle_srt" => format!("{stem}.srt"),
        _ => return Err(format!("unknown preset: {preset} (known: {})", PRESET_NAMES.join(", "))),
    };
    Ok(name)
}

/// Pure argument builder (excluding the leading `-y` and program name).
pub fn preset_args(preset: &str, input: &Path, output: &Path) -> Result<Vec<String>, String> {
    let i = input.to_string_lossy().into_owned();
    let o = output.to_string_lossy().into_owned();
    let args: Vec<String> = match preset {
        "remux_mp4" => vec!["-i".into(), i, "-c".into(), "copy".into(), "-movflags".into(), "+faststart".into(), o],
        "remux_mkv" => vec!["-i".into(), i, "-c".into(), "copy".into(), o],
        "audio_mp3" => vec!["-i".into(), i, "-vn".into(), "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "320k".into(), o],
        "audio_wav" => vec!["-i".into(), i, "-vn".into(), "-c:a".into(), "pcm_s16le".into(), o],
        "audio_flac" => vec!["-i".into(), i, "-vn".into(), "-c:a".into(), "flac".into(), o],
        "audio_aac" => vec!["-i".into(), i, "-vn".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "256k".into(), "-movflags".into(), "+faststart".into(), o],
        "metadata_strip" => vec!["-i".into(), i, "-map".into(), "0".into(), "-map_metadata".into(), "-1".into(), "-c".into(), "copy".into(), o],
        "subtitle_srt" => vec!["-i".into(), i, "-map".into(), "0:s:0?".into(), "-c:s".into(), "srt".into(), o],
        _ => return Err(format!("unknown preset: {preset} (known: {})", PRESET_NAMES.join(", "))),
    };
    Ok(args)
}

pub fn find_ffmpeg(root: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("OMNI_FFMPEG_DIR") {
        candidates.push(Path::new(&dir).join(exe));
        candidates.push(Path::new(&dir).join("ffmpeg").join(exe));
    }
    candidates.push(root.join("bin").join("ffmpeg").join(exe));
    candidates.push(root.join("bin").join(exe));
    if let Some(p) = resolve_program("ffmpeg") {
        candidates.push(p);
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn run_preset(
    root: &Path,
    input: &Path,
    preset: &str,
    output_dir: Option<&Path>,
) -> Result<PresetResult, String> {
    if !input.is_file() {
        return Err(format!("input file not found: {}", input.display()));
    }
    let ffmpeg = find_ffmpeg(root).ok_or_else(|| {
        "ffmpeg not found in bin/, OMNI_FFMPEG_DIR or PATH".to_string()
    })?;
    let out_name = preset_output_name(preset, input)?;
    let out_dir = output_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| input.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| root.to_path_buf()));
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create preset output dir: {e}"))?;
    let output = unique_destination(&out_dir, &out_name);
    let args = preset_args(preset, input, &output)?;
    let mut cmd = Command::new(&ffmpeg);
    cmd.arg("-y").arg("-hide_banner").arg("-loglevel").arg("error");
    cmd.args(&args);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    crate::hide_console(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run ffmpeg ({}): {e}", ffmpeg.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let clipped: String = stderr.chars().take(600).collect();
        let _ = std::fs::remove_file(&output);
        return Err(format!("ffmpeg preset {preset} failed ({}): {clipped}", out.status));
    }
    let bytes = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
    if bytes == 0 {
        let _ = std::fs::remove_file(&output);
        return Err(format!("ffmpeg preset {preset} produced an empty file"));
    }
    Ok(PresetResult {
        preset: preset.to_string(),
        input: input.to_string_lossy().into_owned(),
        output: output.to_string_lossy().into_owned(),
        bytes,
        message: format!("preset {preset} finished"),
    })
}

#[tauri::command]
pub fn ipc_ffmpeg_preset(
    state: State<'_, PortaConfigState>,
    input: String,
    preset: String,
    output_dir: Option<String>,
) -> Result<PresetResult, String> {
    let input_path = Path::new(&input);
    let resolved_input = if input_path.is_absolute() {
        input_path.to_path_buf()
    } else {
        state.root.join(input_path)
    };
    let resolved_out = output_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let p = Path::new(s);
            if p.is_absolute() { p.to_path_buf() } else { state.root.join(p) }
        });
    run_preset(&state.root, &resolved_input, &preset, resolved_out.as_deref())
}

// ---------------------------------------------------------------------------
// Magnet URI verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MagnetInfo {
    pub uri: String,
    /// 40-char lowercase hex BitTorrent info-hash when present.
    pub btih_hex: Option<String>,
    pub display_name: Option<String>,
    pub trackers: Vec<String>,
    pub valid: bool,
    pub problem: Option<String>,
}

/// Decode RFC 4648 base32 (case-insensitive, no padding required).
pub fn base32_decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .collect::<String>()
        .to_ascii_uppercase();
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for ch in clean.chars() {
        let val = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            '2'..='7' => ch as u32 - '2' as u32 + 26,
            _ => return Err(format!("invalid base32 character: {ch}")),
        };
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse and validate a magnet URI: an `xt=urn:btih:` info-hash is required
/// (40-char hex or 32-char base32). Returns a structured report instead of a
/// bare bool so the UI can show exactly what was wrong.
pub fn parse_magnet(uri: &str) -> MagnetInfo {
    let trimmed = uri.trim();
    let mut info = MagnetInfo {
        uri: trimmed.to_string(),
        btih_hex: None,
        display_name: None,
        trackers: Vec::new(),
        valid: false,
        problem: None,
    };
    if !trimmed.to_ascii_lowercase().starts_with("magnet:?") {
        info.problem = Some("not a magnet:? URI".into());
        return info;
    }
    let query = &trimmed[8..];
    let mut raw_btih: Option<String> = None;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let key = k.to_ascii_lowercase();
        let value = percent_decode(v);
        match key.as_str() {
            "xt" | "xt.1" => {
                let lower = value.to_ascii_lowercase();
                if let Some(hash) = lower.strip_prefix("urn:btih:") {
                    raw_btih = Some(hash.trim().to_string());
                }
            }
            "dn" => info.display_name = Some(value),
            "tr" => {
                if !value.is_empty() {
                    info.trackers.push(value);
                }
            }
            _ => {}
        }
    }
    match raw_btih {
        None => {
            info.problem = Some("missing xt=urn:btih: info-hash".into());
        }
        Some(h) => {
            if h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit()) {
                info.btih_hex = Some(h.to_ascii_lowercase());
                info.valid = true;
            } else if h.len() == 32 {
                match base32_decode(&h) {
                    Ok(bytes) if bytes.len() == 20 => {
                        info.btih_hex = Some(hex::encode(bytes));
                        info.valid = true;
                    }
                    Ok(_) => info.problem = Some("base32 info-hash did not decode to 20 bytes".into()),
                    Err(e) => info.problem = Some(format!("invalid base32 info-hash: {e}")),
                }
            } else {
                info.problem = Some(format!(
                    "info-hash must be 40 hex or 32 base32 characters (got {} chars)",
                    h.len()
                ));
            }
        }
    }
    info
}

#[tauri::command]
pub fn ipc_verify_magnet(uri: String) -> MagnetInfo {
    parse_magnet(&uri)
}

/// Compare two magnet URIs by their decoded info-hash (hex or base32 forms of
/// the same torrent match).
pub fn magnet_matches(a: &str, b: &str) -> bool {
    match (parse_magnet(a).btih_hex, parse_magnet(b).btih_hex) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(&y),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_args_and_names_cover_every_preset() {
        let input = Path::new("/videos/clip.mp4");
        let output = Path::new("/videos/out.bin");
        for p in PRESET_NAMES {
            let args = preset_args(p, input, output).unwrap();
            assert_eq!(args.first().map(String::as_str), Some("-i"));
            assert!(preset_output_name(p, input).is_ok());
            assert!(args.contains(&"-vn".to_string()) || !p.starts_with("audio_"));
        }
        assert!(preset_args("nope", input, output).is_err());
        assert_eq!(preset_output_name("audio_mp3", input).unwrap(), "clip.mp3");
        assert_eq!(preset_output_name("remux_mkv", input).unwrap(), "clip.remux.mkv");
        assert_eq!(preset_output_name("subtitle_srt", input).unwrap(), "clip.srt");
        assert!(preset_args("audio_flac", input, output).unwrap().contains(&"flac".to_string()));
    }

    #[test]
    fn quarantine_moves_file_and_writes_reason() {
        let root = std::env::temp_dir().join(format!("omni-quarantine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dl = root.join("downloads");
        std::fs::create_dir_all(&dl).unwrap();
        let bad = dl.join("corrupt.zip");
        std::fs::write(&bad, b"not the right bytes").unwrap();
        let q = quarantine_file(&root, &bad, "checksum_mismatch", Some("aaa"), Some("bbb")).unwrap();
        assert!(!bad.exists());
        assert!(q.is_file());
        assert!(q.starts_with(root.join("data").join("quarantine")));
        let sidecar = q.with_extension("reason.json");
        let reason: QuarantineReason = serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(reason.reason, "checksum_mismatch");
        assert_eq!(reason.expected_sha256.as_deref(), Some("bbb"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn verify_and_quarantine_handles_match_and_mismatch() {
        let root = std::env::temp_dir().join(format!("omni-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dl = root.join("downloads");
        std::fs::create_dir_all(&dl).unwrap();
        let good = dl.join("good.bin");
        std::fs::write(&good, b"hello").unwrap();
        let sha = sha256_of_file(&good).unwrap();
        let ok = verify_and_quarantine(&root, &good, Some(&sha)).unwrap();
        assert!(ok.verified);
        assert!(good.exists());
        assert!(ok.quarantined_path.is_none());
        // No expectation -> verified
        let none = verify_and_quarantine(&root, &good, None).unwrap();
        assert!(none.verified);
        // Mismatch -> quarantined, original gone
        let bad = verify_and_quarantine(&root, &good, Some("deadbeef")).unwrap();
        assert!(!bad.verified);
        assert!(!good.exists());
        assert!(bad.quarantined_path.as_ref().map(|p| Path::new(p).is_file()).unwrap_or(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn base32_encode(bytes: &[u8]) -> String {
        const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let mut out = String::new();
        let mut buf: u32 = 0;
        let mut bits = 0u32;
        for b in bytes {
            buf = (buf << 8) | *b as u32;
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                out.push(ALPHA[((buf >> bits) & 31) as usize] as char);
            }
        }
        if bits > 0 {
            out.push(ALPHA[((buf << (5 - bits)) & 31) as usize] as char);
        }
        out
    }

    #[test]
    fn magnet_parsing_hex_base32_and_invalid() {
        let hex_hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
        let m = parse_magnet(&format!(
            "magnet:?xt=urn:btih:{hex_hash}&dn=My%20File&tr=udp%3A%2F%2Ftracker.example%3A80"
        ));
        assert!(m.valid, "{:?}", m.problem);
        assert_eq!(m.btih_hex.as_deref(), Some(hex_hash));
        assert_eq!(m.display_name.as_deref(), Some("My File"));
        assert_eq!(m.trackers.len(), 1);

        let raw: [u8; 20] = [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
            0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
        ];
        let b32 = base32_encode(&raw);
        assert_eq!(b32.len(), 32);
        let m2 = parse_magnet(&format!("magnet:?xt=urn:btih:{b32}"));
        assert!(m2.valid, "{:?}", m2.problem);
        assert_eq!(m2.btih_hex.as_deref(), Some(hex_hash));

        assert!(magnet_matches(
            &format!("magnet:?xt=urn:btih:{hex_hash}"),
            &format!("magnet:?xt=urn:btih:{b32}&dn=x")
        ));
        let bad = parse_magnet("magnet:?dn=no-hash");
        assert!(!bad.valid);
        assert!(bad.problem.unwrap().contains("missing xt"));
        let short = parse_magnet("magnet:?xt=urn:btih:1234");
        assert!(!short.valid);
        assert!(!parse_magnet("https://example.com").valid);
    }
}
