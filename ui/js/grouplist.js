// The virtualised section list. Only the visible sections plus an overscan
// are in the DOM. Heights come from layout arithmetic (layout.js), so the
// total height and every offset are exact before anything renders.
//
// Image grouper: setGroups() after an edit keeps every rendered section whose
// content did not change, and reuses the tile elements of the ones that did,
// so thumbnails never reload or flicker. Tile events are delegated here and
// read the tile's dataset.
import { h, icon } from "./dom.js";
import { formatPercent, plural, formatCount } from "./format.js";
import { L, metricsFor, sectionHeight, tileHeight, rowTop } from "./layout.js";
import { createTile, setTileSelected, tileSig } from "./tile.js";

const PREVIEW_ROWS = 2; // a collapsed "Matches nothing" section still shows its first rows

const LONER_TEXT = {
  own: "Each is written as a group of its own.",
  together: "Written together as one group.",
  omit: "Not written (left out by the rule).",
};

/** "+3 written": images of this group that an earlier output wrote (they are not on the page). */
function writtenChip(s) {
  if (!s.written) return null;
  const n = s.written;
  const tip = `${plural(n, "image of this group was", "images of this group were")} already written; the rest count on from ${s.nextName || "the next number"}.`;
  return h("span", { class: "gwritten", title: tip, "aria-label": tip }, `+${formatCount(n)} written`);
}

function secTitle(s) {
  const n = formatCount(s.members.length);
  if (s.kind === "loners") return `Matches nothing (${n})`;
  if (s.kind === "excluded") return `Left out (${n})`;
  return s.name;
}

export class GroupList {
  /**
   * scroller: the scrolling element. ctx: { isSel(id), isGroupSel(gid), groupSelCount(),
   * collapsed(key), toggleCollapse(key), rename(gid, name) → Promise<bool>,
   * split(gid), dissolve(gid), merge(), attachLoners(), selectGroup(gid, on), writeSelected(),
   * tileClick(tile, e), tileOpen(tile), tileMenu(tile, x, y), tilePointerDown(tile, e) }
   */
  constructor(scroller, ctx, tileMax) {
    this.scroller = scroller;
    this.ctx = ctx;
    this.spacer = h("div", { class: "glist-spacer" });
    scroller.append(this.spacer);
    this.sections = [];
    this.groups = [];          // per section: { sec, members (the shown ones) }, for the keyboard module
    this.offsets = new Float64Array(1);
    this.heights = new Float64Array(0);
    this.rendered = new Map(); // index -> element
    this.pinned = null;        // a section key kept in the DOM (the source of a drag)
    this.tileMax = tileMax;
    this.mx = metricsFor(scroller.clientWidth || 800, tileMax);
    this.raf = 0;
    this.sizeRaf = 0;
    this.renaming = null;
    scroller.addEventListener("scroll", () => this.schedule(), { passive: true });
    this.ro = new ResizeObserver(() => this.onResize());
    this.ro.observe(scroller);
    this.wireTiles();
  }

  wireTiles() {
    const tileOf = (e) => {
      const t = e.target instanceof Element ? e.target.closest(".tile[data-id]") : null;
      return t && this.scroller.contains(t) ? t : null;
    };
    this.scroller.addEventListener("click", (e) => { const t = tileOf(e); if (t) this.ctx.tileClick(t, e); });
    this.scroller.addEventListener("dblclick", (e) => { const t = tileOf(e); if (t) { e.preventDefault(); this.ctx.tileOpen(t); } });
    this.scroller.addEventListener("contextmenu", (e) => { const t = tileOf(e); if (t) { e.preventDefault(); this.ctx.tileMenu(t, e.clientX, e.clientY); } });
    this.scroller.addEventListener("pointerdown", (e) => { const t = tileOf(e); if (t) this.ctx.tilePointerDown(t, e); });
  }

  schedule() {
    if (this.raf) return;
    this.raf = requestAnimationFrame(() => { this.raf = 0; this.render(); });
  }

