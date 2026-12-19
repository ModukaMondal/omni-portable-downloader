// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// url.ts - single-URL normalizer shared by UrlBar.vue, App.vue and queue.ts.
//
// Clipboard pastes sometimes arrive as two links glued together, e.g.
//   https://www.youtube.com/watch?v=IDhttps://www.youtube.com/watch?v=ID
// or with surrounding whitespace / quotes / newlines. Everything is reduced
// to one clean link before it can reach the queue or the Rust backend.

function isEmbeddedDelimiter(ch: string): boolean {
  return (
    ch === "=" ||
    ch === "&" ||
    ch === "?" ||
    ch === "/" ||
    ch === "%" ||
    ch === ":" ||
    ch === "@" ||
    ch === "+"
  );
}

export function normalizeUrl(raw: unknown): string {
  let s = String(raw ?? "").trim();
  if (!s) return "";

  // 1. Drop wrapping quotes/brackets some clipboards add.
  s = s.replace(/^[<"'\s]+/, "").replace(/[>"'\s]+$/, "");
  if (!s) return "";

  // 2. Several whitespace-separated links: keep only the first token.
  const firstToken = s.split(/\s+/)[0];
  if (firstToken === undefined) return "";
  s = firstToken;

  // 3. Glued URLs with no separator: cut at the second scheme occurrence,
  //    unless it sits inside a query value (preceded by = & ? / % : @ +).
  const schemeRe = /(?:https?:\/\/|magnet:\?|ftp:\/\/)/gi;
  let seenScheme = false;
  let cutAt = -1;
  let m: RegExpExecArray | null;
  while ((m = schemeRe.exec(s)) !== null) {
    if (!seenScheme) {
      seenScheme = true;
      continue;
    }
    const prev = m.index > 0 ? s.charAt(m.index - 1) : "";
    if (!isEmbeddedDelimiter(prev)) {
      cutAt = m.index;
      break;
    }
  }
  if (cutAt > 0) s = s.slice(0, cutAt);

  // 4. Exact double-paste without a scheme boundary (e.g. "abcdefghabcdefgh").
  for (let guard = 0; guard < 4; guard++) {
    const n = s.length;
    if (n < 8 || n % 2 !== 0) break;
    const half = n / 2;
    if (s.slice(0, half) === s.slice(half)) s = s.slice(0, half);
    else break;
  }

  return s.trim();
}

export function isPlausibleUrl(raw: unknown): boolean {
  const s = normalizeUrl(raw);
  return /^(?:https?:\/\/\S+|magnet:\?\S+|ftp:\/\/\S+)$/i.test(s);
}
