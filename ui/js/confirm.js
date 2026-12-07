// Image grouper's own modal dialogs: confirms with stable button ids
// (#confirm-ok, #confirm-cancel) and dialogs with any buttons. The shared
// dialogs.js stays as it is in the sibling apps; this builds on its styles.
import { h, icon } from "./dom.js";

/**
 * A dialog with free content and buttons. Resolves with the value of the
 * button pressed, or null for Esc.
 * opts: { title, id, wide, body: [Node], buttons: [{ label, value, kind, id, disabled, run }], focus: value,
 *         onOpen(dlg, close) }
 * A button with `run` does not close the dialog; it calls run(dlg, close).
 */
export function dialogBox(opts) {
  return new Promise((resolve) => {
    let answered = false;
    const dlg = h("dialog", { class: `dlg${opts.wide ? " dlg-wide" : ""}`, id: opts.id || null, "aria-labelledby": "dlgx-title" });
    const finish = (v) => { if (answered) return; answered = true; dlg.close(); dlg.remove(); resolve(v); };
    const buttons = opts.buttons.map((b) => {
      const el = h("button", { class: `btn ${b.kind || ""}`.trim(), type: "button", id: b.id || null, disabled: b.disabled || null, title: b.title || null }, b.label);
      el.addEventListener("click", () => (b.run ? b.run(dlg, finish) : finish(b.value)));
      el.dataset.value = String(b.value);
      return el;
    });
    const titleEl = h("h2", { id: "dlgx-title" }, opts.title);
    dlg.append(titleEl, ...(opts.body || []).filter(Boolean), h("div", { class: "dlg-actions" }, buttons));
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); finish(null); });
    dlg.addEventListener("keydown", (e) => e.stopPropagation());
    document.body.append(dlg);
    dlg.showModal();
    const f = buttons.find((b) => b.dataset.value === String(opts.focus) && !b.disabled) || buttons.find((b) => !b.disabled);
    f?.focus();
    opts.onOpen?.(dlg, finish);
  });
}

/** A warning block, as dialogs.js draws it. */
export const warnBlock = (text) => h("p", { class: "dlg-warn" }, icon("warn", 18), h("span", null, text));

/**
 * Ask a question. Resolves true for OK, false for Cancel / Esc.
 * opts: { title, text, warn, body: [Node], okText, cancelText, danger, wide, noOk }
 * A danger confirm keeps the focus on Cancel; an ordinary one focuses OK.
 */
export async function confirmBox(opts) {
  const buttons = [{ label: opts.cancelText || "Cancel", value: "cancel", id: "confirm-cancel" }];
  if (!opts.noOk) buttons.push({ label: opts.okText || "OK", value: "ok", id: "confirm-ok", kind: opts.danger ? "danger" : "primary" });
  const v = await dialogBox({
    title: opts.title, wide: opts.wide,
    body: [opts.warn ? warnBlock(opts.warn) : null, opts.text ? h("p", { class: "dlg-text" }, opts.text) : null, ...(opts.body || [])],
    buttons, focus: opts.danger || opts.noOk ? "cancel" : "ok",
  });
  return v === "ok";
}
