// The output bar (mode, destination, subfolders, the Copy/Move/Rename button),
// the plan confirm, the progress and report of an output, and the history
// dialog with the undo of an output.
import { $, h, icon } from "./dom.js";
import * as api from "./api.js";
import { errText } from "./api.js";
import { state, set, subscribe } from "./state.js";
import { formatCount, formatSize, plural } from "./format.js";
import { toast } from "./dialogs.js";
import { dialogBox, confirmBox, warnBlock } from "./confirm.js";

const MODES = {
  copy: { verb: "Copy", done: "Copied", ing: "Copying", hint: "Copies; your originals are not touched." },
  move: { verb: "Move", done: "Moved", ing: "Moving", hint: "Moves the files out of their folders." },
  inPlace: { verb: "Rename", done: "Renamed", ing: "Renaming", hint: "Renames the files where they are." },
};
const MODE_LABEL = { copy: "Copied", move: "Moved", inPlace: "Renamed in place" };

const baseName = (p) => (p || "").split(/[\\/]/).filter(Boolean).pop() || p;

export function initOutput(app) {
  const bar = $("#outbar");
  const fields = $("#out-fields");
  const modeRadios = [...document.querySelectorAll('input[name="outmode"]')];
  const hint = $("#out-mode-hint");
  const destRow = $("#out-dest-row");
  const dest = $("#out-dest");
  const browse = $("#out-browse");
  const subf = $("#out-subfolders");
  const applyBtn = $("#apply-btn");
  const busyRow = $("#out-busy");
  const progFill = $("#out-prog b");
  const prog = $("#out-prog");
  const progText = $("#out-prog-text");
  const cancelBtn = $("#out-cancel");
  const scopeAll = $("#out-scope-all");
  const scopeSel = $("#out-scope-selection");
  const scopeSelLabel = $("#out-scope-selection-label");
  const scopeHint = $("#out-scope-hint");

  let planning = false;
  let running = null; // { opId, mode, request }
  let undoing = false;
  let scope = "all";  // "all" | "selection"; not saved in the settings

  const mode = () => state.settings?.outputMode || "copy";

  // ---------- the scope: everything not written yet, or the selection ----------
  let writableOf = null, writableFor = null; // the writable file ids of state.results (cached per arrangement)
  function writable() {
    if (writableFor !== state.results) {
      writableFor = state.results;
      writableOf = new Set();
      for (const s of state.results?.groups || []) {
        if (s.kind === "group" || s.kind === "loners") for (const m of s.members) if (!m.omitted) writableOf.add(m.id);
      }
    }
    return writableOf;
  }
  /** { ids: the selection as sent, n: how many of them the output would write }. */
  function selection() {
    const ids = state.results ? app.selectionIds() : new Set();
    const w = writable();
    let n = 0;
    for (const id of ids) if (w.has(id)) n++;
    return { ids, n };
  }
  scopeAll.addEventListener("change", () => { if (scopeAll.checked) { scope = "all"; render(); } });
  scopeSel.addEventListener("change", () => { if (scopeSel.checked) { scope = "selection"; render(); } });

  /** The quick path ("Write selected…", Ctrl+Enter with a selection): scope Selection, then the main flow. */
  function writeSelected() {
    if (!selection().ids.size) { toast({ text: "Select images or tick groups to write them." }); return; }
    scope = "selection";
    render();
    startOutput();
  }

  // Ctrl+Enter = the main button. Capture phase: Enter alone on a tile opens the viewer.
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    if (document.querySelector("dialog[open]") || document.querySelector("body > .menu") || bar.hidden) return;
    e.preventDefault();
    e.stopPropagation();
    if (!applyBtn.disabled) startOutput();
  }, true);

  for (const r of modeRadios) r.addEventListener("change", () => { if (r.checked) app.changeSetting({ outputMode: r.value }); });
  dest.addEventListener("input", () => app.changeSetting({ destination: dest.value }));
  dest.addEventListener("change", () => app.changeSetting({ destination: dest.value.trim() }));
  subf.addEventListener("change", () => app.changeSetting({ subfolders: subf.checked }));
  browse.addEventListener("click", async () => {
    try {
      const p = await api.pickDestination();
      if (p) { dest.value = p; app.changeSetting({ destination: p }); }
    } catch (e) { toast({ kind: "error", text: `Could not open the folder dialog: ${errText(e)}` }); }
  });
  applyBtn.addEventListener("click", () => startOutput());
  cancelBtn.addEventListener("click", async () => {
    cancelBtn.disabled = true;
    progText.textContent = "Stopping after the file in hand…";
    try { await api.cancelOutput(); } catch (e) { toast({ kind: "error", text: `Could not stop the output: ${errText(e)}` }); }
  });

  /** Set the destination from a folder dropped on the field. */
  function setDestination(p) {
    if (!p || running) return;
    dest.value = p;
    app.changeSetting({ destination: p });
    dest.focus();
  }

  const request = () => ({
    mode: mode(),
    destination: mode() === "inPlace" ? null : (state.settings.destination || "").trim() || null,
    subfolders: !!state.settings.subfolders,
    fileIds: scope === "selection" ? [...selection().ids] : null,
  });

  // ---------- the plan and its confirm ----------
  async function startOutput() {
    const r = state.results;
    if (!r || running || planning || state.scanning) return;
    const req = request();
    if (req.fileIds && !req.fileIds.length) { toast({ text: "Select images or tick groups to write them." }); return; }
    if (req.mode !== "inPlace" && !req.destination) {
      toast({ text: "Choose the folder to write the groups to first." });
      dest.focus();
      return;
    }
    planning = true;
    render();
    let plan;
    try { plan = await api.previewOutput(req); }
    catch (e) { toast({ kind: "error", text: `Could not work out the output: ${errText(e)}` }); return; }
    finally { planning = false; render(); }
    if (!(await confirmPlan(plan, req))) return;
    try {
      const { opId } = await api.applyOutput(req);
      running = { opId, mode: req.mode, request: req };
      set({ outputBusy: true });
      showProgress({ done: 0, total: plan.files, current: null });
    } catch (e) {
      toast({ kind: "error", text: `The output did not start: ${errText(e)}` });
    }
  }

  function planBody(plan, req) {
    const m = MODES[plan.mode];
    const facts = [
      [`${m.done === "Copied" ? "Files to copy" : m.done === "Moved" ? "Files to move" : "Files to rename"}`, `${formatCount(plan.files)} (${formatSize(plan.bytes)})`],
      plan.unchanged ? ["Already named so", `${formatCount(plan.unchanged)}, left as they are`] : null,
      req.mode !== "inPlace" ? ["Into", req.destination] : null,
      plan.foldersToCreate ? ["New folders", formatCount(plan.foldersToCreate)] : null,
      plan.renamedForCollision ? ["Names taken", `${formatCount(plan.renamedForCollision)} files get a “ (2)” name`] : null,
    ].filter(Boolean);
    const dl = h("dl", { class: "kv plan-kv" }, facts.map(([k, v]) => [h("dt", null, k), h("dd", { title: v }, v)]));
    const samples = plan.samples?.length ? h("ul", { class: "dlg-list plan-samples", "aria-label": "Examples" },
      plan.samples.map((s) => h("li", null,
        h("span", { class: "dlg-main", title: s.from }, baseName(s.from)),
        icon("move", 14),
        h("span", { class: "dlg-main to", title: s.to }, req.mode === "inPlace" && !req.subfolders ? baseName(s.to) : s.to))),
      plan.files > plan.samples.length ? h("li", { class: "dlg-sub" }, `and ${formatCount(plan.files - plan.samples.length)} more`) : null) : null;
    const warns = (plan.warnings || []).map((w) => h("p", { class: "dlg-text plan-warn" }, w));
    const left = plan.leftOut ? h("p", { class: "dlg-text plan-left" },
      `${plural(plan.leftOut, "selected image is", "selected images are")} left out: excluded, already written or not written by the loner rule.`) : null;
    const leave = plan.files ? h("p", { class: "dlg-text" }, "The written images leave the window, so you can go on grouping the rest.") : null;
    return [dl, samples, left, ...warns, leave];
  }

  function confirmPlan(plan, req) {
    const m = MODES[plan.mode];
    if (!plan.files && plan.unchanged) {
      return confirmBox({ title: "Nothing to do", text: "Every image already has its new name and place.",
        cancelText: "Close", noOk: true }).then(() => false);
    }
    if (plan.blocked) {
      return confirmBox({
        title: `The files cannot be ${m.done.toLowerCase()}`, warn: plan.blocked, body: planBody(plan, req),
        cancelText: "Close", noOk: true, wide: true,
      }).then(() => false);
    }
    if (!plan.files) {
      return confirmBox({ title: "Nothing to do", text: plan.unchanged ? "Every image already has its new name and place." : "There is no image to write.",
        cancelText: "Close", noOk: true }).then(() => false);
    }
    const n = req.fileIds ? plural(plan.files, "selected file", "selected files") : plural(plan.files, "file", "files");
    if (plan.mode === "copy") {
      return confirmBox({ title: `Copy ${n}?`, text: "The copies get their new names. Your originals are not touched.",
        body: planBody(plan, req), okText: `Copy ${n}`, wide: true });
    }
    const what = plan.mode === "move"
      ? "The files leave their folders."
      : "The files change their names where they are.";
    return confirmBox({
      title: `${m.verb} ${n}?`,
      warn: `${what} Other programs that point at these files, such as photo libraries, shortcuts or albums, lose them. Undo can put them back as long as the files are not changed afterwards.`,
      body: planBody(plan, req), okText: `${m.verb} ${n}`, danger: true, wide: true,
    });
  }

  // ---------- progress and report ----------
  function showProgress(p) {
    const frac = p.total ? Math.min(1, p.done / p.total) : 0;
    progFill.style.width = `${frac * 100}%`;
    prog.setAttribute("aria-valuenow", String(Math.round(frac * 100)));
    const m = MODES[running?.mode || mode()];
    progText.textContent = `${m.ing} ${formatCount(p.done)} of ${plural(p.total, "file", "files")}`;
    progText.title = p.current || "";
  }

  async function onProgress(p) {
    if (!running || p.opId !== running.opId) return;
    if (!cancelBtn.disabled) showProgress(p);
  }

  async function onFinished(rep) {
    const run = running;
    running = null;
    cancelBtn.disabled = false;
    // the written files leave the page; the selection is spent
    try { const r = await api.getResults(); if (r) app.applyAfterOutput(r, true); } catch { /* the report still shows */ }
    set({ outputBusy: false, historyCount: rep.historyDepth });
    render();
    await showReport(rep, run);
  }

  const nameOf = (id) => { const f = api.fileOf(id); return f ? f.name : `image ${id}`; };

  async function showReport(rep) {
    const m = MODES[rep.mode];
    const left = rep.skipped.length + rep.failed.length;
    const title = rep.cancelled
      ? `Stopped after ${plural(rep.done, "file", "files")}`
      : rep.done ? `${m.done} ${plural(rep.done, "file", "files")}` : `No file was ${m.done.toLowerCase()}`;
    const written = rep.done + rep.unchanged;
    const lines = [
      rep.destination ? h("p", { class: "dlg-text" }, rep.mode === "copy" ? `The copies are in ${rep.destination}.` : `The files are in ${rep.destination}.`) : null,
      rep.mode === "inPlace" && rep.done ? h("p", { class: "dlg-text" }, "The files have their new names in their own folders.") : null,
      rep.unchanged ? h("p", { class: "dlg-text" }, `${plural(rep.unchanged, "file already had its", "files already had their")} new name and place.`) : null,
      written ? h("p", { class: "dlg-text" }, `${plural(written, "image was", "images were")} written and left the window. Group the rest and write them later; Undo brings these back.`) : null,
      rep.cancelled ? h("p", { class: "dlg-text" }, "What was done before you stopped stays done, and Undo can take it back.") : null,
      left ? h("p", { class: "dlg-text" }, `${plural(left, "file was", "files were")} not touched:`) : null,
      left ? h("ul", { class: "dlg-list dlg-scroll" },
        [...rep.skipped.map((s) => ({ main: nameOf(s.fileId), sub: s.reason })), ...rep.failed.map((f) => ({ main: nameOf(f.fileId), sub: f.message }))]
          .slice(0, 500).map((it) => h("li", null, h("span", { class: "dlg-main" }, it.main), h("span", { class: "dlg-sub" }, it.sub)))) : null,
    ];
    const buttons = [];
    if (rep.destination && rep.done) buttons.push({ label: "Open folder", value: "open" });
    if (rep.done && rep.historyDepth > 0) buttons.push({ label: "Undo", value: "undo", id: "undo-output-btn", title: "Put the files back as they were" });
    buttons.push({ label: "Close", value: "close", kind: "primary" });
    const v = await dialogBox({ title, wide: left > 0, body: lines, buttons, focus: "close" });
    if (v === "open") api.openFolder(rep.destination).catch((e) => toast({ kind: "error", text: `Could not open the folder: ${errText(e)}` }));
    if (v === "undo") await undoNewest();
  }

  // ---------- undo of an output ----------
  function undoText(e) {
    const n = e.remaining;
    if (e.mode === "copy") return `Removes ${plural(n, "copy", "copies")} from ${e.destination}. A copy that was changed since, or whose original is gone, is kept.`;
    if (e.mode === "move") return `Moves ${plural(n, "file", "files")} back to the folders they came from. A file that was changed since, or whose old place is taken now, stays where it is.`;
    return `Gives ${plural(n, "file", "files")} their old names back. A file that was changed since, or whose old name is taken now, keeps its new name.`;
  }

  async function newestUndoable() {
    const list = await api.getHistory();
    set({ historyCount: list.filter((e) => e.remaining > 0).length });
    return list.find((e) => e.canUndo) || null;
  }

  /** Confirm, undo the newest operation with files left, show the report. Resolves true when it ran. */
  async function undoNewest(entry) {
    if (undoing || running || state.scanning) return false;
    let e = entry;
    try { e = e || await newestUndoable(); } catch (err) { toast({ kind: "error", text: `Could not read the history: ${errText(err)}` }); return false; }
    if (!e) { toast({ text: "There is no output to undo." }); return false; }
    const ok = await confirmBox({
      title: `Undo “${MODE_LABEL[e.mode]} ${plural(e.files, "file", "files")}”?`,
      text: undoText(e),
      okText: "Undo", cancelText: "Cancel",
    });
    if (!ok) return false;
    undoing = true;
    set({ outputBusy: true });
    const stop = toast({ text: `Undoing ${plural(e.remaining, "file", "files")}…`, timeout: 600000 });
    let rep = null;
    try { rep = await api.undoOutput(); }
    catch (err) { toast({ kind: "error", text: `Undo failed: ${errText(err)}` }); }
    finally {
      stop();
      undoing = false;
      set({ outputBusy: false });
    }
    if (!rep) return false;
    // the files the undo put back are on the page again
    try { const r = await api.getResults(); if (r) app.applyAfterOutput(r); } catch { /* the report still shows */ }
    set({ historyCount: rep.historyDepth });
    await showUndoReport(rep);
    return true;
  }

  async function showUndoReport(rep) {
    const back = rep.mode === "copy" ? `Removed ${plural(rep.removed, "copy", "copies")}` : `Put back ${plural(rep.restored, "file", "files")}`;
    const left = rep.refused.length + rep.failed.length;
    const body = [
      left ? h("p", { class: "dlg-text" }, `${plural(left, "file was", "files were")} left as ${left === 1 ? "it is" : "they are"}:`) : null,
      left ? h("ul", { class: "dlg-list dlg-scroll" },
        [...rep.refused.map((x) => ({ main: x.path, sub: x.reason })), ...rep.failed.map((x) => ({ main: x.path, sub: x.message }))]
          .slice(0, 500).map((it) => h("li", null, h("span", { class: "dlg-main mono", title: it.main }, it.main), h("span", { class: "dlg-sub" }, it.sub)))) : null,
      rep.remaining ? h("p", { class: "dlg-text" }, `${plural(rep.remaining, "file of this output is", "files of this output are")} not undone yet. After you fix the cause, try again from History.`) : null,
    ];
    await dialogBox({ title: left ? `${back}. Some files were left.` : `${back}.`, wide: left > 0, body,
      buttons: [{ label: "Close", value: "close", kind: "primary" }], focus: "close" });
  }

  // ---------- history ----------
  const whenFmt = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

  async function openHistory() {
    let list;
    try { list = await api.getHistory(); } catch (e) { toast({ kind: "error", text: `Could not read the history: ${errText(e)}` }); return; }
    set({ historyCount: list.filter((e) => e.remaining > 0).length });
    const table = h("div", { class: "hist" });
    const fill = (entries) => {
      if (!entries.length) {
        table.replaceChildren(h("p", { class: "dlg-text" }, "No output has run yet. Each copy, move or rename you run shows here, and the newest one can be undone."));
        return;
      }
      table.replaceChildren(h("table", { class: "hist-table" },
        h("thead", null, h("tr", null, h("th", null, "When"), h("th", null, "What"), h("th", null, "Where"), h("th", null, "State"))),
        h("tbody", null, entries.map((e) => {
          const where = e.destination || e.folders.join("; ");
          const st = e.remaining === 0 ? "Undone"
            : e.remaining < e.files ? `Partly undone: ${formatCount(e.remaining)} left`
              : e.canUndo ? "Can be undone" : "";
          return h("tr", { class: e.canUndo ? "can" : e.remaining === 0 ? "undone" : "" },
            h("td", { class: "nowrap" }, whenFmt.format(new Date(e.when))),
            h("td", { class: "nowrap" }, `${MODE_LABEL[e.mode]}, ${plural(e.files, "file", "files")}`),
            h("td", { class: "hist-where", title: where }, e.mode === "inPlace" ? `In ${where}` : `To ${where}`),
            h("td", { class: "nowrap hist-state" }, st));
        }))));
    };
    fill(list);
    const canUndo = () => list.some((e) => e.canUndo);
    const refresh = async (dlg) => {
      try { list = await api.getHistory(); } catch { /* keep the old list */ }
      fill(list);
      dlg.querySelector("#undo-output-btn").disabled = !canUndo();
      dlg.querySelector(".hist-clear").disabled = !list.length;
      set({ historyCount: list.filter((e) => e.remaining > 0).length });
    };
    await dialogBox({
      title: "History", id: "history", wide: true,
      body: [h("p", { class: "dlg-text" }, "Every copy, move and rename, newest first. Undo takes back the newest one that still has files to put back."), table],
      buttons: [
        { label: "Clear history", value: "clear", kind: "quiet hist-clear", disabled: !list.length,
          run: async (dlg) => {
            const ok = await confirmBox({ title: "Clear the history?", text: "Nothing can be undone after it. The files on disk are not touched.",
              okText: "Clear history", danger: true });
            if (!ok) return;
            try { await api.clearHistory(); } catch (e) { toast({ kind: "error", text: `Could not clear the history: ${errText(e)}` }); }
            await refresh(dlg);
            if (state.results) { try { const r = await api.getResults(); if (r) app.applyResults(r); } catch { /* ignore */ } }
          } },
        { label: "Close", value: "close" },
        { label: "Undo last operation", value: "undo", kind: "primary", id: "undo-output-btn", disabled: !canUndo() || !!running || state.scanning,
          run: async (dlg) => {
            const e = list.find((x) => x.canUndo);
            if (!e) return;
            await undoNewest(e);
            await refresh(dlg);
          } },
      ],
      focus: "close",
    });
  }

  // ---------- rendering ----------
  function render() {
    const s = state.settings;
    if (!s) return;
    const r = state.results;
    const md = mode();
    bar.hidden = !r || state.scanning || !r.fileCount;
    for (const rd of modeRadios) rd.checked = rd.value === md;
    hint.textContent = MODES[md].hint;
    destRow.hidden = md === "inPlace";
    if (document.activeElement !== dest) dest.value = s.destination || "";
    subf.checked = !!s.subfolders;
    $("#out-subfolders-hint").textContent = md === "inPlace" ? "inside each analysed folder" : "inside the destination";
    const sel = selection();
    // Selection is chosen only while something is selected, unless it is chosen already
    scopeSel.disabled = !sel.ids.size && scope !== "selection";
    const selTip = scopeSel.disabled ? "Select images or tick groups to write only those." : "Write only the selected images and the ticked groups.";
    scopeSel.title = selTip; scopeSelLabel.title = selTip;
    scopeAll.checked = scope === "all";
    scopeSel.checked = scope === "selection";
    const verb = MODES[md].verb;
    let n, label, hintText, need = false;
    if (scope === "selection") {
      n = sel.n;
      label = n ? `${verb} ${plural(n, "selected file", "selected files")}` : `${verb} selected files`;
      if (!sel.ids.size) { hintText = "Select images or tick groups to write them."; need = true; }
      else if (!n) { hintText = "None of the selected images can be written."; need = true; }
      else {
        const k = sel.ids.size - n;
        hintText = k ? `${formatCount(k)} of the selection ${k === 1 ? "is" : "are"} left out.` : "Only these; the rest stay for later.";
      }
    } else {
      n = r ? r.outputCount : 0;
      label = `${verb} ${plural(n, "file", "files")}`;
      hintText = r?.writtenCount ? `Every image not written yet.` : "Every image in the groups.";
    }
    scopeHint.textContent = hintText;
    scopeHint.title = hintText;
    scopeHint.classList.toggle("need", need);
    applyBtn.textContent = planning ? "Working out the plan…" : label;
    applyBtn.title = need ? hintText : `${label} (Ctrl+Enter)`;
    applyBtn.disabled = !r || !n || planning || !!running || undoing || state.scanning;
    fields.disabled = !!running || undoing || state.scanning;
    scopeAll.disabled = fields.disabled;
    if (fields.disabled) scopeSel.disabled = true;
    busyRow.hidden = !running;
    $("#out-main").hidden = !!running;
  }

  subscribe((k) => {
    if (k.has("settings") || k.has("results") || k.has("ticked") || k.has("scanning") || k.has("outputBusy")) render();
  });
  render();

  return {
    async listen() {
      await api.onOutputProgress(onProgress);
      await api.onOutputFinished(onFinished);
    },
    openHistory,
    writeSelected,
    setDestination,
    destVisible: () => !bar.hidden && !destRow.hidden && !running,
  };
}
