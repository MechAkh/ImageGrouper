// Formatting helpers: sizes (1024-based, as Explorer), dates, durations, labels.

export function formatSize(bytes) {
  const b = Number(bytes) || 0;
  if (b < 1024) return `${b} bytes`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = b / 1024;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) { v /= 1024; i++; } // Explorer moves up a unit at 1000
  // Three significant digits, like Explorer ("4.21 GB", "38.2 GB", "512 MB").
  let s;
  if (v >= 100) s = Math.floor(v).toLocaleString();
  else if (v >= 10) s = (Math.floor(v * 10) / 10).toFixed(1);
  else s = (Math.floor(v * 100) / 100).toFixed(2);
  return `${s} ${units[i]}`;
}

const dateFmt = new Intl.DateTimeFormat(undefined, { dateStyle: "short", timeStyle: "short" });
export function formatDate(mtime) {
  if (!mtime) return "";
  return dateFmt.format(new Date(mtime * 1000));
}

export function formatDuration(secs) {
  const neg = secs < 0;
  let t = Math.floor(Math.abs(Number(secs) || 0));
  const h = Math.floor(t / 3600); t -= h * 3600;
  const m = Math.floor(t / 60);
  const s = t - m * 60;
  const ss = String(s).padStart(2, "0");
  const out = h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
  return neg ? `−${out}` : out;
}

/** "covers 9:41 of 10:02, starts at +0:18" (api.md, CutInfo). */
export function cutLabel(cut, referenceDuration) {
  const off = cut.offsetSecs;
  const offText = off < 0 ? formatDuration(off) : `+${formatDuration(off)}`;
  return `covers ${formatDuration(cut.overlapSecs)} of ${formatDuration(referenceDuration)}, starts at ${offText}`;
}

export function formatBitRate(bps) {
  if (!bps) return "";
  if (bps >= 1e6) return `${(bps / 1e6).toFixed(1)} Mb/s`;
  return `${Math.round(bps / 1e3)} kb/s`;
}

export function formatPercent(p) {
  return `${(Math.round(p * 10) / 10).toFixed(p >= 100 ? 0 : 1)}%`;
}

export function formatCount(n) { return Number(n).toLocaleString(); }

export function plural(n, one, many) { return `${formatCount(n)} ${n === 1 ? one : many}`; }

// ---- Middle elision, measured with a canvas so it fits a pixel width ----
const ctx = document.createElement("canvas").getContext("2d");
const elideCache = new Map();

export function elideMiddle(text, maxPx, font) {
  if (!text) return "";
  const key = `${font}|${maxPx}|${text}`;
  const hit = elideCache.get(key);
  if (hit !== undefined) return hit;
  ctx.font = font;
  let out = text;
  if (ctx.measureText(text).width > maxPx) {
    let lo = 1, hi = text.length - 1, best = "…";
    while (lo <= hi) {
      const keep = (lo + hi) >> 1;
      const head = Math.ceil(keep * 0.45);
      const cand = text.slice(0, head) + "…" + text.slice(text.length - (keep - head));
      if (ctx.measureText(cand).width <= maxPx) { best = cand; lo = keep + 1; } else { hi = keep - 1; }
    }
    out = best;
  }
  if (elideCache.size > 20000) elideCache.clear();
  elideCache.set(key, out);
  return out;
}
