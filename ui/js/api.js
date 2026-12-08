// Backend adapter: the only module that talks to the backend, and only
// through docs/IPC.md. It turns an Arrangement (files + groups of member file
// ids) into the view model the shared UI modules use: a list of sections whose
// members carry their own file data.
//
// Inside the app (origin tauri.localhost) the mock loads only with ?mock in
// the URL; without the backend the app shows an error page, never fake data.

const params = new URLSearchParams(location.search);
const T = window.__TAURI__;
const mockAllowed = location.hostname !== "tauri.localhost" || params.has("mock");

export const isMock = !T && mockAllowed;
export const backendMissing = !T && !mockAllowed;

let backend = null;

export async function initApi() {
  if (backendMissing) throw new Error("The app's backend did not load.");
  if (T) {
    backend = {
      invoke: (cmd, args) => T.core.invoke(cmd, args),
      listen: (name, cb) => T.event.listen(name, (e) => cb(e.payload)),
      // Tauri gives physical pixels; the page works in CSS pixels
      onDragDrop: (cb) => T.webview.getCurrentWebview().onDragDropEvent((e) => {
        const p = e.payload || {};
        const dpr = window.devicePixelRatio || 1;
        cb({ ...p, position: p.position ? { x: p.position.x / dpr, y: p.position.y / dpr } : null });
      }),
      thumbUrl: (scanId, fileId, w) => `http://thumb.localhost/${scanId}/${fileId}?w=${w}`,
    };
    return;
  }
  const mock = await import("./mock.js");
  backend = mock.createMockBackend(params);
}

const call = (cmd, args) => backend.invoke(cmd, args);

/** A rejected command gives a string (IPC.md); normalise anything else to one. */
export function errText(e) {
  if (typeof e === "string") return e;
  if (e && typeof e.message === "string") return e.message;
  try { return JSON.stringify(e); } catch { return String(e); }
}

// Every thumbnail URL is built here, so the scheme can change in one place.
// `w` is in device pixels: Math.round(cssBox × devicePixelRatio).
export function thumbUrl(scanId, fileId, w) {
  return backend.thumbUrl(scanId, fileId, Math.max(1, Math.round(w)));
}

// ---------- settings, app, cache ----------
export const DEFAULT_SETTINGS = {
  recursive: true, similarity: 60, useCache: true, loners: "own",
  outputMode: "copy", destination: "", subfolders: false, thumbSize: 180, theme: "dark",
};

const cacheView = (c) => ({ rows: c.entries, bytes: c.bytes, path: c.path });

/** Everything the UI needs at start: { appVersion, settings, cache, settingsError }. */
export async function getStartup() {
  let settings = DEFAULT_SETTINGS, settingsError = null;
  try { settings = { ...DEFAULT_SETTINGS, ...(await call("get_settings")) }; }
  catch (e) { settingsError = errText(e); }
  const [info, cache] = await Promise.all([
    call("app_info").catch(() => ({ version: "" })),
    call("cache_info").catch(() => ({ entries: 0, bytes: 0, path: "" })),
  ]);
  return { appVersion: info.version, settings, cache: cacheView(cache), settingsError };
}

export const saveSettings = (settings) => call("set_settings", { settings });
export const setWindowTheme = (theme) => call("set_window_theme", { theme });
export const cacheInfo = async () => cacheView(await call("cache_info"));
export async function clearCache() { await call("clear_cache"); return cacheInfo(); }

// ---------- folders ----------
export const pickFolders = () => call("pick_folders");
export const pickDestination = () => call("pick_destination");
export const resolveDrop = (paths) => call("resolve_drop", { paths });

// ---------- analysis ----------
export function startScan(folders, s) {
  return call("start_scan", { request: { folders, recursive: s.recursive, useCache: s.useCache } });
}
export const cancelScan = () => call("cancel_scan");
export const onScanProgress = (cb) => backend.listen("scan-progress", cb);
export const onScanFinished = (cb) => backend.listen("scan-finished", cb);
/** cb receives { type: "enter"|"over"|"drop"|"leave", paths, position (CSS px or null) }. */
export const onDragDrop = (cb) => backend.onDragDrop(cb);

// ---------- the arrangement: the view model ----------
let raw = null; // the last Arrangement

const extOf = (name) => { const i = name.lastIndexOf("."); return i > 0 ? name.slice(i) : ""; };

function memberView(f, m, gid) {
  return {
    id: f.id, path: f.path, name: f.name, folder: f.folder, root: f.root, size: f.size,
    mtime: f.modified / 1000, // format.js takes seconds
    width: f.width, height: f.height, format: f.format, ext: extOf(f.name),
    newName: m ? m.newName : null, match: m ? m.match : null, exemplar: m ? !!m.exemplar : false, gid,
  };
}

/**
 * Sections, in this order: every group of kind "group"; "Matches nothing" (the
 * singles, or the one "loners" group); "Left out" (Arrangement.excluded).
 * Each section: { key, kind: "group"|"loners"|"excluded", gid, name, folderName,
 * custom, cohesion, edited, members }.
 */
