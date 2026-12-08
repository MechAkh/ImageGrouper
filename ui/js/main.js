// Boot and app-level actions: settings, folders, analysis, events, drag and drop.
import * as api from "./api.js";
import { errText, isMock, backendMissing } from "./api.js";
import { $, h, icon, debounce } from "./dom.js";
import { state, set, subscribe } from "./state.js";
import { formatDuration, formatCount, plural } from "./format.js";
import { initSidebar } from "./sidebar.js";
import { initPanels } from "./panels.js";
import { initResults } from "./results.js";
import { initOutput } from "./output.js";
import { info, toast } from "./dialogs.js";
import { confirmBox } from "./confirm.js";
import "./contextmenu.js";

let results = null;
let output = null;

// ---------- settings ----------
const saveSettings = debounce(async () => {
  try {
    const s = await api.saveSettings({ ...state.settings });
    // keep values the user changed while the save was in flight (the slider, the destination field)
    set({ settings: { ...s, thumbSize: state.settings.thumbSize ?? s.thumbSize, destination: state.settings.destination ?? s.destination,
      similarity: state.results ? state.results.similarity : s.similarity, loners: state.results ? state.results.loners : s.loners } });
  } catch (e) { toast({ kind: "error", text: `Could not save the settings: ${errText(e)}` }); }
}, 300);

function applyTheme(theme) {
  document.documentElement.dataset.theme = theme === "light" || theme === "system" ? theme : "dark";
}

const app = {
  changeSetting(patch) {
    set({ settings: { ...state.settings, ...patch } });
    if (patch.theme) {
      applyTheme(patch.theme);
      api.setWindowTheme(patch.theme).catch(() => {});
    }
    saveSettings();
  },
  applyResults(r) { results.applyResults(r, true); },
  /** After an output (clear: the selection too) or an undo of one: written files leave or come back. */
  applyAfterOutput(r, clear = false) { results.applyAfterOutput(r, clear); },
  selectionIds() { return results.selectionIds(); },
  writeSelected() { return output.writeSelected(); },
  regroup(v) { return results.regroup(v); },
  setLoners(rule) { return results.setLoners(rule); },
  openHistory() { return output.openHistory(); },

  // ---------- folders ----------
  addFolders(paths) {
    const have = new Set(state.folders.map((f) => f.toLowerCase()));
    const add = paths.filter((p) => p && !have.has(p.toLowerCase()) && (have.add(p.toLowerCase()), true));
    if (!add.length) return 0;
    const folders = [...state.folders, ...add];
    set({ folders, selectedFolder: folders.length - 1 });
    return add.length;
  },
  async pickFolders() {
    if (state.scanning) return;
    try {
      const paths = await api.pickFolders();
      if (paths.length) app.addFolders(paths);
    } catch (e) { toast({ kind: "error", text: `Could not open the folder dialog: ${errText(e)}` }); }
  },
  removeFolder(i) {
    if (state.scanning || i < 0 || i >= state.folders.length) return;
    const folders = state.folders.filter((_, k) => k !== i);
    set({ folders, selectedFolder: folders.length ? Math.min(i, folders.length - 1) : -1 });
  },
  selectFolder(i) { set({ selectedFolder: i }); },

  async clearCache() {
    try {
      const c = await api.clearCache();
      set({ cache: c });
      toast({ text: "Cache cleared. The next analysis reads every picture again." });
    } catch (e) { toast({ kind: "error", text: `Could not clear the cache: ${errText(e)}` }); }
  },

  // ---------- analysis ----------
  async startScan() {
    if (state.scanning || state.outputBusy || !state.folders.length) return;
    if (state.results?.edited) {
      const ok = await confirmBox({
        title: "Analyse again?",
        text: "A new analysis replaces the groups and discards your manual changes: moved images, merged, split and renamed groups, and the images you left out. The output history stays.",
        okText: "Analyse again", cancelText: "Keep my changes", danger: true,
      });
      if (!ok) return;
    }
    saveSettings.flush();
    try {
      await api.startScan(state.folders.slice(), state.settings);
      state.ticked.clear();
      // the previous arrangement stays in the backend until this analysis completes
      set({ scanning: true, focus: null, lastSummary: null });
    } catch (e) { toast({ kind: "error", text: `The analysis did not start: ${errText(e)}` }); }
  },
  async cancelScan() {
    try { await api.cancelScan(); } catch (e) { toast({ kind: "error", text: `Could not cancel: ${errText(e)}` }); }
  },
  async showErrors() {
    const { errors, errorCount } = api.getErrors();
    const text = errorCount > errors.length
      ? `These files were skipped. The rest of the analysis is not affected. Showing the first ${formatCount(errors.length)} of ${formatCount(errorCount)}.`
      : "These files were skipped. The rest of the analysis is not affected.";
    await info(errorCount ? plural(errorCount, "file could not be read", "files could not be read") : "No unreadable files",
      errorCount ? text : null,
      errors.map((e) => ({ main: e.path, sub: e.message })));
  },

  onStageMode(mode) {
    if (results) results.show(mode === "list");
  },
};

