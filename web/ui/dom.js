// Small DOM helpers shared by the screens: element builder, icons, toast, dialogs.

/** h("div", {class: "x", onclick: f}, child, "text", [more]) */
export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k in el && typeof v !== "string") el[k] = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  return fill(el, ...children);
}

/** Replaces el's children; nested arrays are flattened, null and false left out (as in h). */
export function fill(el, ...children) {
  el.replaceChildren(...children.flat(Infinity).filter((c) => c != null && c !== false));
  return el;
}

// Material icon paths (24x24), the same ones as android/app/src/main/res/drawable.
const PATHS = {
  add: "M19,13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z",
  apps: "M4,8h4V4H4v4zM10,20h4v-4h-4v4zM4,20h4v-4H4v4zM4,14h4v-4H4v4zM10,14h4v-4h-4v4zM16,4v4h4V4h-4zM10,8h4V4h-4v4zM16,14h4v-4h-4v4zM16,20h4v-4h-4v4z",
  back: "M20,11H7.83l5.59,-5.59L12,4l-8,8 8,8 1.41,-1.41L7.83,13H20v-2z",
  close: "M19,6.41L17.59,5 12,10.59 6.41,5 5,6.41 10.59,12 5,17.59 6.41,19 12,13.41 17.59,19 19,17.59 13.41,12z",
  delete: "M6,19c0,1.1 0.9,2 2,2h8c1.1,0 2,-0.9 2,-2V7H6v12zM19,4h-3.5l-1,-1h-5l-1,1H5v2h14V4z",
  desktop: "M21,2H3c-1.1,0 -2,0.9 -2,2v12c0,1.1 0.9,2 2,2h7v2H8v2h8v-2h-2v-2h7c1.1,0 2,-0.9 2,-2V4c0,-1.1 -0.9,-2 -2,-2zM21,16H3V4h18v12z",
  download: "M19,9h-4V3H9v6H5l7,7 7,-7zM5,18v2h14v-2H5z",
  file: "M6,2c-1.1,0 -1.99,0.9 -1.99,2L4,20c0,1.1 0.89,2 1.99,2H18c1.1,0 2,-0.9 2,-2V8l-6,-6H6zM13,9V3.5L18.5,9H13z",
  folder: "M10,4H4c-1.1,0 -1.99,0.9 -1.99,2L2,18c0,1.1 0.9,2 2,2h16c1.1,0 2,-0.9 2,-2V8c0,-1.1 -0.9,-2 -2,-2h-8l-2,-2z",
  home: "M10,20v-6h4v6h5v-8h3L12,3 2,12h3v8z",
  keyboard: "M20,5H4c-1.1,0 -1.99,0.9 -1.99,2L2,17c0,1.1 0.9,2 2,2h16c1.1,0 2,-0.9 2,-2V7c0,-1.1 -0.9,-2 -2,-2zM11,8h2v2h-2V8zM11,11h2v2h-2v-2zM8,8h2v2H8V8zM8,11h2v2H8v-2zM7,13H5v-2h2v2zM7,10H5V8h2v2zM16,17H8v-2h8v2zM16,13h-2v-2h2v2zM16,10h-2V8h2v2zM19,13h-2v-2h2v2zM19,10h-2V8h2v2z",
  more: "M12,8c1.1,0 2,-0.9 2,-2s-0.9,-2 -2,-2 -2,0.9 -2,2 0.9,2 2,2zM12,10c-1.1,0 -2,0.9 -2,2s0.9,2 2,2 2,-0.9 2,-2 -0.9,-2 -2,-2zM12,16c-1.1,0 -2,0.9 -2,2s0.9,2 2,2 2,-0.9 2,-2 -0.9,-2 -2,-2z",
  settings: "M19.14,12.94c0.04,-0.3 0.06,-0.61 0.06,-0.94c0,-0.32 -0.02,-0.64 -0.07,-0.94l2.03,-1.58c0.18,-0.14 0.23,-0.41 0.12,-0.61l-1.92,-3.32c-0.12,-0.22 -0.37,-0.29 -0.59,-0.22l-2.39,0.96c-0.5,-0.38 -1.03,-0.7 -1.62,-0.94L14.4,2.81c-0.04,-0.24 -0.24,-0.41 -0.48,-0.41h-3.84c-0.24,0 -0.43,0.17 -0.47,0.41L9.25,5.35C8.66,5.59 8.12,5.92 7.63,6.29L5.24,5.33c-0.22,-0.08 -0.47,0 -0.59,0.22L2.74,8.87C2.62,9.08 2.66,9.34 2.86,9.48l2.03,1.58C4.84,11.36 4.8,11.69 4.8,12s0.02,0.64 0.07,0.94l-2.03,1.58c-0.18,0.14 -0.23,0.41 -0.12,0.61l1.92,3.32c0.12,0.22 0.37,0.29 0.59,0.22l2.39,-0.96c0.5,0.38 1.03,0.7 1.62,0.94l0.36,2.54c0.05,0.24 0.24,0.41 0.48,0.41h3.84c0.24,0 0.44,-0.17 0.47,-0.41l0.36,-2.54c0.59,-0.24 1.13,-0.56 1.62,-0.94l2.39,0.96c0.22,0.08 0.47,0 0.59,-0.22l1.92,-3.32c0.12,-0.22 0.07,-0.47 -0.12,-0.61L19.14,12.94zM12,15.6c-1.98,0 -3.6,-1.62 -3.6,-3.6s1.62,-3.6 3.6,-3.6s3.6,1.62 3.6,3.6S13.98,15.6 12,15.6z",
  tasks: "M4,6H2v14c0,1.1 0.9,2 2,2h14v-2H4V6zM20,2H8c-1.1,0 -2,0.9 -2,2v12c0,1.1 0.9,2 2,2h12c1.1,0 2,-0.9 2,-2V4c0,-1.1 -0.9,-2 -2,-2zM20,16H8V4h12v12z",
  terminal: "M20,4H4C2.89,4 2,4.9 2,6v12c0,1.1 0.89,2 2,2h16c1.1,0 2,-0.9 2,-2V6C22,4.9 21.11,4 20,4zM20,18H4V8h16V18zM18,17h-6v-2h6V17zM7.5,17l-1.41,-1.41L8.67,13l-2.59,-2.59L7.5,9l4,4L7.5,17z",
  upload: "M9,16h6v-6h4l-7,-7 -7,7h4zM5,18h14v2H5z",
};

