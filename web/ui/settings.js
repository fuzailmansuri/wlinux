// Settings: desktop mode, installed apps (Install a package, Uninstall for
// sideloaded ones), About and licences. As SettingsScreen.kt.
import { confirmDialog, h, iconButton, toast, topBar } from "./dom.js";
import { app, call, emit, on, reloadApps, show, title } from "./app.js";

const VERSION = "0.1.0";
let root;
let page = "main"; // "main" | "licences"
let licences = null;

export function mount() {
  root = document.getElementById("settings");
  app.screens.settings = {
    el: root,
    enter: () => {
      page = "main";
      render();
    },
  };
  on("change", () => app.current === "settings" && page === "main" && render());
}

function render() {
  if (page === "licences") return renderLicences();
  // No `accept`: iOS knows no type for .wasm and may grey such files out. The kernel checks the package.
  const picker = h("input", { type: "file", hidden: true });
  picker.addEventListener("change", () => picker.files[0] && show("sideload", picker.files[0]));
  root.replaceChildren(
    topBar("Settings", () => show("home")),
    h("div", { class: "scroll" },
      h("h2", { class: "section-header" }, "Display"),
      h("button", { class: "row", role: "switch", "aria-checked": String(app.desktop), onclick: toggleDesktop },
        h("div", { class: "body" },
          h("div", {}, "Desktop mode"),
          h("div", { class: "muted small" }, "Floating windows and a taskbar. Apps keep running when you switch.")),
        h("span", { class: "switch", "aria-hidden": "true" })),
      h("h2", { class: "section-header" }, "Apps"),
      actionRow("Install a package", "Choose a .wasm file", () => picker.click()),
      picker,
      app.apps.map(appRow),
      h("h2", { class: "section-header" }, "About"),
      actionRow("wlinux", `Version ${VERSION}`),
      actionRow("Licences", "Third-party notices", () => {
        page = "licences";
        render();
      })));
}

async function toggleDesktop() {
  const on = !app.desktop;
  try {
    await call("setDesktopMode", { desktop: on });
    app.desktop = on;
  } catch (e) {
    toast(`Could not switch: ${e.message}`);
  }
  emit("change");
}

function actionRow(name, subtitle, onclick) {
  return h(onclick ? "button" : "div", { class: "row", onclick },
    h("div", { class: "body" }, h("div", {}, name), h("div", { class: "muted small" }, subtitle)));
}

/** "Can use: /home/user (read-write), windows" */
export function grantsSummary(g = {}) {
  const parts = (g.fs ?? []).map((f) => `${f.path} (${f.mode === "rw" ? "read-write" : "read-only"})`);
  if (g.gfx) parts.push("windows");
  if (g.proc) parts.push("start programs");
  if (g.system) parts.push("system");
  return parts.join(", ") || "no permissions";
}

function appRow(a) {
  const t = title(a);
  return h("div", { class: "row", "data-app": a.name },
    h("div", { class: "body" },
      h("div", {}, t),
      h("div", { class: "muted small" }, [a.name, a.version, a.kind].filter(Boolean).join(" · ")),
      h("div", { class: "muted small" }, `Can use: ${grantsSummary(a.grants)}`)),
    // Apps shipped in rootfs/ (the terminal needs sh and coreutils) cannot be uninstalled.
    !app.bundled.has(a.name) && iconButton("delete", `Uninstall ${t}`, () => uninstall(a), "danger"));
}

async function uninstall(a) {
  const t = title(a);
  if (!(await confirmDialog(`Uninstall ${t}?`, "Its program and settings entry are removed. Your files in the home folder stay.", "Uninstall"))) return;
  let ok = false;
  try {
    ok = !!(await call("uninstall", { app: a.name }));
  } catch {}
  toast(ok ? `${t} uninstalled` : `Could not uninstall ${t}`);
  await reloadApps().catch(() => {});
}

async function renderLicences() {
  root.replaceChildren(topBar("Licences", () => {
    page = "main";
    render();
  }), h("div", { class: "scroll" }, h("pre", { class: "lines" }, licences ?? "")));
  if (licences === null) {
    try {
      const r = await fetch("licenses.txt");
      if (!r.ok) throw new Error();
      licences = await r.text();
    } catch {
      licences = "The licence notices are missing from this build.";
    }
    if (page === "licences" && app.current === "settings") renderLicences();
  }
}
