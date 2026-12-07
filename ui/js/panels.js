// The stage panels that are not the group list: first run, ready to analyse,
// analysing progress and "no images found".
import { $, h, icon } from "./dom.js";
import { state, subscribe } from "./state.js";
import { formatCount, formatDuration, plural, elideMiddle } from "./format.js";

// The three phases of docs/IPC.md.
const PHASES = [
  ["discovering", "Finding images"],
  ["embedding", "Reading pictures"],
  ["grouping", "Grouping"],
];
const PHASE_TITLE = {
  discovering: "Finding images",
  embedding: "Reading what is in each picture",
  grouping: "Putting the pictures into groups",
};

export function initPanels(app) {
  const panel = $("#panel");
  let mode = null;
  let scanEls = null;

  function historyLink() {
    if (!state.historyCount) return null;
    const b = h("button", { class: "link-btn", type: "button" }, `History: ${plural(state.historyCount, "earlier output", "earlier outputs")} can be undone`);
    b.addEventListener("click", () => app.openHistory());
    return b;
  }

  function firstRun() {
    const add = h("button", { class: "btn primary", type: "button" }, icon("plus", 16), "Add folders");
    add.addEventListener("click", () => app.pickFolders());
    return h("div", { class: "panel" },
      h("div", { class: "hero" },
        icon("drop", 52),
        h("h1", null, "Drop folders here to sort their pictures into groups"),
        h("p", null, "Pictures of the same scene, trip or subject end up in one group. Folders, drives and network shares all work."),
        add),
      h("ol", { class: "steps" },
        h("li", null, h("strong", null, "Add folders"), h("span", null, "Everything inside them is analysed.")),
        h("li", null, h("strong", null, "Analyse and correct"), h("span", null, "Change the similarity, then move images between groups and name the groups.")),
        h("li", null, h("strong", null, "Write the groups"), h("span", null, "Copy, move or rename the files as <group>_<n>, with Undo."))),
      h("div", { class: "row hero-foot" }, historyLink()));
  }

  function ready() {
    const s = state.settings;
    const n = state.folders.length;
    const nf = n === 1 ? "1 folder" : `${formatCount(n)} folders`;
    const scan = h("button", { class: "btn primary", type: "button" }, "Analyse now");
    scan.addEventListener("click", () => app.startScan());
    return h("div", { class: "panel" }, h("div", { class: "card" },
      h("h1", null, `Analyse ${nf}`),
      h("dl", { class: "kv" },
        h("dt", null, "Subfolders"), h("dd", null, s.recursive ? "Included" : "Not included"),
        h("dt", null, "Cached analysis"), h("dd", null, s.useCache ? (state.cache.rows ? `Reused, ${formatCount(state.cache.rows)} images known` : "Reused when there is one") : "Off, every picture is read again"),
        h("dt", null, "Similarity"), h("dd", null, `${s.similarity}%, you can change it after the analysis`)),
      h("div", { class: "row" }, scan, h("span", { class: "hint" }, "You can drop more folders anywhere on the window.")),
      historyLink()));
  }

  function noImages() {
    const r = state.results;
    const sm = r?.summary;
    const scan = h("button", { class: "btn", type: "button" }, "Analyse again");
    scan.addEventListener("click", () => app.startScan());
    return h("div", { class: "panel" }, h("div", { class: "card" },
      h("h1", null, "No images found"),
      h("p", null, `None of the ${plural(r?.folders.length || state.folders.length, "folder", "folders")} holds an image that could be read${state.settings.recursive ? ", subfolders included" : ". Subfolders were not included: turn on “Include subfolders” to look inside them"}.`),
      sm && sm.skipped ? h("p", null, `${plural(sm.skipped, "online-only file was", "online-only files were")} skipped. Make them available on this PC to include them.`) : null,
      h("div", { class: "row" }, scan, state.errorCount ? errorsLink(state.errorCount) : null)));
  }

  function errorsLink(n) {
    const b = h("button", { class: "link-btn", type: "button" }, `Show the ${plural(n, "unreadable file", "unreadable files")}`);
    b.addEventListener("click", () => app.showErrors());
    return b;
  }

  function scanning() {
    const title = h("div", { class: "scan-title" }, "Starting the analysis");
    const step = h("div", { class: "scan-step" }, " ");
    const pct = h("div", { class: "scan-pct" }, "");
    const phases = h("ol", { class: "phases", "aria-label": "Analysis steps" });
    const barFill = h("b", { style: { width: "0%" } });
    const bar = h("div", { class: "bar indeterminate", role: "progressbar", "aria-label": "Analysis progress", "aria-valuemin": "0", "aria-valuemax": "100" }, barFill);
    const counts = h("span", null, " ");
    const online = h("span", { class: "online", hidden: true, title: "Cloud files that are not on this PC (for example OneDrive “online-only” files). They are not downloaded or read." });
    const bytes = h("span", { class: "bytes" }, "");
    const fps = h("strong", null, "—"), cached = h("strong", null, "—"), eta = h("strong", null, "—"), errs = h("strong", null, "0");
    const fpsLabel = h("span", null, "Speed");
    const errBox = h("div", { class: "stat-box" }, h("span", null, "Unreadable files"), errs);
    const current = h("div", { class: "current", "aria-live": "off" }, " ");
    const cancel = h("button", { class: "btn", type: "button" }, "Cancel");
    cancel.addEventListener("click", () => app.cancelScan());
    scanEls = { title, step, pct, phases, bar, barFill, counts, online, bytes, fps, fpsLabel, cached, eta, errs, errBox, current };
    return h("div", { class: "panel", style: { maxWidth: "780px" } }, h("div", { class: "card scan" },
      h("div", { class: "scan-head" }, h("div", null, step, title), pct),
      phases,
      h("div", null, bar, h("div", { class: "bar-meta" }, counts, online, bytes)),
      h("div", { class: "stats" },
        h("div", { class: "stat-box" }, fpsLabel, fps),
        h("div", { class: "stat-box" }, h("span", null, "From the cache"), cached),
        h("div", { class: "stat-box" }, h("span", null, "Time left"), eta),
        errBox),
      current,
      h("div", { class: "row" }, cancel, h("span", { class: "hint" }, "Cancel keeps the groups you had before."))));
  }

  function updateScan() {
    if (!scanEls) return;
    const p = state.progress;
    const idx = p ? PHASES.findIndex(([k]) => k === p.phase) : -1;
    scanEls.phases.replaceChildren(...PHASES.map(([, label], i) =>
      h("li", { class: i < idx ? "done" : i === idx ? "now" : "", "aria-current": i === idx ? "step" : null }, label)));
    if (!p) return;
    scanEls.step.textContent = `Step ${idx + 1} of ${PHASES.length}`;
    scanEls.title.textContent = PHASE_TITLE[p.phase] || p.phase;
    const known = p.total > 0;
    const frac = known ? Math.min(1, p.done / p.total) : 0;
    scanEls.bar.classList.toggle("indeterminate", !known);
    scanEls.barFill.style.width = `${frac * 100}%`;
    if (known) scanEls.bar.setAttribute("aria-valuenow", String(Math.round(frac * 100)));
    else scanEls.bar.removeAttribute("aria-valuenow");
    scanEls.pct.textContent = known ? `${Math.floor(frac * 100)}%` : "";
    const unit = p.phase === "grouping" ? "steps" : "images";
    scanEls.counts.textContent = known ? `${formatCount(p.done)} of ${formatCount(p.total)} ${unit}` : `${formatCount(p.done)} images found`;
    const skipped = p.skipped || 0;
    scanEls.online.hidden = !skipped;
    scanEls.online.textContent = skipped ? plural(skipped, "online-only file skipped", "online-only files skipped") : "";
    scanEls.fpsLabel.textContent = p.phase === "grouping" ? "Steps per second" : "Images per second";
    scanEls.fps.textContent = p.rate ? formatCount(Math.round(p.rate)) : "—";
    scanEls.cached.textContent = formatCount(p.cached || 0);
    scanEls.eta.textContent = p.etaSeconds == null ? (p.total == null ? "—" : "Estimating") : formatDuration(p.etaSeconds);
    scanEls.errs.textContent = formatCount(p.failed || 0);
    scanEls.errBox.classList.toggle("has-errors", p.failed > 0);
    const w = scanEls.current.clientWidth - 20;
    scanEls.current.textContent = p.current ? elideMiddle(p.current, w > 0 ? w : 600, `400 12px "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif`) : " ";
    scanEls.current.title = p.current || "";
  }

  function wantedMode() {
    if (state.scanning) return "scanning";
    if (state.results && state.results.fileCount > 0) return "list";
    if (state.results) return "none";
    return state.folders.length ? "ready" : "first";
  }

  function render(force) {
    const m = wantedMode();
    if (m === mode && !force) { if (m === "scanning") updateScan(); return; }
    mode = m;
    scanEls = null;
    if (m === "first") panel.replaceChildren(firstRun());
    else if (m === "ready") panel.replaceChildren(ready());
    else if (m === "none") panel.replaceChildren(noImages());
    else if (m === "scanning") { panel.replaceChildren(scanning()); updateScan(); }
    else panel.replaceChildren();
    app.onStageMode(m);
  }

  subscribe((k) => {
    if (k.has("progress") && mode === "scanning") updateScan();
    const content = k.has("folders") || k.has("settings") || k.has("cache") || k.has("results") || k.has("historyCount") || k.has("errorCount");
    if (k.has("scanning") || k.has("results") || content) render(content && mode !== "list" && mode !== "scanning");
  });
  render(true);
}
