// App state: one plain object plus a tiny pub/sub. Modules read `state`
// and call `set(patch)`; subscribers get the set of changed keys.

export const state = {
  appVersion: "",
  ffmpeg: null,
  settings: null,
  cache: { rows: 0, bytes: 0 },
  folders: [],
  selectedFolder: -1,
  scanning: false,
  progress: null,
  lastSummary: null,     // Summary of the last finished scan
  scannedOnce: false,
  results: null,         // Results, or null before the first results
  filter: "",
  view: [],              // the groups shown (results filtered by `filter`)
  ticked: new Set(),     // videoIds
  focus: null,           // { g: index into view, m: member index }
  errorCount: 0,
};

const subs = new Set();

export function subscribe(fn) { subs.add(fn); return () => subs.delete(fn); }

export function set(patch) {
  const keys = new Set(Object.keys(patch));
  Object.assign(state, patch);
  if (keys.has("results") || keys.has("filter")) {
    state.view = computeView();
    keys.add("view");
  }
  for (const fn of subs) fn(keys);
}

/** Notify without a value change (e.g. the ticked Set was mutated in place). */
export function touch(...keys) {
  const k = new Set(keys);
  for (const fn of subs) fn(k);
}

function computeView() {
  const r = state.results;
  if (!r) return [];
  const f = state.filter.trim().toLowerCase();
  if (!f) return r.groups;
  return r.groups.filter((g) => g.members.some((m) => m.path.toLowerCase().includes(f)));
}

/** Keep only the ticks whose ids are still in the results. */
export function pruneTicks() {
  const present = new Set();
  for (const g of state.results?.groups || []) for (const m of g.members) present.add(m.id);
  for (const id of [...state.ticked]) if (!present.has(id)) state.ticked.delete(id);
}

export function memberIndex() {
  const map = new Map();
  for (const g of state.results?.groups || []) for (const m of g.members) map.set(m.id, { m, g });
  return map;
}

export function tickedSummary() {
  let n = 0, bytes = 0;
  for (const g of state.results?.groups || []) for (const m of g.members) if (state.ticked.has(m.id)) { n++; bytes += m.size; }
  return { n, bytes };
}
