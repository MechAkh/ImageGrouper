// Mock backend: the whole of docs/IPC.md with fake data, so every screen can
// be reviewed in a plain browser. Only loaded when window.__TAURI__ is absent.
//
// Query-string switches (combine with commas, e.g. ?mock=results,large):
//   (none)    empty folder list; "Add folders" returns sample folders; an
//             analysis takes ~5 s and finds ~60 groups
//   results   start with a finished analysis already loaded
//   large     ~5,000 images in ~800 groups      (also ?groups=N)
//   slow      a ~40 s analysis and a slow output, to watch progress and to cancel
//   none      the analysis finds no images
//   fail      the analysis fails with an error message
//   errors    2,000 listed read errors (errorCount 2,345)
//   cmderr    pick_folders, pick_destination and clear_cache reject
//   edited    the arrangement starts with a manual edit (set_similarity then
//             rejects with "edited")
//   history   the output history starts with 3 entries, one partly undone
//   blocked   every output plan is blocked
//   collide   output plans have names taken at the destination
//   noattach  attach_loners rejects (no image is close enough to a group)
//   capped    every arrangement has capped: true (the engine hit its pair
//             limit), so the "Raise the similarity" notice shows
//   refuse    the first undo of an output refuses some files (the entries of
//             "history" always do)
//   written   (implies results) part of group 1 and all of group 2 are
//             already written by a copy, which the history can undo
//
// The mock keeps a real arrangement: the images belong to fake albums with a
// fixed similarity structure, so the slider regroups, and edits, naming, the
// loner rule, output and undo follow the contract.

const DEFAULT_SETTINGS = {
  recursive: true, similarity: 60, useCache: true, loners: "own",
  outputMode: "copy", destination: "", subfolders: false, thumbSize: 180, theme: "dark",
};

const SAMPLE_FOLDERS = [
  ["C:\\Photos", "D:\\Backup\\Phone 2021", "E:\\USB stick\\Camera"],
  ["D:\\Pictures\\Unsorted", "C:\\Downloads"],
  ["D:\\Archive\\Scans of the family albums 1998-2012"],
];
const SAMPLE_DESTS = ["D:\\Sorted pictures", "E:\\Albums\\Grouped", "C:\\Photos\\Sorted"];
const SUBFOLDERS = ["", "2019\\Holiday", "2021\\Garden", "DCIM\\Camera", "Exports\\Web",
  "2023\\Birthday", "Wallpapers", "Edited\\Final", "2016\\Snow trip", "Screenshots"];
const ERR_MSGS = ["Not a valid JPEG: unexpected end of data", "Access is denied. (os error 5)",
  "Unsupported format: JPEG XL", "PNG: invalid checksum in IHDR", "The file is empty"];
const RESERVED = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/i;

function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const pick = (r, arr) => arr[Math.floor(r() * arr.length)];
const lower = (s) => s.toLowerCase();
const trimSep = (p) => p.replace(/[\\/]+$/, "");
const isInside = (child, parent) => {
  const c = lower(trimSep(child)), p = lower(trimSep(parent));
  return c === p || c.startsWith(p + "\\");
};
const splitPath = (p) => { const i = p.lastIndexOf("\\"); return { name: p.slice(i + 1), folder: i > 0 ? p.slice(0, i) : p }; };
const extOf = (name) => { const i = name.lastIndexOf("."); return i > 0 ? name.slice(i) : ""; };
const stemOf = (name) => { const i = name.lastIndexOf("."); return i > 0 ? name.slice(0, i) : name; };

// ---------- the fake picture library ----------
// themes > albums > subs > files. Thresholds: a theme merges at or below
// theme.t (34..46), an album at or below album.t (56..84), a sub at or below
// sub.t (84..94); above that its images match nothing. A few loners never match.
function buildLibrary(nAlbums, roots, recursive, seed) {
  const r = rng(seed);
  const folderPool = [];
  for (const root of roots) for (const sub of recursive ? SUBFOLDERS : [""]) folderPool.push(sub ? `${root}\\${sub}` : root);
  const themes = [];
  const files = [];
  const nThemes = Math.max(1, Math.ceil(nAlbums / 5));
  for (let t = 0; t < nThemes; t++) themes.push({ t: 34 + r() * 12, base: 44 + r() * 10, hue: Math.floor(r() * 360), albums: [] });
  let id = 1;
  const names = ["IMG", "DSC", "PXL", "photo", "Beach", "Garden", "scan", "Screenshot", "holiday"];
  const exts = [".jpg", ".jpg", ".jpg", ".JPG", ".png", ".jpeg", ".heic"];
  for (let a = 0; a < nAlbums; a++) {
    const theme = themes[a % nThemes];
    const album = { theme, t: 56 + r() * 28, base: 66 + r() * 12, hue: (theme.hue + Math.floor(r() * 50) - 25 + 360) % 360, subs: [], idx: a };
    theme.albums.push(album);
    const size = Math.min(40, 2 + Math.floor(-Math.log(1 - r() * 0.999) * 4));
    const nSubs = size < 4 ? 1 : 1 + Math.floor(r() * 3);
    for (let s = 0; s < nSubs; s++) album.subs.push({ album, t: 84 + r() * 10, base: 86 + r() * 8, files: [], idx: s });
    const stem = pick(r, names);
    const t0 = Date.UTC(2015, 0, 1) + r() * (Date.UTC(2026, 9, 1) - Date.UTC(2015, 0, 1));
    const folder = pick(r, folderPool);
    for (let i = 0; i < size; i++) {
      const sub = album.subs[i % nSubs];
      const ext = pick(r, exts);
      const name = stem === "Screenshot" ? `Screenshot ${2020 + (a % 6)}-0${1 + (i % 9)}-1${i % 9} ${10 + (i % 13)}${(i * 7) % 60}.png`
        : stem === "IMG" || stem === "DSC" || stem === "PXL" ? `${stem}_${4000 + a * 41 + i}${ext}`
          : `${stem} ${a + 1}-${i + 1}${ext}`;
      const f = makeFile(id++, r() < 0.85 ? folder : pick(r, folderPool), name, roots, r, t0 + i * 61000);
      f._sub = sub; f._jit = r();
      sub.files.push(f);
      files.push(f);
    }
  }
  // loners: images that match nothing at any setting
  const nLoners = Math.round(files.length * 0.05) + (nAlbums ? 3 : 0);
  for (let i = 0; i < nLoners; i++) {
    const f = makeFile(id++, pick(r, folderPool), `${pick(r, ["random", "IMG", "download", "wallpaper"])}_${9000 + i}.jpg`, roots, r,
      Date.UTC(2018, 0, 1) + r() * 2e11);
    f._sub = null; f._jit = r(); f._hue = Math.floor(r() * 360);
    files.push(f);
  }
  return { files, themes };
}

