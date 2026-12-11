// Shared state of the shell UI and navigation between its screens.
import { h, icon } from "./dom.js";

export const TERMINAL = "@terminal";
export const FILES = "@files";
export const SETTINGS = "@settings";
export const HOME_DIR = "/home/user";

/** Built-in tiles (ids start with "@"), as on Android. */
export const builtinTiles = [
  { id: TERMINAL, title: "Terminal", builtin: "terminal" },
  { id: FILES, title: "Files", builtin: "folder" },
  { id: SETTINGS, title: "Settings", builtin: "settings" },
];

export const app = {
  /** @type {import("./kernel.js").Kernel | null} */
  kernel: null,
  /** "starting" | "ready" | "failed" */
  status: "starting",
  error: "",
  /** Manifests from listApps, sorted by title. */
  apps: [],
  /** Names of the apps shipped in rootfs/ (never uninstallable). */
  bundled: new Set(),
  desktop: false,
  pinned: new Set(loadPinned()),
  /** name -> {el, enter(arg), leave()} */
  screens: {},
  current: "",
  previous: "home",
};

const listeners = new Map();
/** Events: "change" (state above changed), "windows" (window list changed). */
export function on(name, fn) {
  if (!listeners.has(name)) listeners.set(name, new Set());
  listeners.get(name).add(fn);
}
export function emit(name) {
  for (const fn of listeners.get(name) ?? []) fn();
}

let readyResolve, readyReject;
const ready = new Promise((res, rej) => {
  readyResolve = res;
  readyReject = rej;
});
ready.catch(() => {});

export function started(error) {
  if (error) {
    app.status = "failed";
    app.error = error.message ?? String(error);
    readyReject(error);
  } else {
    app.status = "ready";
    readyResolve();
  }
  document.documentElement.dataset.status = app.status;
  emit("change");
}

/** An op, sent once the kernel has finished init. */
export async function call(op, args, transfer) {
  await ready;
  return app.kernel.call(op, args, transfer);
}

/** Input ops: fire and forget, dropped until the kernel is ready. */
export function send(op, args) {
  if (app.status === "ready") app.kernel.call(op, args).catch(() => {});
}

export function show(name, arg) {
  if (app.current === name && arg === undefined) return;
  const from = app.screens[app.current];
  if (from && app.current !== name) {
    from.el.classList.remove("active");
    from.leave?.();
    app.previous = app.current;
  }
  app.current = name;
  const to = app.screens[name];
  to.el.classList.add("active");
  to.enter?.(arg);
}

export async function reloadApps() {
  const [apps, desktop] = await Promise.all([call("listApps"), call("isDesktopMode")]);
  app.apps = (Array.isArray(apps) ? apps : [])
    .filter((a) => a && a.name)
    .sort((a, b) => title(a).toLowerCase().localeCompare(title(b).toLowerCase()));
  app.desktop = !!desktop;
  emit("change");
}

export const title = (a) => (a.title && a.title.trim()) || a.name;

/** Launcher tiles of the installed apps (launcher = true only). */
export function appTiles() {
  return app.apps.filter((a) => a.launcher).map((a) => ({ id: a.name, title: title(a), src: iconUrl(a) }));
}

/** The icon of an app in the static rootfs. The name comes from a (possibly
 *  sideloaded) manifest, so it may not leave usr/share/icons. */
function iconUrl(a) {
  const name = a.icon;
  if (!name || typeof name !== "string" || name.includes("/") || name.includes("\\") || name.startsWith(".")) return null;
  return `rootfs/usr/share/icons/${encodeURIComponent(name)}`;
}

export function openTile(tile) {
  if (tile.id === FILES) show("files");
  else if (tile.id === SETTINGS) show("settings");
  else show("display", tile.id === TERMINAL ? { terminal: true } : { app: tile.id });
}

function loadPinned() {
  try {
    const p = JSON.parse(localStorage.getItem("pinned"));
    if (Array.isArray(p)) return p;
  } catch {}
  return [TERMINAL, FILES, SETTINGS];
}

export function togglePin(tile) {
  if (app.pinned.has(tile.id)) app.pinned.delete(tile.id);
  else app.pinned.add(tile.id);
  localStorage.setItem("pinned", JSON.stringify([...app.pinned]));
  emit("change");
  return app.pinned.has(tile.id);
}

export const windowTitle = (w) => (w.title && w.title.trim()) || `Window ${w.id}`;

export async function listWindows() {
  try {
    const ws = await call("listWindows");
    return Array.isArray(ws) ? ws : [];
  } catch {
    return [];
  }
}

// ---------------------------------------------------------------- tiles

/** An app icon, a built-in icon, or the title's first letter. Decorative. */
export function tileIcon(tile, size = 56, highlighted = false) {
  const box = h("div", { class: `tile-icon${highlighted ? " highlighted" : ""}`, style: `--size:${size}px`, "aria-hidden": "true" });
  const letter = () => box.replaceChildren((tile.title || "?").slice(0, 1).toUpperCase());
  if (tile.src) {
    const img = h("img", { src: tile.src, alt: "", draggable: "false" });
    img.onerror = letter;
    box.append(img);
  } else if (tile.builtin) box.append(icon(tile.builtin));
  else letter();
  return box;
}

/** Icon and label; tap opens, long-press or right-click (if given) pins or unpins. */
export function tileButton(tile, onOpen, onLongPress) {
  let timer = 0;
  let longPressed = false;
  const el = h("button", {
    class: "tile",
    "data-tile": tile.id,
    onclick: () => {
      if (!longPressed) onOpen(tile);
      longPressed = false;
    },
  }, tileIcon(tile), h("span", { class: "label" }, tile.title));
  if (onLongPress) {
    const cancel = () => clearTimeout(timer);
    el.addEventListener("pointerdown", () => {
      longPressed = false;
      timer = setTimeout(() => {
        longPressed = true;
        onLongPress(tile);
      }, 500);
    });
    el.addEventListener("pointerup", cancel);
    el.addEventListener("pointerleave", cancel);
    el.addEventListener("pointercancel", cancel);
    el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      if (!longPressed) onLongPress(tile);
      longPressed = false;
    });
  }
  return el;
}

/** The app grid with a search field (home drawer and the desktop-mode overlay). */
export function appGrid(tiles, onOpen, onLongPress) {
  const grid = h("div", { class: "grid" });
  const input = h("input", { type: "search", placeholder: "Search apps", "aria-label": "Search apps", autocapitalize: "off", autocorrect: "off", spellcheck: "false" });
  const fill = () => {
    const q = input.value.trim().toLowerCase();
    const shown = tiles.filter((t) => !q || t.title.toLowerCase().includes(q) || t.id.toLowerCase().includes(q));
    grid.replaceChildren(...(shown.length ? shown.map((t) => tileButton(t, onOpen, onLongPress)) : [h("div", { class: "empty" }, "No apps found")]));
  };
  input.addEventListener("input", fill);
  fill();
  return [h("div", { class: "search" }, input), grid];
}
