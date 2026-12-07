// Layout arithmetic shared by the virtualiser and the CSS (app.css uses the
// same numbers). Every section height is computed, never measured, so
// scrolling can never jump.

export const L = {
  listPadX: 20, listPadTop: 16, listPadBottom: 32,
  groupGap: 12,
  cardBorder: 1, cardPadX: 16, cardPadTop: 12, cardPadBottom: 16,
  headH: 40, headGap: 10,
  tileGap: 12, tileBorder: 1,
  capH: 98,       // new name, current name, folder, chips
};

// The largest tile width in CSS px (Settings.thumbSize, docs/IPC.md): integer 120..360, default 180.
// The slider steps by 10; a stored value off the step is rounded to it.
export const TILE = { min: 120, max: 360, step: 10, def: 180 };

/** Clamp and step a tile size the way the backend normalises it. */
export function normTileSize(v) {
  const n = Number(v);
  if (v === null || v === undefined || v === "" || !Number.isFinite(n)) return TILE.def;
  return Math.min(TILE.max, Math.max(TILE.min, Math.round(n / TILE.step) * TILE.step));
}

/** Metrics that depend only on the list width and the largest tile width. */
export function metricsFor(listWidth, tileMax = TILE.def) {
  const inner = Math.max(200, listWidth - 2 * L.listPadX - 2 * L.cardBorder - 2 * L.cardPadX);
  const cols = Math.max(1, Math.ceil((inner + L.tileGap) / (tileMax + L.tileGap)));
  const tileW = Math.floor((inner - (cols - 1) * L.tileGap) / cols);
  const thumbH = Math.round((tileW - 2 * L.tileBorder) * 3 / 4); // a 4:3 frame, as the image finder
  return { listWidth, tileMax, inner, cols, tileW, thumbH };
}

export function tileHeight(mx) {
  return 2 * L.tileBorder + mx.thumbH + L.capH;
}

/** The height of a section that shows `shown` tiles (0: the header only). */
export function sectionHeight(mx, shown) {
  const rows = Math.ceil(shown / mx.cols);
  if (!rows) return 2 * L.cardBorder + L.cardPadTop + L.headH + L.cardPadTop;
  return 2 * L.cardBorder + L.cardPadTop + L.headH + L.headGap + rows * tileHeight(mx) + (rows - 1) * L.tileGap + L.cardPadBottom;
}

/** The y of tile row `row` inside a section (from the section's top). */
export function rowTop(mx, row) {
  return L.cardBorder + L.cardPadTop + L.headH + L.headGap + row * (tileHeight(mx) + L.tileGap);
}
