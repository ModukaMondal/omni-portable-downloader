// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// errors.ts - normalizes raw Rust/worker/Tauri error strings into short,
// actionable messages plus a stable code for the queue card.
//
// Dependency-free on purpose: the Pinia store imports it, and the self-test
// suite exercises it directly under plain Node.

export interface ErrorInfo {
  code: string;
  message: string;
}

function rawText(raw: unknown): string {
  if (raw instanceof Error) return raw.message || "";
  if (typeof raw === "string") return raw;
  if (raw == null) return "";
  try {
    if (typeof raw === "object" && "message" in (raw as Record<string, unknown>)) {
      return String((raw as Record<string, unknown>).message ?? "");
    }
    return String(raw);
  } catch {
    return "";
  }
}

export function friendlyError(raw: unknown): string {
  return errorInfo(raw).message;
}

export function isCancelledError(raw: unknown): boolean {
  const info = errorInfo(raw);
  return info.code === "CANCELLED" || info.code === "SHUTDOWN";
}

export function errorInfo(raw: unknown): ErrorInfo {
  const text = rawText(raw).trim();
  if (!text) {
    return { code: "UNKNOWN", message: "Download failed for an unknown reason." };
  }
  const lower = text.toLowerCase();

  if (lower === "cancelled" || lower === "canceled" || lower === "cancelled by user") {
    return { code: "CANCELLED", message: "Cancelled." };
  }
  if (lower === "shutdown" || lower === "application shutdown" || lower.includes("application shutdown")) {
    return { code: "SHUTDOWN", message: "Stopped because the app is shutting down." };
  }
  if (/^PAUSED:|\bpaused by user\b/i.test(text)) {
    return {
      code: "PAUSED",
      message: "Paused - the partial download is saved in the journal; use Resume to continue.",
    };
  }
  if (/EXPIRED_LINK:|expired link|link (has )?expired/i.test(text)) {
    return {
      code: "EXPIRED_LINK",
      message:
        "The download link expired or is no longer valid - use Update Download Link to supply a fresh URL.",
    };
  }
  if (/LINK_MISMATCH:|\blink_mismatch\b/i.test(text)) {
    return {
      code: "LINK_MISMATCH",
      message:
        "The new link points to a different file (size or range support changed) - confirm overwrite or download fresh.",
    };
  }
  if (/RANGE_MISMATCH:|\brange_mismatch\b/i.test(text)) {
    return {
      code: "RANGE_MISMATCH",
      message:
        "The server returned a different byte range than requested - retry with a fresh download.",
    };
  }
  if (/RATE_LIMITED:|rate[- ]limited/i.test(text)) {
    return {
      code: "RATE_LIMITED",
      message: "Rate-limited by the server - the downloader will retry with backoff, or wait and retry.",
    };
  }
  if (/SERVER_ERROR:|\bserver_error\b/i.test(text)) {
    return {
      code: "SERVER_ERROR",
      message: "The server returned a temporary error - retry in a moment.",
    };
  }
  if (/RETRY_BACKOFF:|retrying in \d+/i.test(text)) {
    return {
      code: "RETRY_BACKOFF",
      message: "Temporary failure - the download is retrying with exponential backoff.",
    };
  }
  if (/VERIFY_FAILED:|\bverify_failed\b/i.test(text)) {
    return {
      code: "VERIFY_FAILED",
      message: "Post-download verification failed - the file could not be read/verified.",
    };
  }
  if (/OUTPUT_REJECTED:|\boutput_rejected\b/i.test(text)) {
    return {
      code: "OUTPUT_REJECTED",
      message: "The output path was rejected (outside downloads or invalid) - check the download directory.",
    };
  }
  if (/INVALID_TORRENT_SOURCE:|invalid magnet|unsupported torrent source/i.test(text)) {
    return {
      code: "INVALID_TORRENT",
      message:
        "Invalid torrent source - expected a magnet with a valid btih/btmh info hash, a .torrent URL, or a local .torrent file.",
    };
  }
  if (/CHECKSUM_MISMATCH:|quarantined/i.test(text) && /checksum|sha-?256|mismatch|quarantin/i.test(text)) {
    return {
      code: "CHECKSUM_MISMATCH",
      message: "SHA-256 mismatch - the downloaded file does not match the expected checksum.",
    };
  }
  if (/no torrent backend|install rqbit or aria2c/i.test(text)) {
    return {
      code: "NO_TORRENT_BACKEND",
      message: "No torrent backend found - place rqbit or aria2c in bin/ or on PATH, then retry.",
    };
  }
  if (/server ignored range|range requests? (are )?not supported|range_supported/i.test(text)) {
    return {
      code: "RANGE_UNSUPPORTED",
      message:
        "The server ignored HTTP range requests. Set HTTP chunks per file to 1 in Settings, then retry.",
    };
  }
  if (/sha-?256/i.test(text) && /mismatch|expected|verify|did not match/i.test(text)) {
    return {
      code: "CHECKSUM_MISMATCH",
      message: "SHA-256 mismatch - the downloaded file does not match the expected checksum.",
    };
  }

  const http = /HTTP\s*(\d{3})/i.exec(text);
  if (http) {
    const status = Number(http[1]);
    const known: Record<number, string> = {
      400: "The server rejected the request (HTTP 400).",
      401: "Authentication is required (HTTP 401).",
      403: "Access denied by the server (HTTP 403).",
      404: "File not found on the server (HTTP 404).",
      405: "The server does not allow this request method (HTTP 405).",
      408: "The server timed out waiting for the request (HTTP 408).",
      410: "The file is no longer available (HTTP 410).",
      416: "The server could not satisfy the byte range (HTTP 416).",
      429: "Rate-limited by the server (HTTP 429) - wait a moment and retry.",
      500: "The server hit an internal error (HTTP 500).",
      502: "Bad gateway (HTTP 502) - try again shortly.",
      503: "Service temporarily unavailable (HTTP 503) - try again shortly.",
      504: "Gateway timed out (HTTP 504) - try again shortly.",
    };
    return {
      code: `HTTP_${status}`,
      message: known[status] ?? `Server returned HTTP ${status}.`,
    };
  }

  if (/no audio track|audio track.*(missing|not found)|video has no audio/i.test(text)) {
    return {
      code: "NO_AUDIO",
      message: "The downloaded stream has no audio track - pick a different container/resolution and retry.",
    };
  }
  if (/requested format is not available/i.test(text)) {
    return {
      code: "NO_FORMAT",
      message: "Requested format is not available - try another resolution/container or switch mode.",
    };
  }
  if (/private video/i.test(text)) {
    return { code: "PRIVATE", message: "Private video - the owner has not made this link public." };
  }
  if (/video unavailable/i.test(text)) {
    return {
      code: "UNAVAILABLE",
      message: "Video unavailable - the link may be removed, region-locked, or the ID is wrong.",
    };
  }
  if (/sign in to confirm|login required|age[- ]restricted|members[- ]only|requires? authentication/i.test(text)) {
    return {
      code: "AUTH_REQUIRED",
      message: "The site requires sign-in or age verification for this link.",
    };
  }
  if (/unsupported url/i.test(text)) {
    return { code: "UNSUPPORTED_URL", message: "This URL is not supported by the media extractor." };
  }
  if (/(ffmpeg|ffprobe).*(missing|not found|required)|(missing|not found).*(ffmpeg|ffprobe)/i.test(text)) {
    return {
      code: "NO_FFMPEG",
      message: "ffmpeg/ffprobe not found - place both in bin/ or on PATH, then retry.",
    };
  }
  if (/no space left|disk full|enospc/i.test(text)) {
    return { code: "DISK_FULL", message: "Not enough disk space to finish this download." };
  }
  if (/permission denied|access is denied|winerror 5/i.test(text)) {
    return {
      code: "ACCESS_DENIED",
      message: "Access denied writing the output file - close any app using it and retry.",
    };
  }
  if (/movefiles|unable to move|move file/i.test(text)) {
    return {
      code: "MOVE_FAILED",
      message:
        "The finished file could not be moved into data/downloads - close any app locking the destination and retry.",
    };
  }
  if (/worker response timed out/i.test(text)) {
    return {
      code: "WORKER_TIMEOUT",
      message: "The media worker stopped responding and was restarted.",
    };
  }
  if (/worker (closed stdout|emitted non-json)|worker stdin|worker stdout|media worker|spawn.*worker|worker not found/i.test(text)) {
    return {
      code: "WORKER_CRASH",
      message: "The media worker crashed or exited unexpectedly; it was restarted for the next job.",
    };
  }
  if (/error sending request|dns error|failed to lookup|name or service not known|getaddrinfo|connection refused|connection reset|tcp connect|network is unreachable|no route to host|connection timed out|certificate|tls|ssl/i.test(text)) {
    return {
      code: "NETWORK",
      message: "Network error - check the connection and the URL, then retry.",
    };
  }
  if (/timed out|timeout/i.test(text)) {
    return { code: "TIMEOUT", message: "The request timed out - check the connection and retry." };
  }
  if (/relative url|builder error|invalid url|url scheme|unsupported scheme|malformed/i.test(text)) {
    return { code: "BAD_URL", message: "The URL is not valid for this downloader." };
  }
  if (/cancelled|canceled/i.test(text)) {
    return { code: "CANCELLED", message: "Cancelled." };
  }
  if (/shutdown/i.test(text)) {
    return { code: "SHUTDOWN", message: "Stopped because the app is shutting down." };
  }

  const capped = text.length > 300 ? `${text.slice(0, 297)}...` : text;
  return { code: "ERROR", message: capped };
}
