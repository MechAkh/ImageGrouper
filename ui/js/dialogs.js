// Modal dialogs (native <dialog>) and toasts.
import { h, icon } from "./dom.js";

/**
 * Ask a question. Resolves true for the OK button, false for Cancel / Esc.
 * opts: { title, text, warn, items: [{main, sub}], more, okText, cancelText, danger }
 */
export function ask(opts) {
  return new Promise((resolve) => {
    const cancel = h("button", { class: "btn", type: "button", value: "cancel" }, opts.cancelText || "Cancel");
    const ok = h("button", { class: `btn ${opts.danger ? "danger" : "primary"}`, type: "button", value: "ok" }, opts.okText || "OK");
    const list = opts.items?.length
      ? h("ul", { class: "dlg-list" },
          opts.items.map((it) => h("li", null, h("span", { class: "dlg-main" }, it.main), it.sub ? h("span", { class: "dlg-sub" }, it.sub) : null)),
          opts.more ? h("li", { class: "dlg-sub" }, opts.more) : null)
      : null;
    const dlg = h("dialog", { class: "dlg", "aria-labelledby": "dlg-title" },
      h("h2", { id: "dlg-title" }, opts.title),
      opts.warn ? h("p", { class: "dlg-warn" }, icon("warn", 18), h("span", null, opts.warn)) : null,
      opts.text ? h("p", { class: "dlg-text" }, opts.text) : null,
      list,
      h("div", { class: "dlg-actions" }, cancel, ok));
    let answered = false;
    const finish = (v) => { if (answered) return; answered = true; dlg.close(); dlg.remove(); resolve(v); };
    cancel.addEventListener("click", () => finish(false));
    ok.addEventListener("click", () => finish(true));
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); finish(false); });
    dlg.addEventListener("keydown", (e) => e.stopPropagation());
    document.body.append(dlg);
    dlg.showModal();
    cancel.focus();
  });
}

/** An information dialog with one Close button and a scrollable list. */
export function info(title, text, items) {
  return new Promise((resolve) => {
    const close = h("button", { class: "btn primary", type: "button" }, "Close");
    const dlg = h("dialog", { class: "dlg dlg-wide", "aria-labelledby": "dlg-title" },
      h("h2", { id: "dlg-title" }, title),
      text ? h("p", { class: "dlg-text" }, text) : null,
      items?.length ? h("ul", { class: "dlg-list dlg-scroll" }, items.map((it) => h("li", null,
        h("span", { class: "dlg-main mono" }, it.main), it.sub ? h("span", { class: "dlg-sub" }, it.sub) : null))) : null,
      h("div", { class: "dlg-actions" }, close));
    const finish = () => { dlg.close(); dlg.remove(); resolve(); };
    close.addEventListener("click", finish);
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); finish(); });
    dlg.addEventListener("keydown", (e) => e.stopPropagation());
    document.body.append(dlg);
    dlg.showModal();
    close.focus();
  });
}

// ---------- toasts ----------
let host = null;
function toastHost() {
  if (!host) { host = h("div", { class: "toasts", role: "status", "aria-live": "polite" }); document.body.append(host); }
  return host;
}

/**
 * Show a toast. opts: { text, kind: "info"|"error"|"success", action: {label, run}, details: [string], timeout }
 * Returns a function that dismisses it.
 */
export function toast(opts) {
  const t = h("div", { class: `toast ${opts.kind || "info"}` });
  const close = () => { t.classList.add("leaving"); setTimeout(() => t.remove(), 160); };
  const body = h("div", { class: "toast-body" }, h("div", { class: "toast-text" }, opts.text));
  if (opts.details?.length) {
    const shown = opts.details.slice(0, 4);
    body.append(h("ul", { class: "toast-details" }, shown.map((d) => h("li", null, d)),
      opts.details.length > shown.length ? h("li", null, `and ${opts.details.length - shown.length} more`) : null));
  }
  t.append(body);
  if (opts.action) {
    const b = h("button", { class: "btn primary small", type: "button" }, opts.action.label);
    b.addEventListener("click", () => { close(); opts.action.run(); });
    t.append(b);
  }
  const x = h("button", { class: "icon-btn", type: "button", "aria-label": "Dismiss" }, icon("x", 14));
  x.addEventListener("click", close);
  t.append(x);
  toastHost().append(t);
  const ms = opts.timeout ?? (opts.action ? 12000 : opts.kind === "error" ? 10000 : 5000);
  let timer = setTimeout(close, ms);
  t.addEventListener("pointerenter", () => clearTimeout(timer));
  t.addEventListener("pointerleave", () => { timer = setTimeout(close, 4000); });
  return close;
}
