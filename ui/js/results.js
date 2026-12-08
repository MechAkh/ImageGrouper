// Results: the summary toolbar (edit undo/redo, History, tile size), the
// selection bar, the section list, selection, drag and drop between groups,
// the context menu, the "Move to group" picker, the edit keys and regrouping.
import { $, h, icon } from "./dom.js";
import * as api from "./api.js";
import { errText, thumbUrl } from "./api.js";
import { state, set, touch, subscribe, pruneTicks } from "./state.js";
import { formatCount, plural } from "./format.js";
import { GroupList } from "./grouplist.js";
import { TILE, normTileSize } from "./layout.js";
import { installKeyboard } from "./keyboard.js";
import { openMenu, menuOpen } from "./contextmenu.js";
import { toast } from "./dialogs.js";
import { dialogBox, confirmBox } from "./confirm.js";
import { setScanId } from "./tile.js";
import { openViewer, closeViewer, refreshViewer, viewerOpen } from "./viewer.js";

const LONERS_COLLAPSE_AT = 60;
const WRITE_LABEL = "Write selected…";

export function initResults(app) {
  const scroller = $("#glist");
  const toolbar = $("#toolbar");
  const actionbar = $("#actionbar");
  const sizeIn = $("#tile-size");
  const undoBtn = $("#edit-undo");
  const redoBtn = $("#edit-redo");
  const histBtn = $("#history-btn");
  const newZone = $("#newzone");

  let editBusy = false;
  let lastFocusEl = null;
  let anchor = null;               // the file id a Shift+click range starts from
  const groupSel = new Set();      // group ids ticked in their headers (for Merge)
  const collapse = new Map();      // section key -> collapsed (true/false), once the user chose
  let secOf = new Map();           // file id -> section
  let editToast = null;

  const isSel = (id) => state.ticked.has(id);
  const busy = () => editBusy || state.scanning || !!state.outputBusy;
  const sectionByKey = (key) => state.results?.groups.find((s) => s.key === key) || null;

  function collapsed(key) {
    if (collapse.has(key)) return collapse.get(key);
    const s = sectionByKey(key);
    if (!s) return false;
    if (s.kind === "loners") return s.members.length > LONERS_COLLAPSE_AT;
    if (s.kind === "excluded") return s.members.length > 0;
    return false;
  }

  function setFocus(pos, el) {
    state.focus = pos;
    lastFocusEl = el;
    el.focus({ preventScroll: true });
  }
  const focusTile = (el) => setFocus({ g: Number(el.dataset.g), m: Number(el.dataset.m) }, el);
  function focusedSection() {
    const f = state.focus;
    return f ? list.groups[f.g]?.sec || null : null;
  }
  function focusedId() {
    const f = state.focus;
    const m = f ? list.groups[f.g]?.members[f.m] : null;
    return m ? m.id : null;
  }

  // ---------- selection ----------
  function selectOnly(ids) {
    state.ticked.clear();
    for (const id of ids) state.ticked.add(id);
    touch("ticked");
  }
  function toggle(id) {
    if (state.ticked.has(id)) state.ticked.delete(id); else state.ticked.add(id);
    anchor = id;
    touch("ticked");
  }
  function clearSelection() {
    if (!state.ticked.size && !groupSel.size) return;
    state.ticked.clear();
    groupSel.clear();
    touch("ticked");
  }
  function selectSection(sec) {
    if (!sec) return;
    selectOnly(sec.members.map((m) => m.id));
  }

  let suppressClick = false;
  function tileClick(tile, e) {
    if (suppressClick) return;
    const id = Number(tile.dataset.id);
    const sec = secOf.get(id);
    const ctrl = e.ctrlKey || e.metaKey;
    if (e.shiftKey && anchor != null && sec && secOf.get(anchor) === sec) {
      const a = sec.members.findIndex((m) => m.id === anchor);
      const b = sec.members.findIndex((m) => m.id === id);
      if (!ctrl) state.ticked.clear();
      for (let i = Math.min(a, b); i <= Math.max(a, b); i++) state.ticked.add(sec.members[i].id);
      touch("ticked");
    } else if (ctrl) {
      toggle(id);
    } else {
      anchor = id;
      selectOnly([id]);
    }
    focusTile(tile);
  }

  /** The images an edit command acts on: the selection, else the focused tile. */
  function targets() {
    const ids = [...state.ticked].filter((id) => secOf.has(id));
    if (ids.length) return ids;
    const f = focusedId();
    return f != null ? [f] : [];
  }

  // ---------- edits ----------
  function editDone(text) {
    editToast?.();
    editToast = text ? toast({ text, action: state.results?.editUndoDepth ? { label: "Undo", run: () => undoEdit() } : null, timeout: 6000 }) : null;
  }

  /** anchorKey: the section the user acted on; it keeps its place on screen when the order changes. */
  async function runEdit(what, fn, doneText, anchorKey = null) {
    if (busy() || !state.results) return false;
    editBusy = true;
    actionbar.setAttribute("aria-busy", "true");
    try {
      const v = await fn();
      applyResults(v, true, list.captureAnchor(anchorKey));
      if (doneText) editDone(typeof doneText === "function" ? doneText(v) : doneText);
      return true;
    } catch (e) {
      toast({ kind: "error", text: `${what}: ${errText(e)}` });
      return false;
    } finally {
      editBusy = false;
      actionbar.setAttribute("aria-busy", "false");
      renderEditButtons(); renderSelection();
    }
  }

  const groupName = (gid) => state.results?.groups.find((s) => s.gid === gid && s.kind === "group")?.name;
  function targetLabel(target) {
    if (target === "new") return "a new group";
    if (target === "loners") return "“Matches nothing”";
    if (target === "excluded") return "“Left out”";
    return `group ${groupName(target.group) ?? target.group}`;
  }

  function move(ids, target) {
    if (!ids.length) return Promise.resolve(false);
    // anchor on the target group; for "new", "loners" and "excluded" on the group the images came from
    const key = target && typeof target === "object" ? `g${target.group}` : secOf.get(ids[0])?.key ?? null;
    return runEdit("Could not move the images", () => api.moveFiles(ids, target),
      `Moved ${plural(ids.length, "image", "images")} to ${targetLabel(target)}.`, key);
  }
  const newGroup = (ids) => move(ids, "new");
  function removeFromGroup(ids) {
    const inGroups = ids.filter((id) => secOf.get(id)?.kind !== "loners");
    if (!inGroups.length) { toast({ text: "These images already match nothing." }); return; }
    move(inGroups, "loners");
  }
  function leaveOut(ids) {
    const keep = ids.filter((id) => secOf.get(id)?.kind !== "excluded");
    if (!keep.length) { toast({ text: "These images are left out already." }); return; }
    move(keep, "excluded");
  }
  const split = (gid) => runEdit("Could not split the group", () => api.splitGroup(gid), `Split group ${groupName(gid)} in two.`, `g${gid}`);
  const dissolve = (gid) => runEdit("Could not dissolve the group", () => api.dissolveGroup(gid),
    `Dissolved group ${groupName(gid)}. Its images match nothing now.`, `g${gid}`);
  async function merge() {
    const order = state.results.groups.filter((s) => s.kind === "group" && groupSel.has(s.gid)).map((s) => s.gid);
    if (order.length < 2) return;
    const first = groupName(order[0]);
    const ok = await runEdit("Could not merge the groups", () => api.mergeGroups(order),
      (v) => `Merged ${formatCount(order.length)} groups into group ${v.groups.find((s) => s.gid === order[0])?.name ?? first}.`, `g${order[0]}`);
    if (ok) { groupSel.clear(); touch("ticked"); }
  }
  async function rename(gid, name) {
    return runEdit("Could not rename the group", () => api.renameGroup(gid, name), null, `g${gid}`);
  }
  function attachLoners() {
    const before = state.results?.groups.find((s) => s.kind === "loners")?.members.length || 0;
    return runEdit("Could not attach the images", () => api.attachLoners(), (v) => {
      const after = v.groups.find((s) => s.kind === "loners")?.members.length || 0;
      const n = before - after;
      return `Attached ${plural(n, "image", "images")} to the nearest groups.${after ? ` ${plural(after, "image still matches", "images still match")} nothing.` : ""}`;
    }, "loners");
  }
  const undoEdit = () => runEdit("Could not undo the edit", () => api.undoEdit());
  const redoEdit = () => runEdit("Could not redo the edit", () => api.redoEdit());

  // ---------- regroup (the sidebar's similarity and loner rule) ----------
  async function regroup(v) {
    const r = state.results;
    if (!r || v === r.similarity) return;
    if (busy()) { touch("similarity"); return; }
    editBusy = true;
    try {
      let out;
      try { out = await api.setSimilarity(v, false); }
      catch (e) {
        if (errText(e) !== "edited") throw e;
        editBusy = false;
        const ok = await confirmBox({
          title: "Group again?",
          text: `Grouping again at ${v}% discards your manual changes: moved images, merged, split and renamed groups, and the images you left out.`,
          okText: "Group again", cancelText: "Keep my changes", danger: true,
        });
        if (!ok) { touch("similarity"); return; }
        editBusy = true;
        out = await api.setSimilarity(v, true);
      }
      state.settings.similarity = out.similarity;
      groupSel.clear();
      applyResults(out, true);
    } catch (e) {
      toast({ kind: "error", text: `Could not group again: ${errText(e)}` });
      touch("similarity");
    } finally { editBusy = false; renderEditButtons(); renderSelection(); }
  }

  async function setLoners(rule) {
    if (!state.results) { app.changeSetting({ loners: rule }); return; }
    const ok = await runEdit("Could not change how lone images are written", () => api.setLoners(rule));
    if (ok) state.settings.loners = rule;
    else touch("settings");
  }

  // ---------- the large viewer ----------
  function view(id) {
    const sec = secOf.get(id);
    if (!sec) return;
    openViewer({
      section: sec, id, scanId: state.results.scanId,
      open: openExternal, reveal,
      onClose: (lastId) => {
        const pos = posOf(lastId);
        const el = pos && list.reveal(pos.g, pos.m);
        if (el) setFocus(pos, el); else scroller.focus();
      },
    });
  }
  function posOf(id) {
    for (let g = 0; g < list.groups.length; g++) {
      const mi = list.groups[g].members.findIndex((m) => m.id === id);
      if (mi >= 0) return { g, m: mi };
    }
    return null;
  }

  const fileName = (id) => secOf.get(id)?.members.find((m) => m.id === id)?.name || `image ${id}`;
  const openExternal = (id) => api.openFile(id).catch((e) => toast({ kind: "error", text: `Could not open the file: ${errText(e)}` }));
  const reveal = (id) => api.revealFile(id).catch((e) => toast({ kind: "error", text: `Could not show the file: ${errText(e)}` }));
  const copyPath = (id) => {
    const m = secOf.get(id)?.members.find((x) => x.id === id);
    if (!m) return;
    api.copyText(m.path)
      .then(() => toast({ text: "Path copied" }))
      .catch((e) => toast({ kind: "error", text: `Could not copy the path: ${errText(e)}` }));
  };

  // ---------- context menu ----------
  function menuAt(id, x, y, returnTo) {
    if (!state.ticked.has(id)) { anchor = id; selectOnly([id]); }
    const ids = targets().includes(id) ? targets() : [id];
    const n = ids.length;
    const many = n > 1 ? ` ${formatCount(n)} images` : "";
    const kinds = new Set(ids.map((i) => secOf.get(i)?.kind));
    const items = [
      { label: "View larger", hint: "Enter", run: () => view(id) },
      { label: n > 1 ? `Move${many} to group…` : "Move to group…", hint: "M", run: () => pickAndMove(ids), disabled: busy() },
      { label: n > 1 ? `New group from${many}` : "New group from this image", hint: "N", run: () => newGroup(ids), disabled: busy() },
    ];
    if (kinds.has("group")) items.push({ label: n > 1 ? `Remove${many} from their groups` : "Remove from group", hint: "Del", run: () => removeFromGroup(ids), disabled: busy() });
    if (kinds.has("excluded") && kinds.size === 1) items.push({ label: n > 1 ? `Put${many} back` : "Put back", hint: "Del", run: () => move(ids, "loners"), disabled: busy() });
    if (!(kinds.has("excluded") && kinds.size === 1)) items.push({ label: "Leave out of the output", run: () => leaveOut(ids), disabled: busy() });
    items.push(
      { label: WRITE_LABEL, hint: "Ctrl+Enter", run: () => app.writeSelected(), disabled: busy() },
      { label: "Open", run: () => openExternal(id) },
      { label: "Show in Explorer", run: () => reveal(id) },
      { label: "Copy path", run: () => copyPath(id) });
    openMenu(x, y, items, returnTo || lastFocusEl);
    // the shared menu module takes no ids: mark the item here for the stable DOM hook
    for (const b of document.querySelectorAll("body > .menu .menu-item")) {
      if (b.firstChild?.textContent === WRITE_LABEL) { b.id = "write-selected"; b.title = "Write the selected images and the ticked groups now"; }
    }
  }

  // ---------- the "Move to group" picker ----------
  async function pickAndMove(ids) {
    if (!ids.length || busy()) return;
    const target = await pickGroup(ids);
    if (target) move(ids, target);
  }

  function pickGroup(ids) {
    const r = state.results;
    const here = new Set(ids.map((i) => secOf.get(i)?.gid).filter((g) => g != null));
    const allHere = (gid) => here.size === 1 && here.has(gid) && ids.every((i) => secOf.get(i)?.gid === gid);
    const groups = r.groups.filter((s) => s.kind === "group");
    const search = h("input", { type: "search", class: "pick-search", placeholder: "Find a group by name", "aria-label": "Find a group by name", spellcheck: "false", autocomplete: "off" });
    const listEl = h("ul", { class: "pick-list", role: "listbox", "aria-label": "Groups" });
    const more = h("p", { class: "hint pick-more" });
    const LIMIT = 300;
    let rows = [];
    let active = 0;
    let finishFn = null;
    const dpr = window.devicePixelRatio || 1;
    function row(label, sub, thumbId, value, disabled) {
      const th = thumbId != null
        ? h("span", { class: "pick-thumb" }, h("img", { alt: "", loading: "lazy", decoding: "async", draggable: "false", src: thumbUrl(r.scanId, thumbId, 48 * dpr),
          onerror: (e) => { e.target.remove(); } }))
        : h("span", { class: "pick-thumb new" }, icon("group-new", 18));
      const li = h("li", { class: "pick-row", role: "option", "aria-disabled": disabled ? "true" : null, "aria-selected": "false" },
        th, h("span", { class: "pick-name" }, label), h("span", { class: "pick-sub" }, sub));
      li.addEventListener("click", () => { if (!disabled) finishFn?.(value); });
      li.addEventListener("pointermove", () => setActive(rows.indexOf(li)));
      li._value = value; li._disabled = disabled;
      return li;
    }
    function fill() {
      const q = search.value.trim().toLowerCase();
      const hit = q ? groups.filter((s) => s.name.toLowerCase().includes(q)) : groups;
      rows = [row("New group", `from ${plural(ids.length, "image", "images")}`, null, "new", false)];
      for (const s of hit.slice(0, LIMIT)) {
        const ex = s.members[0];
        rows.push(row(s.name, allHere(s.gid) ? "already here" : plural(s.members.length, "image", "images"), ex ? ex.id : null, { group: s.gid }, allHere(s.gid)));
      }
      listEl.replaceChildren(...rows);
      more.textContent = hit.length > LIMIT ? `Showing ${formatCount(LIMIT)} of ${formatCount(hit.length)} groups. Type to find the others.` : hit.length ? "" : "No group has that name.";
      setActive(rows.length > 1 && q ? 1 : 0);
    }
    function setActive(i) {
      if (i < 0 || i >= rows.length) return;
      rows[active]?.setAttribute("aria-selected", "false");
      rows[active]?.classList.remove("on");
      active = i;
      rows[i].setAttribute("aria-selected", "true");
      rows[i].classList.add("on");
      rows[i].scrollIntoView({ block: "nearest" });
    }
    search.addEventListener("input", fill);
    search.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") { e.preventDefault(); let i = active + 1; while (rows[i]?._disabled) i++; setActive(i); }
      else if (e.key === "ArrowUp") { e.preventDefault(); let i = active - 1; while (rows[i]?._disabled) i--; setActive(i); }
      else if (e.key === "Enter") { e.preventDefault(); const rw = rows[active]; if (rw && !rw._disabled) finishFn?.(rw._value); }
    });
    fill();
    return dialogBox({
      title: `Move ${plural(ids.length, "image", "images")} to`,
      body: [search, listEl, more],
      buttons: [{ label: "Cancel", value: null }],
      onOpen: (dlg, finish) => { dlg.classList.add("dlg-picker"); finishFn = finish; search.focus(); },
    });
  }

  // ---------- drag and drop between sections (pointer based) ----------
  // Pointer events, not HTML5 drag and drop: in a Tauri window on Windows the
  // native file drop handler would swallow HTML5 drag events.
  let drag = null;

  function tilePointerDown(tile, e) {
    if (e.button !== 0 || busy() || e.target.closest("input, button")) return;
    drag = { x: e.clientX, y: e.clientY, id: Number(tile.dataset.id), key: tile.dataset.sec, active: false, target: null, vy: 0, raf: 0, lastX: e.clientX, lastY: e.clientY };
    window.addEventListener("pointermove", onDragMove);
    window.addEventListener("pointerup", onDragUp);
    window.addEventListener("pointercancel", cancelDrag);
  }

  function beginDrag() {
    if (!state.ticked.has(drag.id)) { anchor = drag.id; selectOnly([drag.id]); }
    drag.ids = [...state.ticked].filter((id) => secOf.has(id));
    drag.active = true;
    list.pinned = drag.key;
    const first = secOf.get(drag.ids[0])?.members.find((m) => m.id === drag.ids[0]);
    drag.ghost = h("div", { class: "drag-ghost", "aria-hidden": "true" },
      first ? h("img", { alt: "", src: thumbUrl(state.results.scanId, first.id, 96 * (window.devicePixelRatio || 1)), onerror: (ev) => ev.target.remove() }) : null,
      h("span", null, plural(drag.ids.length, "image", "images")));
    document.body.append(drag.ghost);
    document.body.classList.add("tile-dragging");
    newZone.hidden = false;
    newZone.textContent = "";
    newZone.append(icon("group-new", 18), h("span", null, `Drop here for a new group from ${plural(drag.ids.length, "image", "images")}`));
  }

  function dropTargetAt(x, y) {
    const el = document.elementFromPoint(x, y);
    if (!el) return null;
    if (el.closest("#newzone")) return { el: newZone, target: "new" };
    const sec = el.closest("section.group");
    if (!sec || !scroller.contains(sec)) return null;
    const s = sectionByKey(sec.dataset.key);
    if (!s) return null;
    const ids = new Set(s.members.map((m) => m.id));
    if (drag.ids.every((id) => ids.has(id))) return { el: sec, target: null }; // nothing would change
    if (s.kind === "group") return { el: sec, target: { group: s.gid } };
    return { el: sec, target: s.kind };
  }

  function onDragMove(e) {
    if (!drag) return;
    drag.lastX = e.clientX; drag.lastY = e.clientY;
    if (!drag.active) {
      if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < 6) return;
      beginDrag();
    }
    drag.ghost.style.transform = `translate(${e.clientX + 14}px, ${e.clientY + 12}px)`;
    updateDropTarget();
    // auto-scroll near the top and bottom of the list
    const r = scroller.getBoundingClientRect();
    const edge = 56;
    drag.vy = e.clientY < r.top + edge ? -Math.ceil((r.top + edge - e.clientY) / 3)
      : e.clientY > r.bottom - edge ? Math.ceil((e.clientY - (r.bottom - edge)) / 3) : 0;
    if (drag.vy && !drag.raf) drag.raf = requestAnimationFrame(autoScroll);
  }

  function updateDropTarget() {
    const t = dropTargetAt(drag.lastX, drag.lastY);
    const el = t?.target ? t.el : null;
    if (drag.over !== el) {
      drag.over?.classList.remove("drop-on");
      el?.classList.add("drop-on");
      drag.over = el;
    }
    drag.target = t?.target || null;
    document.body.classList.toggle("no-drop", !drag.target);
  }

  function autoScroll() {
    if (!drag) return;
    drag.raf = 0;
    if (!drag.vy) return;
    scroller.scrollTop += Math.max(-40, Math.min(40, drag.vy));
    updateDropTarget();
    drag.raf = requestAnimationFrame(autoScroll);
  }

  function endDrag() {
    window.removeEventListener("pointermove", onDragMove);
    window.removeEventListener("pointerup", onDragUp);
    window.removeEventListener("pointercancel", cancelDrag);
    if (!drag) return;
    if (drag.raf) cancelAnimationFrame(drag.raf);
    drag.over?.classList.remove("drop-on");
    drag.ghost?.remove();
    document.body.classList.remove("tile-dragging", "no-drop");
    newZone.hidden = true;
    list.pinned = null;
    const was = drag;
    drag = null;
    if (was.active) {
      suppressClick = true;
      setTimeout(() => { suppressClick = false; }, 0);
      list.schedule();
    }
    return was;
  }

  function onDragUp() {
    const was = endDrag();
    if (was?.active && was.target) move(was.ids, was.target);
  }
  function cancelDrag() { endDrag(); }

  // ---------- the list ----------
  const list = new GroupList(scroller, {
    isSel,
    isGroupSel: (gid) => groupSel.has(gid),
    groupSelCount: () => groupSel.size,
    collapsed,
    toggleCollapse: (key) => { collapse.set(key, !collapsed(key)); list.refresh(); },
    rename, split, dissolve, merge, attachLoners,
    selectGroup: (gid, on) => { if (on) groupSel.add(gid); else groupSel.delete(gid); touch("ticked"); },
    writeSelected: () => app.writeSelected(),
    tileClick,
    tileOpen: (t) => view(Number(t.dataset.id)),
    tileMenu: (t, x, y) => { focusTile(t); menuAt(Number(t.dataset.id), x, y, t); },
    tilePointerDown,
  }, normTileSize(state.settings?.thumbSize));

  installKeyboard({
    scroller, list,
    getGroups: () => list.groups,
    getFocus: () => state.focus,
    setFocus,
    toggle,
    open: view,
    menuAt,
    stopPlayback: clearSelection, // Esc in the list clears the selection
  });

  const isTextField = (t) => t instanceof HTMLTextAreaElement || (t && t.isContentEditable) ||
    (t instanceof HTMLInputElement && ["text", "search", "url", "email", "number", "password", ""].includes(t.type));
  const resultsShown = () => !!state.results && !state.scanning && !toolbar.hidden;

  document.addEventListener("keydown", (e) => {
    if (drag && e.key === "Escape") { e.preventDefault(); cancelDrag(); return; }
    if (menuOpen() || viewerOpen() || document.querySelector("dialog[open]")) return;
    if (!resultsShown()) return;
    const t = e.target;
    if (isTextField(t) || (t instanceof Element && t.closest("select, #folder-list"))) return;
    const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
    const k = e.key;
    if (ctrl && !e.shiftKey && (k === "z" || k === "Z")) { e.preventDefault(); if (state.results.editUndoDepth) undoEdit(); return; }
    if (ctrl && !e.shiftKey && (k === "y" || k === "Y")) { e.preventDefault(); if (state.results.editRedoDepth) redoEdit(); return; }
    if (ctrl && !e.shiftKey && (k === "a" || k === "A")) {
      e.preventDefault();
      selectSection(focusedSection() || list.groups[list.firstVisible()]?.sec);
      return;
    }
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (k === "Escape") { clearSelection(); return; }
    if (k === "F2") {
      e.preventDefault();
      const sec = focusedSection();
      const gid = sec?.kind === "group" ? sec.gid : null;
      if (gid != null) list.startRename(gid);
      return;
    }
    if (busy()) return;
    if (k === "m" || k === "M") { e.preventDefault(); pickAndMove(targets()); return; }
    if (k === "n" || k === "N") { e.preventDefault(); newGroup(targets()); return; }
    if (k === "Delete") {
      e.preventDefault();
      const ids = targets();
      if (!ids.length) return;
      if (ids.every((id) => secOf.get(id)?.kind === "excluded")) move(ids, "loners");
      else removeFromGroup(ids);
    }
  });

  // ---------- toolbar and selection bar ----------
  sizeIn.min = String(TILE.min); sizeIn.max = String(TILE.max); sizeIn.step = String(TILE.step);
  function paintSize(v) {
    sizeIn.style.setProperty("--fill", `${((v - TILE.min) / (TILE.max - TILE.min)) * 100}%`);
    sizeIn.setAttribute("aria-valuetext", `Tiles up to ${v} px wide`);
    sizeIn.parentElement.title = `Tile size: up to ${v} px wide`;
  }
  sizeIn.addEventListener("input", () => {
    const v = normTileSize(sizeIn.value);
    paintSize(v);
    list.setTileMax(v);
    app.changeSetting({ thumbSize: v });
  });
  undoBtn.addEventListener("click", () => undoEdit());
  redoBtn.addEventListener("click", () => redoEdit());
  histBtn.addEventListener("click", () => app.openHistory());
  $("#sel-move").addEventListener("click", () => pickAndMove(targets()));
  $("#sel-new").addEventListener("click", () => newGroup(targets()));
  $("#sel-remove").addEventListener("click", () => removeFromGroup(targets()));
  $("#sel-exclude").addEventListener("click", () => leaveOut(targets()));
  $("#sel-clear").addEventListener("click", () => clearSelection());

  function applyResults(r, keepScroll = true, scrollAnchor = null) {
    const fid = focusedId();
    setScanId(r.scanId);
    set({ results: r, errorCount: r.errorCount });
    secOf = new Map();
    for (const s of r.groups) for (const m of s.members) secOf.set(m.id, s);
    pruneTicks();
    const gids = new Set(r.groups.filter((s) => s.kind === "group").map((s) => s.gid));
    for (const g of [...groupSel]) if (!gids.has(g)) groupSel.delete(g);
    if (anchor != null && !secOf.has(anchor)) anchor = null;
    list.setGroups(r.groups, keepScroll, scrollAnchor);
    state.focus = fid != null ? posOf(fid) : null;
    // a tile that moved to another section lost the focus: give it back
    const ae = document.activeElement;
    if (state.focus && !list.renaming && (!ae || ae === document.body || scroller.contains(ae))) {
      const el = list.tileEl(state.focus.g, state.focus.m);
      if (el) { lastFocusEl = el; el.focus({ preventScroll: true }); }
    }
    touch("ticked");
    if (viewerOpen()) refreshViewer(secOf);
  }

  // ---------- rendering ----------
  function renderSummary() {
    const r = state.results;
    if (!r) return;
    const s = r.summary || {};
    const parts = [
      h("span", null, h("span", { class: "big-num" }, formatCount(s.groups ?? 0)), (s.groups === 1 ? " group" : " groups")),
      h("span", { class: "stat" }, h("strong", null, formatCount(s.grouped ?? 0)), s.grouped === 1 ? " image grouped" : " images grouped"),
      h("span", { class: "stat" }, h("strong", null, formatCount(s.loners ?? 0)), s.loners === 1 ? " matches nothing" : " match nothing"),
    ];
    if (s.excluded) parts.push(h("span", { class: "stat" }, h("strong", null, formatCount(s.excluded)), " left out"));
    if (s.written) {
      parts.push(h("span", { class: "stat written", title: "Images an output of these groups already wrote. They are no longer shown; Undo in History brings them back." },
        h("strong", null, formatCount(s.written)), " written"));
    }
    if (state.errorCount) {
      const b = h("button", { class: "link-btn", type: "button" }, plural(state.errorCount, "unreadable file", "unreadable files"));
      b.addEventListener("click", () => app.showErrors());
      parts.push(b);
    }
    if (s.skipped) {
      parts.push(h("span", { class: "stat online", title: "Cloud files that are not on this PC (for example OneDrive “online-only” files). They were not downloaded or analysed." },
        plural(s.skipped, "online-only file skipped", "online-only files skipped")));
    }
    $("#summary").replaceChildren(...parts);
  }

  // The engine hit its pair limit: the groups are incomplete.
  function renderCapped() {
    const r = state.results;
    $("#banner").replaceChildren(...(r && r.capped
      ? [h("div", { class: "banner", role: "status" }, h("div", { class: "banner-text" },
          "These images are too alike at this similarity, so the groups are incomplete. Raise the similarity."))]
      : []));
  }

  function renderEditButtons() {
    const r = state.results;
    const b = busy();
    undoBtn.disabled = b || !r || !r.editUndoDepth;
    redoBtn.disabled = b || !r || !r.editRedoDepth;
    undoBtn.title = r && r.editUndoDepth ? `Undo the last edit (Ctrl+Z). ${plural(r.editUndoDepth, "edit", "edits")} can be undone.` : "No edit to undo";
    redoBtn.title = r && r.editRedoDepth ? `Redo the edit you undid (Ctrl+Y)` : "No edit to redo";
    const depth = r ? r.historyDepth : state.historyCount || 0;
    const badge = histBtn.querySelector(".hist-count");
    badge.textContent = depth ? formatCount(depth) : "";
    badge.hidden = !depth;
    histBtn.title = depth ? `Earlier outputs. ${plural(depth, "output", "outputs")} can be undone.` : "Earlier outputs";
  }

  function renderSelection() {
    const ids = [...state.ticked].filter((id) => secOf.has(id));
    const n = ids.length;
    const b = busy();
    $("#sel-summary").replaceChildren(...(n
      ? [h("strong", null, plural(n, "image", "images")), " selected"]
      : [groupSel.size ? `${plural(groupSel.size, "group", "groups")} ticked` : "Click an image to select it. Drag images onto another group to move them."]));
    for (const id of ["#sel-move", "#sel-new", "#sel-remove", "#sel-exclude"]) $(id).disabled = b || !n;
    $("#sel-clear").disabled = !n && !groupSel.size;
    list.refreshSelection();
  }

  function renderSettings() {
    const s = state.settings;
    if (!s) return;
    const ts = normTileSize(s.thumbSize);
    if (document.activeElement !== sizeIn) sizeIn.value = String(ts);
    paintSize(Number(sizeIn.value));
    list.setTileMax(ts);
  }

  subscribe((k) => {
    if (k.has("settings")) renderSettings();
    if (k.has("results") || k.has("errorCount")) renderSummary();
    if (k.has("results")) renderCapped();
    if (k.has("ticked") || k.has("results")) renderSelection();
    if (k.has("results") || k.has("scanning") || k.has("outputBusy") || k.has("historyCount")) { renderEditButtons(); renderSelection(); }
    if (k.has("scanning") && state.scanning) { closeViewer(); if (drag) cancelDrag(); }
    if (k.has("outputBusy") && state.outputBusy && drag) cancelDrag();
  });
  renderSettings();
  renderEditButtons();

  /**
   * What "Selection" writes (IPC.md "Writing part of the arrangement"): the selected
   * tiles plus every member of the groups whose header is ticked.
   */
  function selectionIds() {
    const ids = new Set([...state.ticked].filter((id) => secOf.has(id)));
    if (groupSel.size) {
      for (const s of state.results?.groups || []) if (s.kind === "group" && groupSel.has(s.gid)) for (const m of s.members) ids.add(m.id);
    }
    return ids;
  }

  return {
    applyResults,
    /** After an output or its undo: render the new arrangement, anchored as after an edit. */
    applyAfterOutput(r, clear) {
      const a = list.captureAnchor(null);
      if (clear) { state.ticked.clear(); groupSel.clear(); anchor = null; }
      applyResults(r, true, a);
    },
    selectionIds,
    regroup,
    setLoners,
    undoEdit,
    show(on) {
      scroller.hidden = !on;
      toolbar.hidden = !state.results || state.scanning || !on;
      actionbar.hidden = !state.results || state.scanning || !on;
      if (on) list.onResize();
    },
    list,
    fileName,
  };
}
