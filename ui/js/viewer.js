// The large viewer (a port of the image finder's). The focused image large,
// optionally beside its group's exemplar. Left/Right move through the
// section, C toggles the comparison, Esc closes. Images up to 2560 device px.
import { h, icon } from "./dom.js";
import { thumbUrl } from "./api.js";
import { formatSize, formatDate, formatCount, formatPercent } from "./format.js";
import { placeholder } from "./tile.js";

let cur = null; // { section, id, compare, scanId, open, reveal, onClose }
let root = null;

export const viewerOpen = () => cur !== null;

/** ctx: { section, id, scanId, open(id), reveal(id), onClose(id) } */
export function openViewer(ctx) {
  if (!root) {
    root = document.getElementById("viewer");
    root.addEventListener("keydown", onKey);
  }
  cur = { ...ctx, compare: false };
  root.hidden = false;
  render();
  root.focus();
}

export function closeViewer() {
  if (!cur) return;
  const c = cur;
  cur = null;
  root.hidden = true;
  root.replaceChildren();
  c.onClose?.(c.id);
}

/** Re-render after new results: secOf maps a file id to its section; close when the image is gone. */
export function refreshViewer(secOf) {
  if (!cur) return;
  const sec = secOf.get(cur.id);
  if (!sec) { closeViewer(); return; }
  cur.section = sec;
  render();
}

const members = () => cur.section.members;
const index = () => members().findIndex((m) => m.id === cur.id);
const isGroup = () => cur.section.kind === "group";

function step(d) {
  const ms = members();
  const i = index() + d;
  if (i < 0 || i >= ms.length) return;
  cur.id = ms[i].id;
  render();
}

function onKey(e) {
  if (!cur) return;
  const k = e.key;
  if (k === "Escape") { e.preventDefault(); closeViewer(); }
  else if (k === "ArrowRight") { e.preventDefault(); step(1); }
  else if (k === "ArrowLeft") { e.preventDefault(); step(-1); }
  else if (k === "Home") { e.preventDefault(); step(-index()); }
  else if (k === "End") { e.preventDefault(); step(members().length - 1 - index()); }
  else if ((k === "c" || k === "C") && !e.ctrlKey && !e.metaKey && !e.altKey && isGroup()) { e.preventDefault(); cur.compare = !cur.compare; render(); }
  else if (k === "Tab") trapTab(e);
  e.stopPropagation();
}

function trapTab(e) {
  const f = [...root.querySelectorAll("button:not(:disabled)")];
  if (!f.length) return;
  const i = f.indexOf(document.activeElement);
  if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
  else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0].focus(); }
}

function pane(m, label) {
  const tag = isGroup()
    ? (m.exemplar ? h("span", { class: "badge exemplar" }, "Exemplar") : h("span", { class: "badge similar" }, `${formatPercent(m.match)} match`))
    : null;
  const box = h("div", { class: "v-img" });
  const img = h("img", { alt: m.name, decoding: "async", draggable: "false" });
  img.addEventListener("error", () => img.replaceWith(placeholder(m, "No preview")), { once: true });
  box.append(img);
  const sid = cur.scanId;
  // size the request from the laid-out pane
  requestAnimationFrame(() => {
    if (!box.isConnected) return;
    const r = box.getBoundingClientRect();
    img.src = thumbUrl(sid, m.id, Math.min(2560, Math.max(r.width, r.height) * (window.devicePixelRatio || 1)));
  });
  const rows = [
    ["New name", m.newName || "Not written (left out)"],
    ["Name now", m.name], ["Folder", m.folder],
    ["Resolution", m.width ? `${formatCount(m.width)} × ${formatCount(m.height)}` : "Unknown"],
    ["Size", `${formatSize(m.size)} (${formatCount(m.size)} bytes)`],
    ["Modified", formatDate(m.mtime)], ["Format", m.format],
  ];
  return h("section", { class: "v-pane" },
    h("div", { class: "v-pane-label" }, h("span", null, label), tag),
    box,
    h("dl", { class: "v-meta" }, rows.map(([k, v]) => [h("dt", null, k), h("dd", { title: v }, v)])));
}

function render() {
  const ms = members();
  const i = index();
  const m = ms[i];
  const ex = ms[0];
  const btn = (label, ic, run, cls = "btn quiet") => {
    const b = h("button", { class: cls, type: "button" }, ic ? icon(ic, 16) : null, label);
    b.addEventListener("click", run);
    return b;
  };
  const where = cur.section.kind === "group" ? `group ${cur.section.name}` : cur.section.kind === "loners" ? "“Matches nothing”" : "“Left out”";
  const cmp = isGroup() ? btn(cur.compare ? "Single view" : "Compare with exemplar", "compare", () => { cur.compare = !cur.compare; render(); }) : null;
  if (cmp) {
    cmp.disabled = i === 0;
    cmp.setAttribute("aria-pressed", String(cur.compare));
    cmp.title = "Show the group's exemplar beside this image (C)";
  }
  const close = h("button", { class: "icon-btn", type: "button", "aria-label": "Close the viewer", title: "Close (Esc)" }, icon("x", 16));
  close.addEventListener("click", closeViewer);

  const top = h("div", { class: "v-top" },
    h("div", { class: "v-title" }, h("strong", null, m.newName || m.name), h("span", null, `${formatCount(i + 1)} of ${formatCount(ms.length)} in ${where}`)),
    cmp,
    btn("Open", "external", () => cur.open(m.id)),
    btn("Show in Explorer", "folder", () => cur.reveal(m.id)),
    close);

  const body = h("div", { class: "v-body" }, pane(m, i === 0 && isGroup() ? "Exemplar" : "This image"));
  if (cur.compare && i > 0 && isGroup()) body.append(pane(ex, "Exemplar"));
  const prev = h("button", { class: "v-nav prev", type: "button", "aria-label": "Previous image", disabled: i === 0 || null }, icon("left", 20));
  prev.addEventListener("click", () => step(-1));
  const next = h("button", { class: "v-nav next", type: "button", "aria-label": "Next image", disabled: i === ms.length - 1 || null }, icon("right", 20));
  next.addEventListener("click", () => step(1));
  body.append(prev, next);

  const hint = h("p", { class: "v-hint" },
    h("span", null, h("kbd", null, "←"), h("kbd", null, "→"), cur.section.kind === "group" ? " move through the group" : " move through the list"),
    isGroup() ? h("span", null, h("kbd", null, "C"), " compares with the exemplar") : null,
    h("span", null, h("kbd", null, "Esc"), " closes"));
  const hadFocus = root.contains(document.activeElement) && document.activeElement !== root;
  root.replaceChildren(top, body, hint);
  if (hadFocus) root.focus();
}
