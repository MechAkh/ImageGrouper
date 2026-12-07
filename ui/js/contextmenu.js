// The custom context menu (Open, Show in Explorer, Copy path, Toggle).
import { h } from "./dom.js";

let current = null;

export function closeMenu(restoreFocus = true) {
  if (!current) return;
  const { el, returnTo } = current;
  current = null;
  el.remove();
  if (restoreFocus && returnTo && returnTo.isConnected) returnTo.focus();
}

/** items: [{ label, hint, run, disabled }] */
export function openMenu(x, y, items, returnTo) {
  closeMenu(false);
  const buttons = items.map((it) => {
    const b = h("button", { class: "menu-item", type: "button", role: "menuitem", tabindex: "-1", disabled: it.disabled || null },
      h("span", null, it.label), it.hint ? h("kbd", null, it.hint) : null);
    b.addEventListener("click", () => { closeMenu(); it.run(); });
    return b;
  });
  const el = h("div", { class: "menu", role: "menu", "aria-label": "File actions" }, buttons);
  document.body.append(el);
  // keep it on screen
  const r = el.getBoundingClientRect();
  const left = Math.min(x, window.innerWidth - r.width - 8);
  const top = Math.min(y, window.innerHeight - r.height - 8);
  el.style.left = `${Math.max(8, left)}px`;
  el.style.top = `${Math.max(8, top)}px`;
  current = { el, returnTo };
  const focusables = buttons.filter((b) => !b.disabled);
  focusables[0]?.focus();
  el.addEventListener("keydown", (e) => {
    const i = focusables.indexOf(document.activeElement);
    if (e.key === "ArrowDown") { e.preventDefault(); focusables[(i + 1) % focusables.length].focus(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); focusables[(i - 1 + focusables.length) % focusables.length].focus(); }
    else if (e.key === "Home") { e.preventDefault(); focusables[0].focus(); }
    else if (e.key === "End") { e.preventDefault(); focusables[focusables.length - 1].focus(); }
    else if (e.key === "Escape" || e.key === "Tab") { e.preventDefault(); closeMenu(); }
    e.stopPropagation();
  });
}

export function menuOpen() { return !!current; }

// Close on any outside press, scroll or resize.
window.addEventListener("pointerdown", (e) => { if (current && !current.el.contains(e.target)) closeMenu(false); }, true);
window.addEventListener("resize", () => closeMenu(false));
window.addEventListener("blur", () => closeMenu(false));
document.addEventListener("scroll", () => closeMenu(false), true);

// Suppress the browser's own menu everywhere except in text inputs.
document.addEventListener("contextmenu", (e) => {
  const t = e.target;
  const textual = t instanceof HTMLTextAreaElement ||
    (t instanceof HTMLInputElement && ["text", "search", ""].includes(t.type));
  if (!textual) e.preventDefault();
});