async function loadResults(keepScroll = false) {
  const r = await api.getResults();
  if (r) {
    if (!state.folders.length && r.folders?.length) set({ folders: [...r.folders], selectedFolder: -1 });
    results.applyResults(r, keepScroll);
  } else if (state.results) {
    set({ results: null });
  }
  return r;
}

async function onFinished(f) {
  if (f.status === "completed") {
    let r = null;
    try {
      r = await loadResults(false);
      const s = r?.summary;
      if (s) {
        toast({ kind: "success", text: r.fileCount
          ? `Put ${plural(s.grouped, "image", "images")} into ${plural(s.groups, "group", "groups")}; ${plural(s.loners, "image matches", "images match")} nothing. The analysis took ${formatDuration(s.elapsedMs / 1000)}.`
          : "The analysis found no images." });
      }
    } catch (e) { toast({ kind: "error", text: `Could not load the groups: ${errText(e)}` }); }
    set({ scanning: false, progress: null });
    api.cacheInfo().then((c) => set({ cache: c })).catch(() => {});
    return;
  }
  // a cancelled or failed analysis changes nothing: show the previous arrangement again
  set({ scanning: false, progress: null });
  try { await loadResults(true); } catch { /* none */ }
  if (f.status === "cancelled") toast({ text: "Analysis cancelled. Nothing was changed." });
  else await info("The analysis failed", f.message || "The analysis stopped with an unknown error. Nothing was changed.");
}

// ---------- drag and drop from Explorer ----------
function installDrop() {
  const veil = $("#drop-veil");
  const destRow = $("#out-dest-row");
  const overDest = (pos) => {
    if (!pos || !output.destVisible()) return false;
    const el = document.elementFromPoint(pos.x, pos.y);
    return !!el && !!el.closest("#out-dest-row");
  };
  let lastPos = null;
  return api.onDragDrop(async (p) => {
    if (p.type === "enter" || p.type === "over") {
      if (p.position) lastPos = p.position;
      const onDest = overDest(lastPos);
      destRow.classList.toggle("drop-on", onDest);
      veil.hidden = state.scanning || onDest;
      return;
    }
    veil.hidden = true;
    destRow.classList.remove("drop-on");
    if (p.type !== "drop" || !p.paths?.length) { lastPos = null; return; }
    const onDest = overDest(p.position || lastPos);
    lastPos = null;
    try {
      const dirs = await api.resolveDrop(p.paths);
      if (onDest) {
        if (dirs.length) { output.setDestination(dirs[0]); toast({ text: `Destination: ${dirs[0]}` }); }
        return;
      }
      if (state.scanning) { toast({ text: "Wait for the analysis to finish, then drop the folders again." }); return; }
      const n = app.addFolders(dirs);
      toast({ text: n ? `Added ${plural(n, "folder", "folders")}.` : "These folders are already in the list." });
    } catch (e) { toast({ kind: "error", text: `Could not add the dropped items: ${errText(e)}` }); }
  });
}

function fillIcons() {
  for (const el of document.querySelectorAll("[data-icon]")) {
    el.replaceChildren(icon(el.dataset.icon, el.classList.contains("veil-ico") ? 40 : 16));
  }
}

// Inside the app without its backend: an error page and nothing else.
function showBackendMissing() {
  document.body.replaceChildren(h("div", { class: "fatal", id: "fatal", role: "alert" },
    icon("warn", 40),
    h("h1", null, "The app's backend did not load"),
    h("p", null, "Nothing can be analysed or written. Close Image Grouper and start it again. If this keeps happening, reinstall it.")));
}

async function boot() {
  if (backendMissing) { showBackendMissing(); return; }
  fillIcons();
  await api.initApi();
  const st = await api.getStartup();
  applyTheme(st.settings.theme);
  api.setWindowTheme(st.settings.theme).catch(() => {});
  $("#app-version").textContent = st.appVersion ? `Version ${st.appVersion}` : "";
  let historyCount = 0;
  try { historyCount = (await api.getHistory()).filter((e) => e.remaining > 0).length; } catch { /* shown as none */ }
  set({ appVersion: st.appVersion, settings: st.settings, cache: st.cache, scanning: false, folders: [], selectedFolder: -1,
    outputBusy: false, historyCount });
  initSidebar(app);
  results = initResults(app);
  output = initOutput(app);
  initPanels(app);
  if (st.settingsError) toast({ kind: "error", text: `The settings could not be read; using the defaults: ${st.settingsError}` });

  await api.onScanProgress((p) => set({ progress: p, scanning: true }));
  await api.onScanFinished(onFinished);
  await output.listen();
  await installDrop();

  try { await loadResults(false); }
  catch (e) { toast({ kind: "error", text: `Could not load the groups: ${errText(e)}` }); }

  if (isMock) {
    window.addEventListener("mock-action", (e) => {
      const d = e.detail;
      const what = d.cmd === "open_file" ? `open ${results.fileName(d.id)} in the default app`
        : d.cmd === "reveal_file" ? `show ${results.fileName(d.id)} in Explorer` : `open the folder ${d.path}`;
      toast({ text: `Mock backend: would ${what}` });
    });
  }
}

subscribe(() => {});
boot().catch((e) => {
  console.error(e);
  toast({ kind: "error", text: `The app could not start: ${errText(e)}` });
});