function buildView(a) {
  const files = new Map(a.files.map((f) => [f.id, f]));
  const groups = [];
  const lonerMembers = [];
  let lonerGroup = null;
  let outputCount = 0;
  for (const g of a.groups) {
    const members = [];
    for (const m of g.members) {
      const f = files.get(m.fileId);
      if (f) members.push(memberView(f, m, g.id));
    }
    outputCount += members.length;
    if (g.kind === "group") {
      groups.push({ key: `g${g.id}`, kind: "group", gid: g.id, name: g.name, folderName: g.folderName,
        custom: !!g.custom, cohesion: g.cohesion, edited: !!g.edited, members,
        written: g.written || 0, nextName: nextName(g) });
    } else {
      if (g.kind === "loners") lonerGroup = g;
      lonerMembers.push(...members);
    }
  }
  // LonerRule "omit": the images that match nothing, written nowhere (no new name)
  for (const id of a.omitted || []) {
    const f = files.get(id);
    if (f) lonerMembers.push({ ...memberView(f, null, null), omitted: true });
  }
  const nGroups = groups.length;
  groups.push({ key: "loners", kind: "loners", gid: lonerGroup ? lonerGroup.id : null,
    name: lonerGroup ? lonerGroup.name : null, folderName: lonerGroup ? lonerGroup.folderName : null,
    custom: lonerGroup ? !!lonerGroup.custom : false, cohesion: null, edited: false, rule: a.loners, members: lonerMembers,
    canAttach: lonerMembers.length > 0 && nGroups > 0,
    written: lonerGroup ? lonerGroup.written || 0 : 0, nextName: lonerGroup ? nextName(lonerGroup) : null });
  const excluded = [];
  for (const id of a.excluded) { const f = files.get(id); if (f) excluded.push(memberView(f, null, null)); }
  groups.push({ key: "excluded", kind: "excluded", gid: null, name: null, folderName: null, custom: false,
    cohesion: null, edited: false, rule: a.loners, members: excluded });
  return {
    scanId: a.scanId, folders: a.folders, similarity: a.similarity, loners: a.loners,
    groups, summary: a.summary, errors: a.errors, errorCount: a.errorCount, capped: !!a.capped,
    edited: !!a.edited, editUndoDepth: a.editUndoDepth || 0, editRedoDepth: a.editRedoDepth || 0,
    historyDepth: a.historyDepth || 0, fileCount: a.files.length, outputCount,
    writtenCount: (a.written || []).length,
  };
}

/** The first new name of a group without its extension ("1_4"): where its members count on from. */
function nextName(g) {
  const first = g.members[0];
  if (!first) return null;
  const n = first.newName;
  const i = n.lastIndexOf(".");
  return i > 0 ? n.slice(0, i) : n;
}

/** The arrangement of the last completed analysis as the view model; null before the first one. */
export async function getResults() {
  raw = await call("get_results");
  return raw ? buildView(raw) : null;
}

async function edit(cmd, args) {
  raw = await call(cmd, args);
  return buildView(raw);
}

export const setSimilarity = (similarity, discardEdits) => edit("set_similarity", { similarity, discardEdits: !!discardEdits });
export const setLoners = (rule) => edit("set_loners", { rule });
/** target: { group: id } | "new" | "loners" | "excluded" */
export const moveFiles = (fileIds, target) => edit("move_files", { fileIds, target });
export const mergeGroups = (groupIds) => edit("merge_groups", { groupIds });
export const splitGroup = (groupId) => edit("split_group", { groupId });
export const attachLoners = () => edit("attach_loners");
export const dissolveGroup =(groupId) => edit("dissolve_group", { groupId });
export const renameGroup = (groupId, name) => edit("rename_group", { groupId, name });
export const undoEdit = () => edit("undo_edit");
export const redoEdit = () => edit("redo_edit");

// ---------- output and history ----------
export const previewOutput = (request) => call("preview_output", { request });
export const applyOutput = (request) => call("apply_output", { request });
export const cancelOutput = () => call("cancel_output");
export const onOutputProgress = (cb) => backend.listen("output-progress", cb);
export const onOutputFinished = (cb) => backend.listen("output-finished", cb);
export const getHistory = () => call("get_history");
export const undoOutput = () => call("undo_output");
export const clearHistory = () => call("clear_history");

// ---------- shell ----------
export const openFile = (fileId) => call("open_file", { fileId });
export const revealFile = (fileId) => call("reveal_file", { fileId });
export const openFolder = (path) => call("open_folder", { path });
export const copyText = (text) => call("copy_text", { text });

/** { errors (at most 2,000), errorCount } of the last arrangement. */
export function getErrors() {
  return { errors: raw?.errors || [], errorCount: raw?.errorCount || 0 };
}

/** The file of an id in the last arrangement (for names in reports). */
export function fileOf(id) {
  return raw ? raw.files.find((f) => f.id === id) || null : null;
}