function makeFile(id, folder, name, roots, r, modified) {
  const root = roots.find((x) => isInside(folder, x)) || roots[0];
  const fmt = /\.png$/i.test(name) ? "PNG" : /\.heic$/i.test(name) ? "HEIC" : "JPEG";
  const [w, h] = pick(r, [[4032, 3024], [3024, 4032], [6000, 4000], [1920, 1080], [2048, 1536], [1080, 1350]]);
  return {
    id, path: `${folder}\\${name}`, name, folder, root,
    size: Math.round(w * h * (fmt === "PNG" ? 1.1 : 0.3) * (0.7 + r() * 0.5)),
    modified: Math.round(modified), width: w, height: h, format: fmt,
    _thumbFails: fmt === "HEIC" && r() < 0.5, _orig: null,
  };
}

const hash2 = (a, b) => { let x = Math.imul(Math.min(a, b) + 0x9e37, 0x85ebca6b) ^ Math.max(a, b); x = Math.imul(x ^ (x >>> 13), 0xc2b2ae35); return ((x ^ (x >>> 16)) >>> 0) / 4294967296; };

/** Synthetic similarity of two images (0..100). */
function sim(a, b) {
  if (a.id === b.id) return 100;
  const j = (a._jit + b._jit) / 2;
  const n = hash2(a.id, b.id);
  if (!a._sub || !b._sub) return 18 + n * 18;
  if (a._sub === b._sub) return Math.min(99.4, a._sub.base - 4 * j + n * 2);
  if (a._sub.album === b._sub.album) return a._sub.album.base - 3 * j + n * 3;
  if (a._sub.album.theme === b._sub.album.theme) return a._sub.album.theme.base + n * 4;
  return 20 + n * 16;
}

/** Engine grouping at similarity T: clusters of file ids (only those of 2 or more). */
function cluster(lib, T) {
  const out = [];
  for (const theme of lib.themes) {
    if (T <= theme.t) { out.push(theme.albums.flatMap((a) => a.subs.flatMap((s) => s.files))); continue; }
    for (const album of theme.albums) {
      if (T <= album.t) { out.push(album.subs.flatMap((s) => s.files)); continue; }
      for (const sub of album.subs) if (T <= sub.t) out.push(sub.files);
    }
  }
  return out.filter((c) => c.length >= 2).map((c) => c.map((f) => f.id));
}

// ---------- placeholder pictures: an SVG landscape per album, varied per image ----------
function sceneSvg(f) {
  const sub = f._sub;
  const album = sub ? sub.album : null;
  const r = rng((album ? album.idx * 131 + sub.idx * 17 : f.id * 7919) + 11);
  const jr = rng(f.id * 31 + 5);
  const portrait = f.height > f.width;
  const W = portrait ? 300 : 400, H = portrait ? 400 : 300;
  const hue = album ? (album.hue + (jr() - 0.5) * 14) : f._hue;
  const h2 = (hue + 35) % 360;
  const sunX = 0.2 + r() * 0.5 + (jr() - 0.5) * 0.08, sunY = 0.15 + r() * 0.2;
  const m1 = 0.35 + r() * 0.2, m2 = 0.45 + r() * 0.2;
  const kind = r() < 0.5;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}">` +
    `<defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="hsl(${hue} 55% 62%)"/>` +
    `<stop offset="1" stop-color="hsl(${h2} 60% 82%)"/></linearGradient></defs>` +
    `<rect width="${W}" height="${H}" fill="url(#s)"/>` +
    `<circle cx="${W * sunX}" cy="${H * sunY}" r="${Math.min(W, H) * 0.1}" fill="hsl(${(hue + 180) % 360} 85% 88%)"/>` +
    (kind
      ? `<path d="M0 ${H * 0.78} L${W * 0.3} ${H * m1} L${W * 0.55} ${H * 0.7} L${W * 0.78} ${H * m2} L${W} ${H * 0.72} V${H} H0z" fill="hsl(${hue} 30% 32%)"/>`
      : `<rect x="${W * 0.18}" y="${H * 0.42}" width="${W * 0.3}" height="${H * 0.4}" fill="hsl(${hue} 25% 30%)"/><rect x="${W * 0.55}" y="${H * 0.3}" width="${W * 0.22}" height="${H * 0.52}" fill="hsl(${hue} 25% 38%)"/>`) +
    `<path d="M0 ${H * 0.86} Q${W * 0.5} ${H * (0.76 + jr() * 0.06)} ${W} ${H * 0.9} V${H} H0z" fill="hsl(${(hue + 90) % 360} 35% 24%)"/></svg>`;
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

