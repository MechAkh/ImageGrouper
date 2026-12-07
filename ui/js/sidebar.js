// Sidebar: folder list (drop zone, Add, Remove, Delete key), options, the
// similarity slider (regroups the arrangement in memory), the rule for images
// that match nothing, theme and the Analyse / Cancel button.
import { $, h, icon, debounce } from "./dom.js";
import { state, subscribe } from "./state.js";
import { formatCount, formatSize } from "./format.js";

export const SIM = { min: 30, max: 95 };

export function initSidebar(app) {
  const list = $("#folder-list");
  const removeBtn = $("#remove-folder");
  const scanBtn = $("#scan-btn");
  const recursive = $("#opt-recursive");
  const cache = $("#opt-cache");
  const sim = $("#opt-similarity");
  const simNum = $("#similarity-num");
  const simField = $("#similarity-field");
  const loners = $("#opt-loners");

  $("#add-folders").addEventListener("click", () => app.pickFolders());
  removeBtn.addEventListener("click", () => app.removeFolder(state.selectedFolder));
  $("#clear-cache").addEventListener("click", () => app.clearCache());
  scanBtn.addEventListener("click", () => (state.scanning ? app.cancelScan() : app.startScan()));

  recursive.addEventListener("change", () => app.changeSetting({ recursive: recursive.checked }));
  cache.addEventListener("change", () => app.changeSetting({ useCache: cache.checked }));
  loners.addEventListener("change", () => app.setLoners(loners.value));
  for (const r of document.querySelectorAll('input[name="theme"]')) {
    r.addEventListener("change", () => { if (r.checked) app.changeSetting({ theme: r.value }); });
  }

  // ---- similarity: release, 250 ms without movement, or a typed value ----
  const clampSim = (v) => Math.min(SIM.max, Math.max(SIM.min, Math.round(Number(v))));
  const commit = (v) => { idle.cancel(); app.regroup(clampSim(v)); };
  const idle = debounce(() => commit(sim.value), 250);
  sim.addEventListener("input", () => { paintSim(Number(sim.value)); idle(); });
  sim.addEventListener("change", () => commit(sim.value));
  simNum.addEventListener("change", () => {
    if (simNum.value === "" || !Number.isFinite(Number(simNum.value))) { renderSimilarity(); return; }
    const v = clampSim(simNum.value);
    sim.value = String(v);
    paintSim(v);
    commit(v);
  });
  simNum.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); renderSimilarity(); simNum.blur(); } });

  function paintSim(v) {
    if (document.activeElement !== simNum) simNum.value = String(v);
    sim.style.setProperty("--fill", `${((v - SIM.min) / (SIM.max - SIM.min)) * 100}%`);
    sim.setAttribute("aria-valuetext", `${v}%`);
  }

  // folder list: selection with the mouse and the arrows, Delete removes
  list.addEventListener("click", (e) => {
    const item = e.target.closest(".folder");
    if (!item) return;
    app.selectFolder(Number(item.dataset.i));
  });
  list.addEventListener("keydown", (e) => {
    const n = state.folders.length;
    if (!n) return;
    const i = state.selectedFolder;
    if (e.key === "ArrowDown") { e.preventDefault(); app.selectFolder(Math.min(n - 1, i + 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); app.selectFolder(Math.max(0, i - 1)); }
    else if (e.key === "Home") { e.preventDefault(); app.selectFolder(0); }
    else if (e.key === "End") { e.preventDefault(); app.selectFolder(n - 1); }
    else if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); e.stopPropagation(); if (i >= 0) app.removeFolder(i); }
  });
  list.addEventListener("focus", () => { if (state.selectedFolder < 0 && state.folders.length) app.selectFolder(0); });

  function renderFolders() {
    $("#folder-count").textContent = state.folders.length ? formatCount(state.folders.length) : "";
    if (!state.folders.length) {
      list.replaceChildren(h("div", { class: "folders-empty" }, icon("drop", 22), h("span", null, "Drop folders here"), h("span", null, "or use Add folders")));
      list.removeAttribute("aria-activedescendant");
    } else {
      list.replaceChildren(...state.folders.map((f, i) => h("div", {
        class: "folder", role: "option", id: `folder-${i}`, title: f,
        "aria-selected": i === state.selectedFolder ? "true" : "false", dataset: { i: String(i) },
      }, f)));
      if (state.selectedFolder >= 0) {
        list.setAttribute("aria-activedescendant", `folder-${state.selectedFolder}`);
        document.getElementById(`folder-${state.selectedFolder}`)?.scrollIntoView({ block: "nearest" });
      }
    }
    removeBtn.disabled = state.selectedFolder < 0;
  }

  /** The slider shows the level the arrangement was grouped at; before one, the stored setting. */
  function renderSimilarity() {
    const r = state.results;
    const v = r ? r.similarity : state.settings?.similarity ?? 60;
    const usable = !!r && r.fileCount > 0 && !state.scanning && !state.outputBusy;
    sim.disabled = !usable;
    simNum.disabled = !usable;
    simField.classList.toggle("off", !usable);
    if (document.activeElement !== sim) sim.value = String(v);
    paintSim(Number(sim.value));
    simNum.value = String(Number(sim.value));
    $("#similarity-hint").textContent = r ? "Higher: stricter, more and smaller groups."
      : "Higher: stricter, more and smaller groups. It can be changed after the analysis.";
  }

  function renderSettings() {
    const s = state.settings;
    if (!s) return;
    recursive.checked = s.recursive;
    cache.checked = s.useCache;
    loners.value = state.results?.loners || s.loners;
    loners.disabled = state.scanning || !!state.outputBusy;
    for (const r of document.querySelectorAll('input[name="theme"]')) r.checked = r.value === s.theme;
  }

  function renderCache() {
    const c = state.cache;
    $("#cache-stats").textContent = c.rows ? `${formatCount(c.rows)} images, ${formatSize(c.bytes)}` : "empty";
    $("#clear-cache").disabled = !c.rows || state.scanning;
  }

  function renderScan() {
    $("#side-body").disabled = state.scanning || !!state.outputBusy;
    const n = state.folders.length;
    const nf = n === 1 ? "1 folder" : `${formatCount(n)} folders`;
    if (state.scanning) {
      scanBtn.textContent = "Cancel";
      scanBtn.className = "btn big cancel-scan";
      scanBtn.disabled = false;
      scanBtn.title = "Stop the analysis. The groups shown before stay as they were.";
    } else {
      scanBtn.className = "btn primary big";
      scanBtn.textContent = !n ? "Add a folder to analyse" : `Analyse ${nf}`;
      scanBtn.disabled = !n || !!state.outputBusy;
      scanBtn.title = "";
    }
  }

  subscribe((k) => {
    if (k.has("folders") || k.has("selectedFolder")) renderFolders();
    if (k.has("settings") || k.has("results") || k.has("scanning") || k.has("outputBusy")) renderSettings();
    if (k.has("settings") || k.has("results") || k.has("scanning") || k.has("outputBusy") || k.has("similarity")) renderSimilarity();
    if (k.has("cache") || k.has("scanning")) renderCache();
    if (k.has("folders") || k.has("scanning") || k.has("outputBusy")) renderScan();
  });
  renderFolders(); renderSettings(); renderSimilarity(); renderCache(); renderScan();
}
