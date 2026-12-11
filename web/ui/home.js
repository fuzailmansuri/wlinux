// Home: indicator bar, clock, pinned apps, All apps; edge handles open the
// launcher bar (left) and the task switcher (right). As HomeScreen.kt.
import { fill, h, icon, iconButton, toast } from "./dom.js";
import {
  app, appGrid, appTiles, builtinTiles, call, emit, listWindows, on, openTile, SETTINGS, show, tileButton, tileIcon,
  togglePin, windowTitle,
} from "./app.js";

let root;
/** "" | "launcher" | "tasks" | "drawer" */
let panel = "";
let windows = [];

const timeFormat = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const dateFormat = new Intl.DateTimeFormat(undefined, { weekday: "long", month: "long", day: "numeric" });

export function mount() {
  root = document.getElementById("home");
  app.screens.home = { el: root, enter: render, leave: () => setPanel("") };
  on("change", () => app.current === "home" && render());
  on("windows", () => app.current === "home" && (panel === "launcher" || panel === "tasks") && loadWindows());
  tick();
}

/** Updates the clocks at every minute. */
function tick() {
  const now = new Date();
  for (const el of root.querySelectorAll("[data-time]")) el.textContent = timeFormat.format(now);
  for (const el of root.querySelectorAll("[data-date]")) el.textContent = dateFormat.format(now);
  setTimeout(tick, 60_000 - (now.getTime() % 60_000));
}

function setPanel(p) {
  panel = p;
  if (p === "launcher" || p === "tasks") loadWindows();
  else render();
}

async function loadWindows() {
  windows = await listWindows();
  render();
}

const open = (tile) => {
  panel = "";
  openTile(tile);
};
const switchTo = (w) => {
  panel = "";
  show("display", { window: w.id });
};
const pin = (tile) => toast(togglePin(tile) ? `${tile.title} pinned` : `${tile.title} unpinned`);

function allTiles() {
  return [...builtinTiles, ...appTiles()];
}

function render() {
  const now = new Date();
  const tiles = allTiles();
  const pinned = tiles.filter((t) => app.pinned.has(t.id));
  const status = app.status === "starting" ? h("div", { class: "status" }, "Starting…")
    : app.status === "failed" ? h("div", { class: "status error" }, `Could not start: ${app.error}`)
    : null;

  fill(root,
    h("div", { class: "indicator" },
      h("span", { class: "brand" }, "wlinux"),
      app.desktop && h("span", { role: "img", "aria-label": "Desktop mode is on", style: "display:flex" }, icon("desktop", "icon desktop-on")),
      h("span", { class: "spacer" }),
      h("span", { "data-time": "" }, timeFormat.format(now)),
      iconButton("tasks", "Running apps", () => setPanel("tasks")),
      iconButton("settings", "Settings", () => open(builtinTiles.find((t) => t.id === SETTINGS)))),
    h("div", { class: "home-main" },
      h("div", { class: "clock", "data-time": "" }, timeFormat.format(now)),
      h("div", { class: "date", "data-date": "" }, dateFormat.format(now)),
      status,
      h("div", { class: "pinned" },
        pinned.length ? pinned.map((t) => tileButton(t, open, pin)) : h("div", { class: "muted" }, "Long-press an app in All apps to pin it here."))),
    h("div", { class: "home-bottom" },
      h("button", { class: "btn tonal", onclick: () => setPanel("drawer") }, icon("apps"), "All apps")),
    edge(true, "Open the launcher bar", () => setPanel("launcher")),
    edge(false, "Open the task switcher", () => setPanel("tasks")),
    panelView(pinned, tiles),
  );
}

/** A visible handle on a screen edge: tap it or swipe inwards from it. */
function edge(left, label, onOpen) {
  let startX = null;
  return h("button", {
    class: `edge ${left ? "left" : "right"}`,
    "aria-label": label,
    onclick: onOpen,
    onpointerdown: (e) => (startX = e.clientX),
    onpointermove: (e) => {
      if (startX === null) return;
      const dx = e.clientX - startX;
      if (left ? dx > 40 : dx < -40) {
        startX = null; // once per swipe
        onOpen();
      }
    },
    onpointerup: () => (startX = null),
    onpointercancel: () => (startX = null),
  });
}

function panelView(pinned, tiles) {
  const close = () => setPanel("");
  if (panel === "drawer") {
    return h("div", { class: "drawer", role: "dialog", "aria-label": "All apps" },
      h("div", { class: "drawer-head" }, h("h2", {}, "All apps"), iconButton("close", "Close", close)),
      appGrid(tiles, open, pin));
  }
  if (panel === "launcher") {
    return [
      h("div", { class: "scrim", onclick: close }),
      h("nav", { class: "panel launcher-bar", "aria-label": "Launcher" },
        barItem({ id: "@all", title: "All apps", builtin: "apps" }, false, () => setPanel("drawer")),
        pinned.map((t) => barItem(t, false, () => open(t))),
        windows.length > 0 && h("hr"),
        windows.map((w) => barItem({ id: `#${w.id}`, title: windowTitle(w) }, w.focused, () => switchTo(w)))),
    ];
  }
  if (panel === "tasks") {
    return [
      h("div", { class: "scrim", onclick: close }),
      h("div", { class: "panel task-switcher", role: "dialog", "aria-label": "Running" },
        h("h2", {}, "Running"),
        windows.length === 0 && h("div", { class: "muted" }, "Nothing is running."),
        windows.map((w) => {
          const t = windowTitle(w);
          return h("div", { class: `task${w.focused ? " focused" : ""}`, "data-window": w.id },
            h("button", { class: "switch-to", "aria-label": `Switch to ${t}`, onclick: () => switchTo(w) },
              tileIcon({ title: t }, 40, w.focused),
              h("div", { class: "body" },
                h("div", {}, t),
                h("div", { class: "muted small" }, w.owner === 0 ? "Terminal" : `process ${w.owner}`))), // terminals have owner 0
            iconButton("close", `Close ${t}`, async () => {
              await call("closeWindow", { id: w.id }).catch(() => {});
              setTimeout(() => emit("windows"), 300); // closing is a request to the app: give it a moment
            }, "danger"));
        })),
    ];
  }
  return null;
}

function barItem(tile, highlighted, onclick) {
  return h("button", { "aria-label": tile.title, title: tile.title, onclick }, tileIcon(tile, 48, highlighted));
}