const SVG = "http://www.w3.org/2000/svg";

/** A decorative icon: the caller labels the button it sits in. */
export function icon(name, cls = "icon") {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", cls);
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", PATHS[name]);
  svg.append(path);
  return svg;
}

export function iconButton(name, label, onclick, cls = "") {
  return h("button", { class: `icon-btn ${cls}`, "aria-label": label, title: label, onclick }, icon(name));
}

/** A plain top bar: back button, title, actions. */
export function topBar(title, onBack, ...actions) {
  return h("div", { class: "topbar" }, iconButton("back", "Back", onBack), h("h1", {}, title), actions);
}

let toastTimer;
export function toast(message) {
  const el = document.getElementById("toast");
  el.textContent = message;
  el.classList.add("shown");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove("shown"), 3500);
}

/** A modal <dialog>; resolves with what `build(close)` passes to close (undefined on Escape). */
function modal(cls, build) {
  return new Promise((resolve) => {
    const dialog = h("dialog", { class: cls });
    const close = (value) => {
      dialog.close();
      dialog.remove();
      resolve(value);
    };
    dialog.addEventListener("cancel", (e) => {
      e.preventDefault();
      close(undefined);
    });
    // A tap on the backdrop (outside the dialog box) dismisses it.
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) {
        const r = dialog.getBoundingClientRect();
        if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) close(undefined);
      }
    });
    fill(dialog, build(close));
    document.body.append(dialog);
    dialog.showModal();
  });
}

/** Asks for a confirmation; resolves true or false. */
export async function confirmDialog(title, text, action, danger = true) {
  return (await modal("", (close) => [
    h("h2", {}, title),
    h("p", { class: "muted" }, text),
    h("div", { class: "actions" },
      h("button", { class: "btn text", onclick: () => close(false) }, "Cancel"),
      h("button", { class: `btn text ${danger ? "danger" : ""}`, onclick: () => close(true) }, action)),
  ])) === true;
}

/** [name] if it can be one file name inside a folder, else null. */
export function safeName(name) {
  const n = (name ?? "").trim();
  return n && n !== "." && n !== ".." && !n.includes("/") && !n.includes("\0") ? n : null;
}

/** Asks for a file or folder name; resolves with a safe name or null. */
export function nameDialog(title, initial) {
  return modal("", (close) => {
    const input = h("input", { type: "text", value: initial, "aria-label": "Name", autocapitalize: "off", autocorrect: "off", spellcheck: "false" });
    const ok = h("button", { class: "btn text", onclick: () => close(safeName(input.value)) }, "OK");
    const check = () => {
      ok.disabled = !safeName(input.value);
      input.classList.toggle("invalid", input.value !== "" && ok.disabled);
    };
    input.addEventListener("input", check);
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !ok.disabled) close(safeName(input.value));
    });
    check();
    setTimeout(() => input.focus(), 0);
    return [h("h2", {}, title), input, h("div", { class: "actions" }, h("button", { class: "btn text", onclick: () => close(null) }, "Cancel"), ok)];
  }).then((v) => v ?? null);
}

/** An action sheet: [{label, danger, run}]; runs the chosen one. */
export function actionSheet(title, actions) {
  return modal("sheet", (close) => [
    h("h2", {}, title),
    actions.map((a) => h("button", { class: `row ${a.danger ? "danger-text" : ""}`, onclick: () => close(a) }, a.label)),
  ]).then((a) => a?.run());
}