  /**
   * Replace the sections. keepScroll: keep scrollTop (an edit); else go to the top.
   * Rendered sections that did not change stay in place; changed ones reuse their tiles.
   */
  setGroups(sections, keepScroll = true, anchor = null) {
    this.sections = sections;
    this.harvest();
    this.relayout();
    if (!keepScroll) this.scroller.scrollTop = 0;
    else if (anchor) {
      // the backend orders the groups again after an edit: keep the anchored section where it was on screen
      const i = sections.findIndex((s) => s.key === anchor.key);
      if (i >= 0) this.scroller.scrollTop = Math.max(0, this.offsets[i] - anchor.delta);
    }
    this.render();
    this.dropHarvest();
  }

  /**
   * Where a section sits on screen now, for setGroups(): the section `key` when it is
   * in view, else the section at the top of the viewport. null when the list is empty.
   */
  captureAnchor(key) {
    if (!this.sections.length) return null;
    const st = this.scroller.scrollTop;
    const vh = this.scroller.clientHeight;
    let i = key != null ? this.sections.findIndex((s) => s.key === key) : -1;
    if (i < 0 || this.offsets[i] + this.heights[i] < st || this.offsets[i] > st + vh) i = this.indexAt(st);
    return { key: this.sections[i].key, delta: this.offsets[i] - st };
  }

  /** Move the rendered elements into the reuse pools (sections by key, tiles by id). */
  harvest() {
    this.oldSecs = new Map();
    this.oldTiles = new Map();
    for (const el of this.rendered.values()) {
      this.oldSecs.set(el.dataset.key, el);
      for (const t of el.querySelectorAll(".tile[data-id]")) this.oldTiles.set(t.dataset.id, t);
    }
    this.rendered.clear();
  }

  dropHarvest() {
    for (const el of this.oldSecs?.values() || []) el.remove();
    this.oldSecs = null;
    this.oldTiles = null;
  }

  clear() {
    for (const el of this.rendered.values()) el.remove();
    this.rendered.clear();
  }

  shownCount(s) {
    const n = s.members.length;
    if (!this.ctx.collapsed(s.key)) return n;
    if (s.kind === "loners") return Math.min(n, PREVIEW_ROWS * this.mx.cols);
    return 0;
  }

  relayout() {
    const n = this.sections.length;
    this.heights = new Float64Array(n);
    this.offsets = new Float64Array(n + 1);
    this.groups = new Array(n);
    let y = L.listPadTop;
    for (let i = 0; i < n; i++) {
      const s = this.sections[i];
      const shown = this.shownCount(s);
      this.groups[i] = { sec: s, members: shown === s.members.length ? s.members : s.members.slice(0, shown) };
      this.offsets[i] = y;
      const hgt = sectionHeight(this.mx, shown);
      this.heights[i] = hgt;
      y += hgt + L.groupGap;
    }
    this.offsets[n] = y;
    this.spacer.style.height = `${n ? y - L.groupGap + L.listPadBottom : 0}px`;
  }

  onResize() {
    const w = this.scroller.clientWidth;
    if (!w || w === this.mx.listWidth) { this.schedule(); return; }
    this.remeasure(w);
  }

  /** The largest tile width changed (the toolbar slider): recompute every height, at most once a frame. */
  setTileMax(v) {
    if (v === this.tileMax) return;
    this.tileMax = v;
    if (this.sizeRaf) return;
    this.sizeRaf = requestAnimationFrame(() => {
      this.sizeRaf = 0;
      const w = this.scroller.clientWidth || this.mx.listWidth;
      if (w === this.mx.listWidth && this.tileMax === this.mx.tileMax) return;
      this.remeasure(w);
    });
  }

  /** New metrics; keep the section at the top of the viewport, and how far into it we are. */
  remeasure(w) {
    const top = this.scroller.scrollTop;
    const i = this.indexAt(top);
    const frac = this.heights[i] ? (top - this.offsets[i]) / this.heights[i] : 0;
    const before = this.mx;
    this.mx = metricsFor(w, this.tileMax);
    if (before.cols === this.mx.cols && before.tileW === this.mx.tileW && this.rendered.size) {
      this.schedule();
      return;
    }
    this.clear();
    this.relayout();
    if (this.sections.length) this.scroller.scrollTop = this.offsets[i] + frac * this.heights[i];
    this.render();
  }

