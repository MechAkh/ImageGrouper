// One member tile: the image fitted inside a 4:3 frame, and the caption with
// the new name first. Every handler reads the tile's dataset, so a tile can be
// reused at another place in the list after an edit (no thumbnail flicker).
import { h, icon } from "./dom.js";
import { formatPercent, elideMiddle } from "./format.js";
import { L } from "./layout.js";
import { thumbUrl } from "./api.js";

const FONT_STACK = '"Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI", system-ui, sans-serif';
const NEW_FONT = `600 13px ${FONT_STACK}`;
const SMALL_FONT = `400 12px ${FONT_STACK}`;

/** The placeholder of a file with no thumbnail: its format name. */
export function placeholder(m, text) {
  return h("span", { class: "ph" }, icon("image", 22), h("b", null, m.format || "Image"), h("span", null, text));
}

// Thumbnails that failed once (404 / 415) show the placeholder at once next time.
const failed = new Set();

// The scan id of the arrangement the tiles show (thumbnail URLs carry it).
let scanId = 0;
export function setScanId(id) { scanId = id; }

/** No playback in this app; the shared keyboard module still calls this. */
export function stopPlayback() {}

/** What a tile shows; a tile is reused only while this stays the same. */
export function tileSig(m, sec, mx) {
  return `${m.id}|${sec.kind}|${m.newName}|${m.match}|${m.exemplar ? 1 : 0}|${m.name}|${m.folder}|${mx.tileW}|${mx.thumbH}|${scanId}`;
}

function matchText(m, sec) {
  if (sec.kind !== "group" || m.match == null || m.exemplar) return null; // the exemplar has its badge
  return `${formatPercent(m.match)} match`;
}

/**
 * Build a tile. ctx: { mx, tileH, isSel(id) }; the list wires the events.
 */
export function createTile(m, sec, gi, mi, ctx) {
  const { mx } = ctx;
  const frame = h("div", { class: "frame" });
  const mark = h("span", { class: "selmark", "aria-hidden": "true" }, icon("check", 14));
  const badge = sec.kind === "group" && m.exemplar
    ? h("span", { class: "badge exemplar", title: "The most typical image of this group. Its new name ends in _1." }, "Exemplar") : null;
  const thumb = h("div", { class: "thumb img", style: { height: `${mx.thumbH}px` } }, frame, badge, mark);

  const boxW = mx.tileW - 2 * L.tileBorder;
  const url = thumbUrl(scanId, m.id, boxW * (window.devicePixelRatio || 1));
  if (failed.has(url)) {
    thumb.classList.add("no-preview");
    frame.replaceChildren(placeholder(m, "No preview"));
  } else {
    thumb.classList.add("loading");
    const img = h("img", { alt: "", decoding: "async", draggable: "false" });
    img.addEventListener("load", () => thumb.classList.remove("loading"), { once: true });
    img.addEventListener("error", () => {
      failed.add(url);
      thumb.classList.remove("loading");
      thumb.classList.add("no-preview");
      frame.replaceChildren(placeholder(m, "No preview"));
    }, { once: true });
    img.src = url;
    frame.append(img);
  }

  const capW = mx.tileW - 2 * L.tileBorder - 24;
  const out = sec.kind === "excluded" || !m.newName;
  const mt = matchText(m, sec);
  const res = m.width ? `${m.width}×${m.height}` : "";
  const cap = h("div", { class: "cap" },
    out
      ? (m.omitted
        ? h("div", { class: "tnew none", title: "The rule for images that match nothing leaves this image out: the output does not write it" }, "Not written (left out by the rule)")
        : h("div", { class: "tnew none", title: "Left out: the output does not write this image" }, "Not written"))
      : h("div", { class: "tnew", title: `New name: ${m.newName}` }, elideMiddle(m.newName, capW, NEW_FONT)),
    h("div", { class: "tcur", title: m.name }, elideMiddle(m.name, capW, SMALL_FONT)),
    h("div", { class: "tfolder", title: m.folder }, elideMiddle(m.folder, capW, SMALL_FONT)),
    h("div", { class: "chips" },
      mt ? h("span", { class: `chip${m.exemplar ? " ex" : ""}`, title: m.exemplar ? "Every other match is measured against this image" : "Similarity to the group's exemplar" }, mt) : null,
      res ? h("span", { class: "chip quiet" }, res) : null,
      h("span", { class: "chip quiet" }, m.format)));

  const selected = ctx.isSel(m.id);
  return h("div", {
    class: `tile${selected ? " sel" : ""}`,
    role: "option",
    "aria-selected": selected ? "true" : "false",
    "aria-label": `${out ? "" : `${m.newName}, `}now ${m.name}, ${m.folder}${mt ? `, ${mt}` : ""}`,
    tabindex: "-1",
    style: { width: `${mx.tileW}px`, height: `${ctx.tileH}px` },
    dataset: { id: String(m.id), g: String(gi), m: String(mi), sec: sec.key },
  }, thumb, cap);
}

export function setTileSelected(tile, on) {
  tile.classList.toggle("sel", on);
  tile.setAttribute("aria-selected", on ? "true" : "false");
}
