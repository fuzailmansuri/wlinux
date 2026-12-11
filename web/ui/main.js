// Entry point: cross-origin isolation via the service worker, then the screens
// and the kernel worker.
import { app, emit, reloadApps, show, started } from "./app.js";
import { h } from "./dom.js";
import { Kernel } from "./kernel.js";
import * as display from "./display.js";
import * as files from "./files.js";
import * as home from "./home.js";
import * as settings from "./settings.js";
import * as sideload from "./sideload.js";

const RELOADED = "wlinux-reloaded";

/** SharedArrayBuffer needs crossOriginIsolated. web/sw.js adds COOP/COEP (and caches
 *  for offline use) only for pages it controls, so the first visit reloads once. */
async function isolate() {
  const sw = navigator.serviceWorker;
  let registered = false;
  if (sw) {
    try {
      await sw.register("sw.js");
      // A worker that fails to install never gets ready: do not wait for it forever.
      await Promise.race([sw.ready, new Promise((_, reject) => setTimeout(() => reject(new Error("timeout")), 3000))]);
      registered = true;
    } catch (e) {
      console.warn("service worker:", e);
    }
  }
  const reload = !crossOriginIsolated || (registered && !sw.controller);
  // At most one automatic reload per page load, so a browser that cannot isolate never loops.
  if (reload && !sessionStorage.getItem(RELOADED)) {
    sessionStorage.setItem(RELOADED, "1");
    location.reload();
    return new Promise(() => {});
  }
  sessionStorage.removeItem(RELOADED);
  if (!crossOriginIsolated) throw new Error("this browser cannot isolate the page (SharedArrayBuffer is unavailable)");
}

/** Keeps #app inside the visual viewport, so screens end above the iOS soft keyboard. */
function trackViewport() {
  const vv = window.visualViewport;
  if (!vv) return;
  const update = () => {
    const style = document.documentElement.style;
    style.setProperty("--vv-height", `${vv.height}px`);
    style.setProperty("--vv-top", `${vv.offsetTop}px`);
    document.body.classList.toggle("keyboard", window.innerHeight - vv.height > 120);
  };
  vv.addEventListener("resize", update);
  vv.addEventListener("scroll", update);
  update();
}

function onEvent(msg) {
  if (msg.event === "frame") display.frame(msg);
  else if (msg.event === "shell") display.shellEvent(msg.name);
  else if (msg.event === "fatal") fatal(msg.message);
  else if (msg.event === "failed" && app.status !== "failed") started(new Error(msg.message));
}

/** The display trapped and the kernel stopped (docs/WEB.md): only a reload helps. */
function fatal(message) {
  if (app.status !== "failed") started(new Error(message));
  document.body.append(h("div", { class: "fatal", role: "alertdialog", "aria-label": "wlinux stopped" },
    h("h2", {}, "wlinux stopped"),
    h("p", { class: "muted" }, String(message)),
    h("button", { class: "btn", onclick: () => location.reload() }, "Reload")));
}

/** Bundled apps: the manifests shipped in rootfs/ (rootfs/index.json). */
async function loadBundled() {
  try {
    const index = await (await fetch("rootfs/index.json")).json();
    for (const f of index) {
      const m = /^etc\/apps\/([a-z0-9-]+)\.toml$/.exec(f.path);
      if (m) app.bundled.add(m[1]);
    }
  } catch {
    app.bundled = { has: () => true }; // unknown: offer no Uninstall at all
  }
}

/** iOS can kill a home-screen app without warning: store pending writes whenever
 *  the page is hidden, and ask the browser not to evict the stored files. */
function keepWrites() {
  const flush = () => app.kernel?.call("flush").catch(() => {});
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") flush();
  });
  window.addEventListener("pagehide", flush);
  navigator.storage?.persist?.().catch(() => {});
}

async function start() {
  trackViewport();
  keepWrites();
  for (const screen of [home, display, settings, files, sideload]) screen.mount();
  show("home");
  try {
    await isolate();
    app.kernel = new Kernel("kernel/kernel.js", onEvent);
    const size = display.measure();
    Object.assign(display.surfaceSize, size);
    await Promise.all([app.kernel.call("init", size), loadBundled()]);
    started();
    display.resized(); // the layout may have changed during init
    await reloadApps();
  } catch (e) {
    console.error(e);
    if (app.status !== "failed") started(e);
  }
  emit("change");
}

// Debugging and tests: the kernel's ops from the console (await wlinux.call("listWindows")).
globalThis.wlinux = { call: (op, args) => app.kernel.call(op, args) };

start();