  /** Re-layout after a collapse toggle, keeping everything else. */
  refresh() { this.setGroups(this.sections, true); }

  /** The index of the section that covers y (binary search). */
  indexAt(y) {
    const n = this.sections.length;
    if (!n) return 0;
    let lo = 0, hi = n - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.offsets[mid] <= y) lo = mid; else hi = mid - 1;
    }
    return lo;
  }

  render() {
    const n = this.sections.length;
    if (!n) { this.clear(); return; }
    const vh = this.scroller.clientHeight;
    const top = this.scroller.scrollTop;
    const over = Math.max(400, vh * 0.75);
    const first = this.indexAt(Math.max(0, top - over));
    const last = this.indexAt(top + vh + over);
    for (const [i, el] of this.rendered) {
      if ((i < first || i > last) && el.dataset.key !== this.pinned && !el.contains(this.renaming)) {
        el.remove();
        this.rendered.delete(i);
      }
    }
    const want = new Set();
    for (let i = first; i <= last; i++) want.add(i);
    if (this.pinned) { const pi = this.sections.findIndex((s) => s.key === this.pinned); if (pi >= 0) want.add(pi); }
    for (const i of want) {
      if (this.rendered.has(i)) continue;
      const el = this.buildGroup(i);
      if (!el.isConnected) this.spacer.append(el);
      this.rendered.set(i, el);
    }
  }

  sectionSig(i) {
    const s = this.sections[i];
    const g = this.groups[i];
    const mx = this.mx;
    return [s.key, s.kind, s.name, s.custom, s.edited, s.cohesion, s.rule, !!s.canAttach, s.written || 0, s.nextName, s.members.length, g.members.length, mx.cols, mx.tileW,
      g.members.map((m) => tileSig(m, s, mx)).join(";")].join("\u0001");
  }

  buildGroup(i) {
    const s = this.sections[i];
    const sig = this.sectionSig(i);
    const style = { top: `${this.offsets[i]}px`, height: `${this.heights[i]}px` };
    const old = this.oldSecs?.get(s.key);
    if (old && old.dataset.sig === sig) {
      // unchanged: move it into place and renumber the tiles
      this.oldSecs.delete(s.key);
      Object.assign(old.style, style);
      old.dataset.g = String(i);
      for (const t of old.querySelectorAll(".tile[data-id]")) t.dataset.g = String(i);
      this.syncHead(old, s);
      this.syncTiles(old);
      return old;
    }
    const mx = this.mx;
    const shown = this.groups[i].members;
    const ctx = { mx, tileH: tileHeight(mx), isSel: this.ctx.isSel };
    const tiles = shown.map((m, mi) => {
      const prev = this.oldTiles?.get(String(m.id));
      if (prev && prev.dataset.tsig === tileSig(m, s, mx)) {
        this.oldTiles.delete(String(m.id));
        prev.dataset.g = String(i); prev.dataset.m = String(mi); prev.dataset.sec = s.key;
        setTileSelected(prev, this.ctx.isSel(m.id));
        return prev;
      }
      const t = createTile(m, s, i, mi, ctx);
      t.dataset.tsig = tileSig(m, s, mx);
      return t;
    });
    const grid = h("div", { class: "tiles", role: "listbox", "aria-multiselectable": "true", "aria-label": secTitle(s),
      style: { gridTemplateColumns: `repeat(${Math.max(1, Math.min(mx.cols, shown.length))}, ${mx.tileW}px)` } }, tiles);
    const el = h("section", {
      class: `group${s.kind === "group" ? "" : ` gsec-${s.kind}`}`,
      style,
      dataset: { g: String(i), key: s.key, sig, ...(s.kind === "group" ? { id: String(s.gid) } : { section: s.kind }) },
      "aria-label": `${secTitle(s)}, ${plural(s.members.length, "image", "images")}`,
    }, this.buildHead(s), grid);
    if (old) { old.replaceWith(el); this.oldSecs.delete(s.key); }
    return el;
  }

  buildHead(s) {
    const c = this.ctx;
    if (s.kind === "group") {
      const tick = h("input", { type: "checkbox", class: "gsel", "aria-label": `Tick group ${s.name} to merge or write it`, title: "Tick this group to merge it with others or to write it" });
      tick.checked = c.isGroupSel(s.gid);
      tick.addEventListener("change", () => c.selectGroup(s.gid, tick.checked));
      const title = h("h3", { class: "gtitle", tabindex: "0", title: `${s.custom ? "Named by you" : "Numbered"}. Click or press F2 to rename.` }, s.name);
      title.addEventListener("click", () => this.startRename(s.gid));
      title.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === "F2") { e.preventDefault(); e.stopPropagation(); this.startRename(s.gid); } });
      const merge = h("button", { class: "btn small gmerge", type: "button", hidden: true }, icon("merge", 14), "Merge");
      merge.addEventListener("click", () => c.merge());
      const write = h("button", { class: "btn small gwrite", type: "button", hidden: true,
        title: "Write the selected images and the ticked groups now (Ctrl+Enter)" }, "Write selected…");
      write.hidden = !c.isGroupSel(s.gid);
      write.addEventListener("click", () => c.writeSelected());
      const split = h("button", { class: "btn quiet small", type: "button", title: "Split this group in two at its weakest link" }, icon("split", 14), "Split in two");
      split.addEventListener("click", () => c.split(s.gid));
      const dissolve = h("button", { class: "btn quiet small", type: "button", title: "Send every image of this group to “Matches nothing”. No file is deleted." }, icon("dissolve", 14), "Dissolve");
      dissolve.addEventListener("click", () => c.dissolve(s.gid));
      const head = h("header", { class: "ghead" },
        tick,
        h("div", { class: "gname" }, title),
        h("span", { class: "gsub" }, plural(s.members.length, "image", "images")),
        h("span", { class: "gsub gcoh", title: "Cohesion: the mean match of the images to the exemplar" }, `${formatPercent(s.cohesion)} cohesion`),
        s.edited ? h("span", { class: "gedited", title: "You changed the images of this group" }, "Edited") : null,
        writtenChip(s),
        s.custom ? h("span", { class: "gsub gfolder", title: "The subfolder name when “A subfolder per group” is on" }, s.folderName) : null,
        h("span", { class: "gactions" }, write, merge, split, dissolve));
      this.syncMerge(head, s);
      return head;
    }
    const n = s.members.length;
    const collapsible = s.kind === "excluded" ? n > 0 : n > PREVIEW_ROWS * this.mx.cols;
    const collapsed = c.collapsed(s.key);
    const toggle = collapsible ? h("button", { class: "btn quiet small gtoggle", type: "button", "aria-expanded": collapsed ? "false" : "true" },
      icon("chevron", 14), collapsed ? (s.kind === "loners" ? `Show all ${formatCount(n)}` : "Show") : (s.kind === "loners" ? "Show fewer" : "Hide")) : null;
    toggle?.addEventListener("click", () => c.toggleCollapse(s.key));
    const sub = s.kind === "loners"
      ? (n ? (LONER_TEXT[s.rule] || "") + (s.rule === "together" && s.name ? ` Group ${s.name}.` : "") : "Every image belongs to a group.")
      : (n ? "The output does not write these images." : "Drop images here to leave them out of the output.");
    const attach = s.kind === "loners" && s.canAttach
      ? h("button", { class: "btn small", type: "button", id: "attach-loners",
        title: "Put each of these images into the group it is nearest to, when it is close enough. One step: Undo takes it back." },
      icon("group-new", 14), "Attach to nearest groups") : null;
    attach?.addEventListener("click", () => c.attachLoners());
    return h("header", { class: "ghead" },
      h("div", { class: "gname" }, h("h3", { class: "gtitle" }, secTitle(s))),
      s.kind === "loners" && s.rule === "together" ? writtenChip(s) : null,
      h("span", { class: "gsub gnote" }, sub),
      h("span", { class: "gactions" }, attach, toggle));
  }

  syncMerge(head, s) {
    const btn = head.querySelector(".gmerge");
    if (!btn) return;
    const n = this.ctx.groupSelCount();
    const on = n >= 2 && this.ctx.isGroupSel(s.gid);
    btn.hidden = !on;
    if (on) { btn.lastChild.textContent = `Merge ${formatCount(n)} groups`; btn.title = "Merge the selected groups into one. The first keeps its name."; }
  }

  syncHead(el, s) {
    const head = el.querySelector(".ghead");
    const tick = head?.querySelector(".gsel");
    if (tick) tick.checked = this.ctx.isGroupSel(s.gid);
    if (head) this.syncMerge(head, s);
    const write = head?.querySelector(".gwrite");
    if (write) write.hidden = !this.ctx.isGroupSel(s.gid);
  }

  syncTiles(el) {
    for (const t of el.querySelectorAll(".tile[data-id]")) setTileSelected(t, this.ctx.isSel(Number(t.dataset.id)));
  }

  /** Update the selection marks of the rendered tiles and the group headers. */
  refreshSelection() {
    for (const [i, el] of this.rendered) {
      this.syncTiles(el);
      this.syncHead(el, this.sections[i]);
    }
  }

  /** Rename a group in place: the title becomes a text field. */
  startRename(gid) {
    const i = this.sections.findIndex((s) => s.kind === "group" && s.gid === gid);
    if (i < 0) return;
    this.revealSection(i);
    const el = this.rendered.get(i);
    const title = el?.querySelector(".gtitle");
    if (!title || title.querySelector("input")) return;
    const s = this.sections[i];
    const input = h("input", { type: "text", class: "grename", value: s.custom ? s.name : "", placeholder: s.custom ? "" : `${s.name} (a number)`,
      maxlength: "80", spellcheck: "false", "aria-label": `New name for group ${s.name}. Empty gives it its number back.` });
    title.replaceChildren(input);
    this.renaming = input;
    input.focus();
    input.select();
    let done = false;
    const finish = () => {
      done = true;
      this.renaming = null;
      if (title.isConnected) { title.replaceChildren(s.name); title.focus(); }
    };
    const commit = async () => {
      if (done) return;
      const v = input.value;
      if ((s.custom ? s.name : "") === v.trim()) { finish(); return; }
      input.disabled = true;
      const ok = await this.ctx.rename(gid, v);
      if (ok) { done = true; this.renaming = null; return; } // the list re-renders from the new arrangement
      input.disabled = false;
      input.focus();
    };
    input.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") { e.preventDefault(); commit(); }
      else if (e.key === "Escape") { e.preventDefault(); finish(); }
    });
    input.addEventListener("blur", () => { if (!done && !input.disabled) commit(); });
    input.addEventListener("click", (e) => e.stopPropagation());
  }

  tileEl(gi, mi) {
    const el = this.rendered.get(gi);
    return el ? el.querySelector(`.tile[data-m="${mi}"]`) : null;
  }

  sectionEl(key) {
    for (const el of this.rendered.values()) if (el.dataset.key === key) return el;
    return null;
  }

  revealSection(i) {
    const st = this.scroller.scrollTop, vh = this.scroller.clientHeight;
    const top = this.offsets[i];
    if (top - 8 < st || top + 60 > st + vh) this.scroller.scrollTop = Math.max(0, top - 8);
    this.render();
  }

  /** Scroll so that tile (gi, mi) is fully visible, render, and return it. */
  reveal(gi, mi) {
    const g = this.groups[gi];
    if (!g || mi >= g.members.length) return null;
    const row = Math.floor(mi / this.mx.cols);
    const th = tileHeight(this.mx);
    const tTop = this.offsets[gi] + rowTop(this.mx, row);
    const st = this.scroller.scrollTop, vh = this.scroller.clientHeight;
    const wantTop = row === 0 ? this.offsets[gi] - 8 : tTop - 8;
    if (wantTop < st) this.scroller.scrollTop = wantTop;
    else if (tTop + th + 8 > st + vh) this.scroller.scrollTop = Math.min(wantTop, tTop + th + 8 - vh);
    this.render();
    return this.tileEl(gi, mi);
  }

  /** The first section whose top is in the viewport (for focusing). */
  firstVisible() {
    let i = this.indexAt(this.scroller.scrollTop + 1);
    while (i < this.groups.length - 1 && !this.groups[i].members.length) i++;
    return i;
  }
}
