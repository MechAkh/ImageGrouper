// Keyboard navigation of the contact sheet: arrows across tiles, rows and
// groups; Space toggles; Enter opens; Shift+F10 / menu key opens the menu.

/** Pure: the next focus position, or null when there is nowhere to go. */
export function nextPos(groups, cols, pos, key) {
  const { g, m } = pos;
  const n = groups[g].members.length;
  const col = m % cols, row = Math.floor(m / cols);
  switch (key) {
    case "ArrowRight":
      if (m + 1 < n) return { g, m: m + 1 };
      return g + 1 < groups.length ? { g: g + 1, m: 0 } : null;
    case "ArrowLeft":
      if (m > 0) return { g, m: m - 1 };
      return g > 0 ? { g: g - 1, m: groups[g - 1].members.length - 1 } : null;
    case "ArrowDown":
      if ((row + 1) * cols < n) return { g, m: Math.min(n - 1, (row + 1) * cols + col) };
      return g + 1 < groups.length ? { g: g + 1, m: Math.min(col, groups[g + 1].members.length - 1) } : null;
    case "ArrowUp": {
      if (row > 0) return { g, m: (row - 1) * cols + col };
      if (g === 0) return null;
      const np = groups[g - 1].members.length;
      const lastRow = Math.floor((np - 1) / cols);
      return { g: g - 1, m: Math.min(np - 1, lastRow * cols + col) };
    }
    case "Home": return { g, m: 0 };
    case "End": return { g, m: n - 1 };
    case "PageDown": return g + 1 < groups.length ? { g: g + 1, m: 0 } : { g, m: n - 1 };
    case "PageUp": return g > 0 ? { g: g - 1, m: 0 } : { g, m: 0 };
    default: return null;
  }
}

/**
 * opts: { scroller, list (GroupList), getGroups(), getFocus(), setFocus(pos, el),
 *         toggle(id), open(id), menuAt(id, x, y, el), requestDelete(), stopPlayback() }
 */
export function installKeyboard(opts) {
  const { scroller, list } = opts;

  function moveTo(pos) {
    const el = list.reveal(pos.g, pos.m);
    if (el) opts.setFocus(pos, el);
  }

  function currentTile() {
    const f = opts.getFocus();
    if (!f) return null;
    return list.tileEl(f.g, f.m) || list.reveal(f.g, f.m);
  }

  scroller.addEventListener("keydown", (e) => {
    const groups = opts.getGroups();
    if (!groups.length) return;
    let f = opts.getFocus();
    if (!f || !groups[f.g] || f.m >= groups[f.g].members.length) f = { g: list.firstVisible(), m: 0 };
    const ctrl = e.ctrlKey || e.metaKey;
    let key = e.key;
    if (ctrl && key === "Home") { e.preventDefault(); moveTo({ g: 0, m: 0 }); return; }
    if (ctrl && key === "End") { e.preventDefault(); const g = groups.length - 1; moveTo({ g, m: groups[g].members.length - 1 }); return; }
    if (["ArrowRight", "ArrowLeft", "ArrowDown", "ArrowUp", "Home", "End", "PageDown", "PageUp"].includes(key)) {
      e.preventDefault();
      const fromFocus = document.activeElement && document.activeElement.classList.contains("tile");
      const p = fromFocus ? nextPos(groups, list.mx.cols, f, key) : f;
      if (p) moveTo(p);
      return;
    }
    const member = groups[f.g]?.members[f.m];
    if (!member) return;
    if (key === " " || key === "Spacebar") { e.preventDefault(); moveTo(f); opts.toggle(member.id); return; }
    if (key === "Enter") { e.preventDefault(); opts.open(member.id); return; }
    if (key === "ContextMenu" || (key === "F10" && e.shiftKey)) {
      e.preventDefault();
      const el = currentTile();
      if (!el) return;
      const r = el.getBoundingClientRect();
      opts.menuAt(member.id, r.left + 24, r.top + Math.min(r.height / 2, 80), el);
      return;
    }
    if (key === "Escape") { opts.stopPlayback(); return; }
  });

  // Tab into the list lands on the remembered tile. While a tile has focus,
  // the scroller leaves the tab order, so Shift+Tab leaves the list.
  scroller.addEventListener("focus", (e) => {
    if (e.target !== scroller) return;
    const groups = opts.getGroups();
    if (!groups.length) return;
    let f = opts.getFocus();
    if (!f || !groups[f.g]) f = { g: list.firstVisible(), m: 0 };
    moveTo(f);
  });
  scroller.addEventListener("focusin", (e) => { if (e.target !== scroller) scroller.tabIndex = -1; });
  scroller.addEventListener("focusout", (e) => {
    if (!e.relatedTarget || !scroller.contains(e.relatedTarget)) scroller.tabIndex = 0;
  });
}