export function createMockBackend(params) {
  const flags = new Set((params.get("mock") || "").split(",").map((s) => s.trim()).filter(Boolean));
  const nAlbums = Number(params.get("groups")) || (flags.has("large") ? 800 : flags.has("none") ? 0 : 60);
  let settings = { ...DEFAULT_SETTINGS };
  try {
    const saved = JSON.parse(localStorage.getItem("ig-mock-settings") || "null");
    if (saved) settings = { ...settings, ...saved };
  } catch { /* storage unavailable */ }
  const listeners = { "scan-progress": new Set(), "scan-finished": new Set(), "output-progress": new Set(), "output-finished": new Set() };
  const emit = (name, payload) => { for (const cb of listeners[name]) cb(structuredClone(payload)); };

  let scanId = Math.floor(Date.now() / 1000) % 100000; // seeded from the launch time, as the backend
  let running = null;   // the analysis in progress: { cancel }
  let outRun = null;    // the output in progress: { cancel }
  let lib = null;       // the library of the last completed analysis
  let fileById = new Map();
  let arr = null;       // the arrangement state (see newArrangement)
  let nextGroupId = 1;
  let undo = [], redo = [];
  let history = [];     // newest first; each { opId, mode, when, destination, folders, files, remaining, steps, tries }
  let opId = 100;
  let pickCount = 0, destCount = 0;
  let errors = [], errorCount = 0;
  let summaryBase = null;

  // ---------- arrangement state ----------
  // groups: engine order, then groups made by edits. Only real groups (2+ images),
  // except a group that has written files: it stays while it has 1 image left.
  // written: file id -> { name, n, gid }, the name prefix and index it was written
  // with and the group it was written from ("Writing part of the arrangement").
  function newArrangement(T, written = new Map()) {
    return {
      similarity: T,
      // only the files that are not written are grouped again
      groups: cluster(lib, T).map((ids) => ids.filter((i) => !written.has(i))).filter((ids) => ids.length >= 2)
        .map((ids) => ({ id: nextGroupId++, ids, name: null, edited: false })),
      excluded: new Set(),
      singleIds: new Map(),
      lonersId: nextGroupId++,
      edited: false,
      written,
    };
  }
  const snapshot = () => JSON.stringify({ groups: arr.groups, excluded: [...arr.excluded], edited: arr.edited });
  function restore(s) {
    const o = JSON.parse(s);
    arr.groups = o.groups; arr.excluded = new Set(o.excluded); arr.edited = o.edited;
    purgeWritten(); // an edit step never brings a written file back
  }
  const hasWritten = (gid) => { for (const w of arr.written.values()) if (w.gid === gid) return true; return false; };
  /** Take the written files out of every group and the excluded set. */
  function purgeWritten() {
    for (const g of arr.groups) g.ids = g.ids.filter((i) => !arr.written.has(i));
    for (const i of arr.written.keys()) arr.excluded.delete(i);
    tidy();
  }
  function editStep(fn) {
    const before = snapshot();
    fn();
    undo.push(before);
    if (undo.length > 200) undo.shift();
    redo = [];
    arr.edited = true;
    return present();
  }
  /** Members ordered as the contract says: exemplar first, then match descending, then path. */
  function orderMembers(ids) {
    const fs = ids.map((i) => fileById.get(i));
    if (fs.length === 1) return [{ f: fs[0], match: 100, exemplar: true }];
    let best = fs[0], bestScore = -1;
    for (const a of fs) {
      let s = 0;
      for (const b of fs) if (a !== b) s += sim(a, b);
      if (s > bestScore + 1e-9 || (Math.abs(s - bestScore) < 1e-9 && a.id < best.id)) { best = a; bestScore = s; }
    }
    const rest = fs.filter((f) => f !== best).map((f) => ({ f, match: Math.round(sim(best, f) * 10) / 10, exemplar: false }));
    rest.sort((x, y) => y.match - x.match || (lower(x.f.path) < lower(y.f.path) ? -1 : 1));
    return [{ f: best, match: 100, exemplar: true }, ...rest];
  }
  const groupMemo = new Map(); // ids key -> ordered members
  function ordered(ids) {
    const key = ids.slice().sort((a, b) => a - b).join(",");
    let o = groupMemo.get(key);
    if (!o) { o = orderMembers(ids); groupMemo.set(key, o); if (groupMemo.size > 20000) groupMemo.clear(); }
    return o;
  }

  function inGroups() {
    const s = new Set();
    for (const g of arr.groups) for (const id of g.ids) s.add(id);
    return s;
  }

  /** The current Arrangement (docs/IPC.md), names computed. */
  function present() {
    const grouped = inGroups();
    const loners = lib.files.filter((f) => !grouped.has(f.id) && !arr.excluded.has(f.id) && !arr.written.has(f.id))
      .sort((a, b) => (lower(a.path) < lower(b.path) ? -1 : 1));
    // "New names": groups of kind "group" by size, then cohesion (tighter first), then lowest file id,
    // worked out again after every edit
    const raw = arr.groups.filter((g) => g.ids.length).map((g) => {
      const om = ordered(g.ids);
      const coh = om.reduce((a, m) => a + m.match, 0) / om.length;
      return { kind: "group", id: g.id, ids: g.ids, name: g.name, edited: g.edited, coh, minId: Math.min(...g.ids) };
    }).sort((x, y) => y.ids.length - x.ids.length || y.coh - x.coh || x.minId - y.minId);
    const excluded = [...arr.excluded];
    const omitted = [];
    if (settings.loners === "own") {
      for (const f of loners) {
        if (!arr.singleIds.has(f.id)) arr.singleIds.set(f.id, nextGroupId++);
        const id = arr.singleIds.get(f.id);
        raw.push({ kind: "single", id, ids: [f.id], name: arr.singleNames?.get(id) || null, edited: false });
      }
    } else if (settings.loners === "together") {
      if (loners.length) raw.push({ kind: "loners", id: arr.lonersId, ids: loners.map((f) => f.id), name: arr.lonersName || null, edited: false });
    } else {
      for (const f of loners) omitted.push(f.id);
    }
    // written files: a numbered group that holds some keeps its number (pinned), other
    // numbered groups skip those numbers, and every name counts on after its highest index
    const pins = new Map(), held = new Set(), maxN = new Map(), count = new Map();
    for (const w of arr.written.values()) {
      const k = lower(w.name);
      if (/^\d+$/.test(w.name)) { held.add(w.name); pins.set(w.gid, w.name); }
      maxN.set(k, Math.max(maxN.get(k) || 0, w.n));
      count.set(k, (count.get(k) || 0) + 1);
    }
    let n = 1;
    const nextNumber = () => { while (held.has(String(n))) n++; return String(n++); };
    const groups = raw.map((g) => {
      const name = g.name || pins.get(g.id) || nextNumber();
      const base = maxN.get(lower(name)) || 0;
      const om = ordered(g.ids);
      const members = om.map((m, i) => ({ fileId: m.f.id, exemplar: m.exemplar, match: m.match, newName: `${name}_${base + i + 1}${extOf(m.f.name)}` }));
      const cohesion = Math.round((members.reduce((a, m) => a + m.match, 0) / members.length) * 10) / 10;
      return { id: g.id, kind: g.kind, name, folderName: g.name ? g.name : `group_${name}`, custom: !!g.name,
        members, cohesion, edited: g.edited, written: count.get(lower(name)) || 0 };
    });
    const nGroups = arr.groups.filter((g) => g.ids.length).length;
    const nGrouped = arr.groups.reduce((a, g) => a + g.ids.length, 0);
    return {
      scanId: lib.scanId, folders: [...lib.folders], similarity: arr.similarity, loners: settings.loners,
      files: lib.files.map(fileEntry), groups, excluded, omitted, written: [...arr.written.keys()],
      summary: { ...summaryBase, groups: nGroups, grouped: nGrouped, loners: loners.length, excluded: excluded.length, written: arr.written.size },
      errors, errorCount, capped: flags.has("capped"), edited: arr.edited,
      editUndoDepth: undo.length, editRedoDepth: redo.length, historyDepth: historyDepth(),
    };
  }
  const fileEntry = (f) => ({ id: f.id, path: f.path, name: f.name, folder: f.folder, root: f.root, size: f.size,
    modified: f.modified, width: f.width, height: f.height, format: f.format });

  function groupById(id) { return arr.groups.find((g) => g.id === id) || null; }
  /** Drop the files from every group and the excluded set; tidy up groups left with 0 or 1 image. */
  function detach(ids) {
    const s = new Set(ids);
    for (const g of arr.groups) {
      const before = g.ids.length;
      g.ids = g.ids.filter((i) => !s.has(i));
      if (g.ids.length !== before) g.edited = true;
    }
    for (const i of ids) arr.excluded.delete(i);
  }
  // A group with written files stays while it has 0 or 1 image left: with none it is not
  // shown (no Group in the Arrangement), but an undo of the output can still return
  // its files to it.
  const tidy = () => { arr.groups = arr.groups.filter((g) => g.ids.length >= 2 || hasWritten(g.id)); };

  function needArrangement() {
    if (!lib || !arr) throw "There is no arrangement yet. Analyse some folders first.";
    if (running) throw "Wait for the analysis to finish.";
    if (outRun) throw "Wait for the output to finish.";
  }

  function load(T, written) {
    arr = newArrangement(T, written);
    undo = []; redo = [];
  }

  function makeLib(id, req) {
    const roots = req.folders.length ? req.folders : SAMPLE_FOLDERS[0];
    const l = buildLibrary(flags.has("none") ? 0 : nAlbums, roots, req.recursive, 1234 + nAlbums);
    l.scanId = id; l.folders = [...req.folders];
    lib = l;
    fileById = new Map(lib.files.map((f) => [f.id, f]));
    groupMemo.clear();
    errorCount = flags.has("errors") ? 2345 : flags.has("none") ? 0 : 7;
    const r = rng(99);
    errors = [];
    for (let i = 0; i < Math.min(errorCount, 2000); i++) {
      errors.push({ path: `${pick(r, roots)}\\${pick(r, SUBFOLDERS.slice(1))}\\broken_${i + 1}.${pick(r, ["jpg", "png", "jxl"])}`, message: pick(r, ERR_MSGS) });
    }
    const scanned = lib.files.length;
    summaryBase = { scanned, cached: req.useCache ? Math.round(scanned * 0.7) : 0, failed: errorCount, skipped: scanned ? 23 : 0,
      groups: 0, grouped: 0, loners: 0, excluded: 0, elapsedMs: 0 };
  }

  // ---------- start state ----------
  if (flags.has("results") || flags.has("edited") || flags.has("written")) {
    scanId++;
    makeLib(scanId, { folders: SAMPLE_FOLDERS[0], recursive: true, useCache: true });
    summaryBase.elapsedMs = 8421;
    load(settings.similarity);
    if (flags.has("edited") && arr.groups.length >= 2) {
      const [a, b] = arr.groups;
      editStep(() => {
        const moving = b.ids.slice(0, Math.min(2, b.ids.length - 1) || 1);
        detach(moving);
        a.ids.push(...moving);
        a.edited = true;
        a.name = "Beach";
        tidy();
      });
    }
  }
  if (flags.has("history")) {
    const now = Date.now();
    const fake = (mode, n, rem, dest, ago) => ({
      opId: opId++, mode, when: now - ago, destination: dest, folders: ["C:\\Photos", "D:\\Backup\\Phone 2021"],
      files: n, remaining: rem, tries: 0,
      steps: Array.from({ length: rem }, (_, i) => ({ fileId: -1, from: `C:\\Photos\\IMG_${5000 + i}.jpg`, to: `${dest || "C:\\Photos"}\\${i + 1}_1.jpg`, undone: false })),
    });
    history = [
      fake("copy", 120, 120, "D:\\Sorted pictures", 3 * 3600e3),
      fake("inPlace", 48, 6, null, 26 * 3600e3),
      fake("move", 300, 0, "E:\\Albums\\Grouped", 9 * 86400e3),
    ];
  }
  if (flags.has("written") && arr && arr.groups.length >= 2) {
    // a copy of part of group 1 and all of group 2, as if written earlier in this arrangement
    const a = present();
    const [g1, g2] = a.groups;
    const dest = "D:\\Sorted pictures";
    const pickd = [...g1.members.slice(0, Math.min(3, g1.members.length - 1)).map((m) => [g1, m]), ...g2.members.map((m) => [g2, m])];
    const steps = pickd.map(([g, m]) => {
      const f = fileById.get(m.fileId);
      markWritten({ fileId: m.fileId, gid: g.id, groupName: g.name, n: indexOf(m.newName) });
      return { fileId: m.fileId, from: f.path, to: `${dest}\\${m.newName}`, undone: false, scanId: lib.scanId, gid: g.id };
    });
    purgeWritten();
    history.unshift({ opId: opId++, mode: "copy", when: Date.now() - 20 * 60e3, destination: dest, folders: [...lib.folders],
      files: steps.length, remaining: steps.length, steps, tries: 0 });
  }

  function historyDepth() { return history.filter((e) => e.remaining > 0).length; }

  // ---------- analysis ----------
  async function runScan(id, req, ctl) {
    const slow = flags.has("slow") ? 8 : 1;
    const total = Math.max(nAlbums * 6 + 40, 400);
    const started = performance.now();
    const base = { scanId: id, cached: 0, failed: 0, skipped: 0 };
    const phases = [["discovering", 900], ["embedding", 3200], ["grouping", 500]];
    for (const [phase, dur] of phases) {
      const steps = Math.max(1, Math.round((dur * slow) / 100));
      for (let s = 0; s <= steps; s++) {
        if (ctl.cancel) return { scanId: id, status: "cancelled", message: null };
        if (flags.has("fail") && phase === "embedding" && s === Math.floor(steps / 2)) {
          return { scanId: id, status: "failed", message: "Could not open the analysis cache: the disk is full. (os error 112)" };
        }
        const frac = s / steps;
        const known = phase !== "discovering";
        const done = Math.round(total * frac);
        if (phase === "embedding") {
          base.cached = req.useCache ? Math.round(done * 0.7) : 0;
          base.failed = Math.round(7 * frac);
          base.skipped = Math.round(23 * frac);
        }
        const rate = s === 0 ? 0 : phase === "embedding" ? 28 + Math.round(Math.random() * 6) : Math.round(done / Math.max(0.1, (dur * slow * frac) / 1000));
        emit("scan-progress", {
          ...base, phase, done, total: known ? total : null, rate,
          etaSeconds: known && s > 0 ? ((steps - s) * 100) / 1000 : null,
          current: phase === "grouping" ? null :
            `${pick(Math.random, req.folders)}\\${pick(Math.random, SUBFOLDERS.slice(1))}\\A deeper folder with a long name\\IMG_${1000 + Math.floor(Math.random() * 9000)}.jpg`,
        });
        await sleep(100);
      }
    }
    makeLib(id, req);
    summaryBase.elapsedMs = Math.round(performance.now() - started);
    load(settings.similarity);
    return { scanId: id, status: "completed", message: null };
  }

  // ---------- output ----------
  /** The index n of a new name "<name>_<n><.ext>". */
  function indexOf(newName) { const m = /_(\d+)$/.exec(stemOf(newName)); return m ? Number(m[1]) : 0; }
  function markWritten(it) { arr.written.set(it.fileId, { name: it.groupName, n: it.n, gid: it.gid }); }

  /** The files the request writes (fileIds null: all), and how many of fileIds are left out. */
  function planItems(request) {
    const a = present();
    const files = new Map(a.files.map((f) => [f.id, f]));
    const want = Array.isArray(request.fileIds) ? new Set(request.fileIds) : null;
    const items = [];
    for (const g of a.groups) {
      for (const m of g.members) {
        if (want && !want.has(m.fileId)) continue;
        const f = files.get(m.fileId);
        let dir;
        if (request.mode === "inPlace") dir = request.subfolders ? `${f.root}\\${g.folderName}` : f.folder;
        else dir = request.subfolders ? `${trimSep(request.destination)}\\${g.folderName}` : trimSep(request.destination);
        items.push({ fileId: f.id, from: f.path, dir, newName: m.newName, size: f.size, gid: g.id, groupName: g.name, n: indexOf(m.newName) });
      }
    }
    return { items, leftOut: want ? want.size - items.length : 0 };
  }

  function makePlan(request) {
    const mode = request.mode;
    const plan = { mode, files: 0, unchanged: 0, leftOut: 0, foldersToCreate: 0, renamedForCollision: 0, samples: [], bytes: 0, blocked: null, warnings: [] };
    const { items, leftOut } = planItems(request);
    plan.leftOut = leftOut;
    if (Array.isArray(request.fileIds) && !items.length) plan.blocked = "None of the selected images can be written.";
    if (mode !== "inPlace" && !plan.blocked) {
      const d = (request.destination || "").trim();
      if (!d) plan.blocked = "Choose a destination folder first.";
      else if (!/^[a-z]:\\|^\\\\/i.test(d)) plan.blocked = "The destination must be a full folder path, for example D:\\Sorted.";
      else {
        for (const src of lib.folders) {
          if (isInside(d, src)) { plan.blocked = `The destination is inside a source folder (${src}). The next analysis would read the output again.`; break; }
          if (isInside(src, d)) { plan.blocked = `The destination contains a source folder (${src}).`; break; }
        }
      }
    }
    if (!plan.blocked && flags.has("blocked")) plan.blocked = "The destination is on a read-only drive.";
    const dirs = new Set();
    let k = 0;
    const out = [];
    const same = [];
    for (const it of items) {
      let to = `${it.dir}\\${it.newName}`;
      if (mode === "inPlace" && lower(to) === lower(it.from)) { plan.unchanged++; same.push(it); continue; }
      if (flags.has("collide") && k % 23 === 4) { to = `${it.dir}\\${stemOf(it.newName)} (2)${extOf(it.newName)}`; plan.renamedForCollision++; }
      k++;
      dirs.add(lower(it.dir));
      out.push({ ...it, to });
      plan.bytes += it.size;
    }
    plan.files = out.length;
    plan.foldersToCreate = request.subfolders ? dirs.size : 0;
    plan.samples = out.slice(0, 6).map((it) => ({ fileId: it.fileId, from: it.from, to: it.to }));
    if (plan.renamedForCollision) plan.warnings.push(`${plan.renamedForCollision} names are taken already. Those files get a “ (2)” name; nothing is overwritten.`);
    if (mode === "inPlace" && request.subfolders) plan.warnings.push("The files move into new subfolders of the folders you analysed.");
    if (mode !== "copy" && lib.folders.some((f) => /^\\\\/.test(f))) plan.warnings.push("Some source folders are network shares.");
    return { plan, items: out, same };
  }

  async function runOutput(id, request, items, same, ctl) {
    const slow = flags.has("slow") ? 10 : 1;
    const total = items.length;
    const perTick = Math.max(1, Math.ceil(total / (25 / slow)));
    const rep = { opId: id, mode: request.mode, destination: request.mode === "inPlace" ? null : request.destination,
      done: 0, unchanged: 0, skipped: [], failed: [], cancelled: false, historyDepth: 0 };
    const steps = [];
    for (let i = 0; i < total; i++) {
      if (ctl.cancel) { rep.cancelled = true; break; }
      const it = items[i];
      if (i % 97 === 13) rep.skipped.push({ fileId: it.fileId, reason: "changed since the analysis" });
      else if (i % 331 === 200) rep.failed.push({ fileId: it.fileId, message: "Access is denied. (os error 5)" });
      else {
        rep.done++;
        steps.push({ fileId: it.fileId, from: it.from, to: it.to, undone: false, scanId: lib.scanId, gid: it.gid });
        markWritten(it);
        if (request.mode !== "copy") {
          const f = fileById.get(it.fileId);
          const p = splitPath(it.to);
          f.path = it.to; f.name = p.name; f.folder = p.folder;
        }
      }
      if (i % perTick === perTick - 1 || i === total - 1) {
        emit("output-progress", { opId: id, done: i + 1, total, current: it.to });
        await sleep(40);
      }
    }
    // inPlace: a file that already had its new name and place is written too
    for (const it of same) markWritten(it);
    purgeWritten();
    if (steps.length) {
      history.unshift({ opId: id, mode: request.mode, when: Date.now(), destination: rep.destination, folders: [...lib.folders],
        files: steps.length, remaining: steps.length, steps, tries: 0 });
      if (history.length > 50) history.length = 50;
    }
    rep.historyDepth = historyDepth();
    return rep;
  }

  // ---------- commands ----------
  const cmds = {
    get_settings: () => ({ ...settings }),
    set_settings: ({ settings: s }) => {
      const clamp = (v, lo, hi, d) => (Number.isFinite(v) ? Math.min(hi, Math.max(lo, Math.round(v))) : d);
      settings = {
        recursive: !!s.recursive, similarity: clamp(s.similarity, 30, 95, 60), useCache: !!s.useCache,
        loners: ["own", "together", "omit"].includes(s.loners) ? s.loners : "own",
        outputMode: ["copy", "move", "inPlace"].includes(s.outputMode) ? s.outputMode : "copy",
        destination: typeof s.destination === "string" ? s.destination : "", subfolders: !!s.subfolders,
        thumbSize: clamp(s.thumbSize, 120, 360, 180), theme: ["dark", "light", "system"].includes(s.theme) ? s.theme : "dark",
      };
      try { localStorage.setItem("ig-mock-settings", JSON.stringify(settings)); } catch { /* ignore */ }
      return { ...settings };
    },
    set_window_theme: () => null,
    pick_folders: () => {
      if (flags.has("cmderr")) throw "The folder dialog could not be opened.";
      return SAMPLE_FOLDERS[pickCount++ % SAMPLE_FOLDERS.length];
    },
    pick_destination: () => {
      if (flags.has("cmderr")) throw "The folder dialog could not be opened.";
      return SAMPLE_DESTS[destCount++ % SAMPLE_DESTS.length];
    },
    resolve_drop: ({ paths }) => {
      const out = [];
      const seen = new Set();
      for (const p of paths) {
        const f = /\.[a-z0-9]{2,5}$/i.test(p) ? p.slice(0, p.lastIndexOf("\\")) : p;
        if (!seen.has(lower(f))) { seen.add(lower(f)); out.push(f); }
      }
      return out;
    },
    start_scan: ({ request }) => {
      if (running) throw "An analysis is already running.";
      if (outRun) throw "Wait for the output to finish.";
      if (!request.folders.length) throw "Add at least one folder to analyse.";
      const id = ++scanId;
      const ctl = { cancel: false };
      running = ctl;
      runScan(id, request, ctl).then((fin) => { running = null; emit("scan-finished", fin); });
      return { scanId: id };
    },
    cancel_scan: () => { if (running) running.cancel = true; return null; },
    get_results: () => (lib && arr ? present() : null),

    set_similarity: ({ similarity, discardEdits }) => {
      needArrangement();
      if (arr.edited && !discardEdits) throw "edited";
      const T = Math.min(95, Math.max(30, Math.round(Number(similarity) || 60)));
      settings.similarity = T;
      try { localStorage.setItem("ig-mock-settings", JSON.stringify(settings)); } catch { /* ignore */ }
      const keepSingles = arr.singleIds;
      load(T, arr.written); // the written files keep their names and stay out
      arr.singleIds = keepSingles;
      return present();
    },
    set_loners: ({ rule }) => {
      needArrangement();
      if (!["own", "together", "omit"].includes(rule)) throw `Unknown rule: ${rule}`;
      settings.loners = rule;
      try { localStorage.setItem("ig-mock-settings", JSON.stringify(settings)); } catch { /* ignore */ }
      return present();
    },
    move_files: ({ fileIds, target }) => {
      needArrangement();
      const ids = fileIds.filter((i) => fileById.has(i) && !arr.written.has(i));
      if (!ids.length) throw "None of these images is in the arrangement.";
      if (target === "loners") return editStep(() => { detach(ids); tidy(); });
      if (target === "excluded") return editStep(() => { detach(ids); for (const i of ids) arr.excluded.add(i); tidy(); });
      if (target === "new") {
        return editStep(() => {
          detach(ids);
          tidy();
          if (ids.length >= 2) arr.groups.push({ id: nextGroupId++, ids: ids.slice(), name: null, edited: true });
        });
      }
      if (target && typeof target.group === "number") {
        const gid = target.group;
        const g = groupById(gid);
        if (g) {
          const moving = ids.filter((i) => !g.ids.includes(i));
          if (!moving.length) return present();
          return editStep(() => { detach(moving); g.ids.push(...moving); g.edited = true; tidy(); });
        }
        if (gid === arr.lonersId) return editStep(() => { detach(ids); tidy(); });
        const single = [...arr.singleIds].find(([, sid]) => sid === gid);
        if (single) {
          const [fid] = single;
          return editStep(() => {
            const moving = ids.filter((i) => i !== fid);
            detach(moving);
            tidy();
            arr.groups.push({ id: gid, ids: [fid, ...moving], name: arr.singleNames?.get(gid) || null, edited: true });
            arr.singleIds.delete(fid);
          });
        }
        throw `There is no group ${gid}.`;
      }
      throw "Unknown move target.";
    },
    merge_groups: ({ groupIds }) => {
      needArrangement();
      const gs = groupIds.map(groupById);
      if (gs.length < 2 || gs.some((g) => !g)) throw "Choose 2 or more groups to merge.";
      return editStep(() => {
        const [first, ...rest] = gs;
        for (const g of rest) { first.ids.push(...g.ids); g.ids = []; }
        first.edited = true;
        tidy();
      });
    },
    split_group: ({ groupId }) => {
      needArrangement();
      const g = groupById(groupId);
      if (!g || g.ids.length < 2) throw "Only a group of 2 or more images can be split.";
      return editStep(() => {
        const om = ordered(g.ids).map((m) => m.f);
        const ex = om[0];
        // the weakest link: the coarsest level at which the members differ
        let a = om.filter((f) => f._sub && ex._sub && f._sub.album === ex._sub.album);
        if (a.length === om.length) a = om.filter((f) => f._sub === ex._sub);
        if (a.length === om.length || !a.length) a = om.slice(0, Math.ceil(om.length / 2));
        const aIds = new Set(a.map((f) => f.id));
        const b = g.ids.filter((i) => !aIds.has(i));
        g.ids = g.ids.filter((i) => aIds.has(i));
        g.edited = true;
        const at = arr.groups.indexOf(g);
        arr.groups.splice(at + 1, 0, { id: nextGroupId++, ids: b, name: null, edited: true });
        tidy();
      });
    },
    attach_loners: () => {
      needArrangement();
      const grouped = inGroups();
      const loners = lib.files.filter((f) => !grouped.has(f.id) && !arr.excluded.has(f.id) && !arr.written.has(f.id));
      const shown = arr.groups.filter((g) => g.ids.length);
      if (!loners.length || !shown.length) throw "There is no image that matches nothing, or no group to attach it to.";
      if (flags.has("noattach")) throw `No image is close enough to a group: each one is below ${arr.similarity - 10}% to every group.`;
      // the mock attaches every loner to the group with the highest mean similarity (ties: lowest group id);
      // the real backend also requires at least similarity − 10
      return editStep(() => {
        const plan = loners.map((f) => {
          let best = null, bestS = -1;
          for (const g of shown) {
            let s = 0;
            for (const id of g.ids) s += sim(f, fileById.get(id));
            s /= g.ids.length;
            if (s > bestS || (s === bestS && g.id < best.id)) { best = g; bestS = s; }
          }
          return [f.id, best];
        });
        for (const [fid, g] of plan) { g.ids.push(fid); g.edited = true; }
      });
    },
    dissolve_group: ({ groupId }) => {
      needArrangement();
      const g = groupById(groupId);
      if (!g) throw `There is no group ${groupId}.`;
      return editStep(() => { g.ids = []; tidy(); });
    },
    rename_group: ({ groupId, name }) => {
      needArrangement();
      const n = String(name ?? "").replace(/^[\s.]+|[\s.]+$/g, "");
      const a = present();
      const target = a.groups.find((x) => x.id === groupId);
      if (!target) throw `There is no group ${groupId}.`;
      if (n) {
        if (/[\\/:*?"<>|\x00-\x1f]/.test(n)) throw "A group name cannot contain \\ / : * ? \" < > | or control characters.";
        if (RESERVED.test(n)) throw `“${n}” is a name that Windows keeps for itself.`;
        if (n.length > 80) throw "A group name can have at most 80 characters.";
        if (a.groups.some((x) => x.id !== groupId && lower(x.name) === lower(n))) throw `Another group is already called “${n}”.`;
        if (/^\d+$/.test(n)) throw "A name of digits only is reserved for the automatic numbering.";
      }
      return editStep(() => {
        const g = groupById(groupId);
        if (g) g.name = n || null;
        else if (groupId === arr.lonersId) arr.lonersName = n || null;
        else { if (!arr.singleNames) arr.singleNames = new Map(); arr.singleNames.set(groupId, n || null); }
      });
    },
    undo_edit: () => {
      needArrangement();
      const s = undo.pop();
      if (!s) throw "There is no edit to undo.";
      redo.push(snapshot());
      restore(s);
      return present();
    },
    redo_edit: () => {
      needArrangement();
      const s = redo.pop();
      if (!s) throw "There is no edit to redo.";
      undo.push(snapshot());
      restore(s);
      return present();
    },

    preview_output: ({ request }) => {
      needArrangement();
      return makePlan(request).plan;
    },
    apply_output: ({ request }) => {
      needArrangement();
      const { plan, items, same } = makePlan(request);
      if (plan.blocked) throw plan.blocked;
      if (!plan.files) throw "Nothing to do: every image already has its new name and place.";
      const id = ++opId;
      const ctl = { cancel: false };
      outRun = ctl;
      runOutput(id, request, items, same, ctl).then((rep) => {
        rep.unchanged = plan.unchanged;
        outRun = null;
        emit("output-finished", rep);
      });
      return { opId: id };
    },
    cancel_output: () => { if (outRun) outRun.cancel = true; return null; },
    get_history: () => {
      const newest = history.find((e) => e.remaining > 0);
      return history.map((e) => ({ opId: e.opId, mode: e.mode, when: e.when, destination: e.destination,
        folders: e.folders, files: e.files, remaining: e.remaining, canUndo: e === newest }));
    },
    undo_output: async () => {
      if (running) throw "Wait for the analysis to finish.";
      if (outRun) throw "Wait for the output to finish.";
      const e = history.find((x) => x.remaining > 0);
      if (!e) throw "There is no output to undo.";
      await sleep(Math.min(1500, 200 + e.remaining * 2));
      e.tries++;
      const rep = { opId: e.opId, mode: e.mode, restored: 0, removed: 0, refused: [], failed: [], remaining: 0, historyDepth: 0 };
      const todo = e.steps.filter((s) => !s.undone);
      for (let i = todo.length - 1; i >= 0; i--) {
        const s = todo[i];
        if (e.tries === 1 && i % 41 === 5 && (s.fileId < 0 || flags.has("refuse"))) {
          rep.refused.push({ path: s.to, reason: e.mode === "copy" ? "the copy was changed since the output" : "changed since the output" });
          continue;
        }
        s.undone = true;
        if (e.mode === "copy") rep.removed++;
        else {
          rep.restored++;
          const f = fileById.get(s.fileId);
          if (f && lib && lower(f.path) === lower(s.to)) { const p = splitPath(s.from); f.path = s.from; f.name = p.name; f.folder = p.folder; }
        }
        // a file of this arrangement is no longer written: back to its group, else to "matches nothing"
        if (lib && arr && s.scanId === lib.scanId && arr.written.has(s.fileId)) {
          const w = arr.written.get(s.fileId);
          arr.written.delete(s.fileId);
          const g = groupById(w.gid);
          if (g && !g.ids.includes(s.fileId)) g.ids.push(s.fileId);
        }
      }
      if (arr) purgeWritten();
      e.remaining = e.steps.filter((s) => !s.undone).length;
      rep.remaining = e.remaining;
      rep.historyDepth = historyDepth();
      return rep;
    },
    clear_history: () => { history = []; return null; },

    open_file: ({ fileId }) => { window.dispatchEvent(new CustomEvent("mock-action", { detail: { cmd: "open_file", id: fileId } })); return null; },
    reveal_file: ({ fileId }) => { window.dispatchEvent(new CustomEvent("mock-action", { detail: { cmd: "reveal_file", id: fileId } })); return null; },
    open_folder: ({ path }) => { window.dispatchEvent(new CustomEvent("mock-action", { detail: { cmd: "open_folder", path } })); return null; },
    copy_text: async ({ text }) => { try { await navigator.clipboard.writeText(text); } catch { /* not allowed */ } return null; },
    cache_info: () => ({ entries: 18213, bytes: 14_680_064, path: "%LOCALAPPDATA%\\ImageGrouper\\cache.sqlite" }),
    clear_cache: () => {
      if (flags.has("cmderr")) throw "The cache file is locked by another program.";
      if (running) throw "The cache cannot be cleared while an analysis runs.";
      return null;
    },
    app_info: () => ({ version: "2.0.0 (mock)", cachePath: "%LOCALAPPDATA%\\ImageGrouper\\cache.sqlite",
      settingsPath: "%APPDATA%\\ImageGrouper\\settings.json", historyPath: "%APPDATA%\\ImageGrouper\\history.json" }),
  };

  return {
    async invoke(cmd, args = {}) {
      await sleep(cmd === "get_results" ? 50 : 25);
      const fn = cmds[cmd];
      if (!fn) throw `Unknown command: ${cmd}`;
      const out = await fn(args);
      return out && typeof out === "object" ? structuredClone(out) : out;
    },
    async listen(name, cb) {
      listeners[name].add(cb);
      return () => listeners[name].delete(cb);
    },
    async onDragDrop(cb) {
      // Browser stand-in for Tauri's native drag-drop events. Browsers do not
      // expose real paths, so dropped items get made-up ones.
      const has = (e) => e.dataTransfer && [...e.dataTransfer.types].includes("Files");
      let depth = 0;
      let last = null;
      window.addEventListener("dragenter", (e) => { if (!has(e)) return; e.preventDefault(); if (depth++ === 0) cb({ type: "enter", paths: [], position: { x: e.clientX, y: e.clientY } }); });
      window.addEventListener("dragover", (e) => { if (!has(e)) return; e.preventDefault(); last = { x: e.clientX, y: e.clientY }; cb({ type: "over", position: last }); });
      window.addEventListener("dragleave", (e) => { if (!has(e)) return; if (--depth <= 0) { depth = 0; cb({ type: "leave" }); } });
      window.addEventListener("drop", (e) => {
        if (!has(e)) return;
        e.preventDefault(); depth = 0;
        const names = [...e.dataTransfer.files].map((f) => f.name);
        cb({ type: "drop", paths: names.map((n) => `C:\\Desktop\\${n}`), position: { x: e.clientX, y: e.clientY } });
      });
      return () => {};
    },
    thumbUrl(sid, fileId) {
      const f = fileById.get(fileId);
      if (!f || !lib || sid !== lib.scanId || f._thumbFails) return "data:,"; // fails to load, like a 404/415
      if (!f._url) f._url = sceneSvg(f);
      return f._url;
    },
  };
}
