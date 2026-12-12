// The Linux display: the canvas the compositor's frames are drawn on, its
// input (pointer, wheel, keyboard, soft-keyboard text), the extra-keys row
// and the desktop-mode app grid. As DisplayActivity.kt and DisplaySurface.kt.
import { h, icon, toast } from "./dom.js";
import { app, appGrid, appTiles, builtinTiles, call, emit, listWindows, send, show, TERMINAL } from "./app.js";

const SHIFT = 1, CTRL = 2, ALT = 4, META = 8; // LNX_MOD_*

let root, surface, canvas, ctx, sink, overlay = null;
let ctrlLatch, altLatch;
/** The last frame drawn: repainted when the page is shown again. */
let lastFrame = null;
/** The surface size last sent to the kernel, in device pixels. */
export const surfaceSize = { width: 0, height: 0, dpi: 160 };
/** Whether a window was seen since the screen opened: until then an empty
 *  window list just means the app is still starting. */
let sawWindows = false;
const sticky = { ctrl: false, alt: false };
/** Browser pointerId -> the small touch pointer id the kernel gets (lowest free). */
const touches = new Map();

export function mount() {
  root = document.getElementById("display");
  canvas = h("canvas", { "aria-label": "Linux display", role: "img" });
  ctx = canvas.getContext("2d");
  sink = h("textarea", {
    class: "text-sink",
    "aria-label": "Keyboard input",
    autocapitalize: "off",
    autocomplete: "off",
    autocorrect: "off",
    spellcheck: "false",
    enterkeyhint: "enter",
    tabindex: "-1",
  });
  surface = h("div", { class: "surface" },
    canvas,
    h("div", { class: "fabs" },
      h("button", { class: "fab", "aria-label": "Home", title: "Home", onclick: () => show("home") }, icon("home")),
      h("button", { class: "fab", "aria-label": "Show keyboard", title: "Show keyboard", onclick: () => setKeyboard(true) }, icon("keyboard"))),
    sink);
  root.append(surface, extraKeys());
  app.screens.display = { el: root, enter, leave };

  new ResizeObserver(resized).observe(surface);
  // iOS may drop a hidden page's canvas contents, and the kernel sends frames only on change.
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible" && lastFrame && canvas.width === lastFrame.width && canvas.height === lastFrame.height) {
      ctx.putImageData(lastFrame, 0, 0);
    }
  });
  canvasInput();
  keyboardInput();
}

/** Device pixels per CSS pixel: devicePixelRatio, at most 2 (docs/WEB.md). */
const scale = () => Math.min(window.devicePixelRatio || 1, 2);

/** The surface for the current layout (also used for init, before the screen is shown). */
export function measure() {
  const s = scale();
  return {
    width: Math.max(1, Math.round(surface.clientWidth * s)),
    height: Math.max(1, Math.round(surface.clientHeight * s)),
    dpi: Math.round(160 * s),
  };
}

/** Sends the surface size if it changed (also called once init has finished). */
export function resized() {
  if (surface.clientWidth === 0 || surface.clientHeight === 0) return;
  const m = measure();
  if (m.width === surfaceSize.width && m.height === surfaceSize.height && m.dpi === surfaceSize.dpi) return;
  Object.assign(surfaceSize, m);
  send("resize", m);
}

/** {event: "frame"}: draw it, then let the kernel send the next one. */
export function frame({ width, height, pixels }) {
  try {
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    lastFrame = new ImageData(new Uint8ClampedArray(pixels), width, height);
    ctx.putImageData(lastFrame, 0, 0);
  } finally {
    app.kernel.post({ op: "frameDone" });
  }
}

/** {event: "shell"} */
export function shellEvent(name) {
  if (name === "open_launcher") openOverlay();
  else if (name === "show_keyboard" && app.current === "display") setKeyboard(true);
  else if (name === "windows_changed") {
    emit("windows");
    windowsChanged();
  }
}

/** Phone mode: home once the last window has closed. */
async function windowsChanged() {
  const ws = await listWindows();
  if (ws.length) sawWindows = true;
  else if (sawWindows && !app.desktop && app.current === "display") show("home");
}

async function enter(arg) {
  root.classList.toggle("desktop", app.desktop);
  closeOverlay();
  if (!arg) return;
  sawWindows = false;
  const name = arg.app ?? (arg.terminal ? "a terminal" : "the window");
  let result;
  try {
    if (arg.terminal) result = await call("openTerminal");
    else if (arg.app) result = await call("launch", { app: arg.app });
    else result = (await call("focusWindow", { id: arg.window }), 0);
  } catch (e) {
    console.warn("start failed:", e);
    result = -1;
  }
  if ((await listWindows()).length) sawWindows = true;
  if (typeof result === "number" && result < 0) {
    toast(`Could not start ${name} (error ${-result})`);
    if (!sawWindows && !app.desktop && app.current === "display") show("home");
  }
}

function leave() {
  setKeyboard(false);
  closeOverlay();
}

// ---------------------------------------------------------------- pointer input

/** Event position in surface pixels. */
function at(e) {
  const r = canvas.getBoundingClientRect();
  return [(e.clientX - r.left) * (surfaceSize.width / r.width), (e.clientY - r.top) * (surfaceSize.height / r.height)];
}

const BUTTON = { 0: 1, 1: 2, 2: 3 }; // DOM button -> 1 left, 2 middle, 3 right

function touchId(pointerId) {
  if (!touches.has(pointerId)) {
    const used = new Set(touches.values());
    let id = 0;
    while (used.has(id)) id++;
    touches.set(pointerId, id);
  }
  return touches.get(pointerId);
}

function canvasInput() {
  canvas.addEventListener("pointerdown", (e) => {
    // No focus change: the text sink keeps the soft keyboard up.
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    const [x, y] = at(e);
    if (e.pointerType === "mouse") send("mouse", { action: 1, button: BUTTON[e.button] ?? 1, x, y });
    else send("touch", { action: 0, pointer: touchId(e.pointerId), x, y });
  });
  canvas.addEventListener("pointermove", (e) => {
    const [x, y] = at(e);
    if (e.pointerType === "mouse") send("mouse", { action: 0, button: 0, x, y });
    else if (touches.has(e.pointerId)) send("touch", { action: 1, pointer: touches.get(e.pointerId), x, y });
  });
  const up = (e) => {
    const [x, y] = at(e);
    if (e.pointerType === "mouse") send("mouse", { action: 2, button: BUTTON[e.button] ?? 1, x, y });
    else if (touches.has(e.pointerId)) {
      send("touch", { action: 2, pointer: touches.get(e.pointerId), x, y });
      touches.delete(e.pointerId);
    }
    // iOS shows the soft keyboard only for a focus() made during a user gesture. A
    // terminal's show_keyboard usually arrives between touch down and up: focus here.
    if (root.classList.contains("keyboard-shown") && document.activeElement !== sink) sink.focus({ preventScroll: true });
  };
  canvas.addEventListener("pointerup", up);
  canvas.addEventListener("pointercancel", up);
  canvas.addEventListener("contextmenu", (e) => e.preventDefault());
  canvas.addEventListener("wheel", (e) => {
    e.preventDefault();
    // Lines or pages to pixels; dy > 0 scrolls down, as LNX_EV_SCROLL.
    const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 400 : 1;
    const [x, y] = at(e);
    send("scroll", { dx: e.deltaX * unit * scale(), dy: e.deltaY * unit * scale(), x, y });
  }, { passive: false });
}

// ---------------------------------------------------------------- keyboard input

/** Named keys whose KeyboardEvent.key equals their code (soft keyboards often leave code empty). */
const NAMED = new Set(["Enter", "Backspace", "Tab", "Escape", "Delete", "Insert", "Home", "End", "PageUp", "PageDown",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"]);
const MODIFIERS = new Set(["ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight", "CapsLock"]);
const PUNCT = { " ": "Space", "-": "Minus", "=": "Equal", "[": "BracketLeft", "]": "BracketRight", "\\": "Backslash",
  ";": "Semicolon", "'": "Quote", ",": "Comma", ".": "Period", "/": "Slash", "`": "Backquote" };

/** The US-layout key code that types `c` (for chords made with the sticky Ctrl/Alt keys). */
function codeFor(c) {
  if (/^[a-z]$/i.test(c)) return `Key${c.toUpperCase()}`;
  if (/^[0-9]$/.test(c)) return `Digit${c}`;
  return PUNCT[c] ?? "";
}

function stickyMods() {
  return (sticky.ctrl ? CTRL : 0) | (sticky.alt ? ALT : 0);
}

function clearSticky() {
  sticky.ctrl = sticky.alt = false;
  ctrlLatch.classList.remove("on");
  altLatch.classList.remove("on");
}

/** A key press and release. */
function tap(code, mods = stickyMods()) {
  send("key", { code, down: true, mods });
  send("key", { code, down: false, mods });
  clearSticky();
}

/** Committed text. With sticky Ctrl/Alt one character becomes a chord (Ctrl+C);
 *  a newline is the Enter key. */
function typeText(text) {
  if (!text) return;
  const mods = stickyMods();
  if (mods && [...text].length === 1 && codeFor(text)) {
    tap(codeFor(text), mods | (/[A-Z]/.test(text) ? SHIFT : 0));
    return;
  }
  clearSticky();
  text.split("\n").forEach((line, i) => {
    if (i > 0) tap("Enter", 0);
    if (line) send("text", { text: line });
  });
}

/** Whether the display takes this key event (not a dialog's or the overlay's text field). */
function ours(e) {
  if (app.current !== "display" || overlay) return false;
  return e.target === sink || !(e.target instanceof Element) || !e.target.closest("input, textarea, dialog");
}

function onKeyDown(e) {
  if (!ours(e) || e.isComposing || e.keyCode === 229 || e.key === "Dead") return; // an IME: text comes from the sink
  let mods = (e.shiftKey ? SHIFT : 0) | (e.ctrlKey ? CTRL : 0) | (e.altKey ? ALT : 0) | (e.metaKey ? META : 0) | stickyMods();
  if (e.getModifierState?.("AltGraph")) mods &= ~(CTRL | ALT); // AltGr types a character
  const printable = [...e.key].length === 1;
  // Cmd+key and Ctrl+Shift+V stay with the browser (copy, paste: pasted text arrives as text).
  if ((mods & META && !(mods & CTRL)) || (e.ctrlKey && e.shiftKey && e.code === "KeyV")) return;
  const code = e.code || (NAMED.has(e.key) ? e.key : printable && mods & (CTRL | ALT) ? codeFor(e.key.toLowerCase()) : "");
  if (code) send("key", { code, down: true, mods });
  // A soft keyboard's chord (empty code) has no keyup onKeyUp could map: release it now.
  if (code && !e.code && !NAMED.has(e.key)) send("key", { code, down: false, mods });
  // The key/text rule (crates/api InputEvent): printable without Ctrl/Alt is text too.
  if (printable && !(mods & (CTRL | ALT))) send("text", { text: e.key });
  e.preventDefault();
  if (!MODIFIERS.has(code)) clearSticky();
}

function onKeyUp(e) {
  if (!ours(e) || e.isComposing || e.keyCode === 229) return;
  const mods = (e.shiftKey ? SHIFT : 0) | (e.ctrlKey ? CTRL : 0) | (e.altKey ? ALT : 0) | (e.metaKey ? META : 0);
  const code = e.code || (NAMED.has(e.key) ? e.key : "");
  if (code) send("key", { code, down: false, mods });
}

/** The sink always holds one space, so a soft keyboard's Backspace has something
 *  to delete: an empty sink is Backspace, anything after the space is text. */
const SENTINEL = " ";

function resetSink() {
  sink.value = SENTINEL;
  sink.setSelectionRange(SENTINEL.length, SENTINEL.length);
}

function flushSink() {
  const v = sink.value;
  if (v === SENTINEL) return;
  if (v.length < SENTINEL.length) tap("Backspace");
  else typeText(v.startsWith(SENTINEL) ? v.slice(SENTINEL.length) : v);
  resetSink();
}

function keyboardInput() {
  window.addEventListener("keydown", onKeyDown);
  window.addEventListener("keyup", onKeyUp);
  window.addEventListener("paste", (e) => {
    if (!ours(e)) return;
    e.preventDefault();
    // CRLF (Windows) or CR (old Mac) line ends: one Enter per line, not Enter plus a stray CR.
    typeText((e.clipboardData?.getData("text/plain") ?? "").replace(/\r\n?/g, "\n"));
  });
  sink.addEventListener("input", (e) => {
    if (!e.isComposing) flushSink();
  });
  sink.addEventListener("compositionend", flushSink);
  sink.addEventListener("focus", resetSink);
  // The user closed the soft keyboard (iOS "Done", or a swipe).
  sink.addEventListener("blur", () => {
    if (document.hasFocus()) root.classList.remove("keyboard-shown");
  });
  resetSink();
}

function setKeyboard(on) {
  root.classList.toggle("keyboard-shown", on);
  if (on) sink.focus({ preventScroll: true });
  else sink.blur();
}

function extraKeys() {
  const key = (label, description, onclick, cls = "") =>
    h("button", { "aria-label": description, title: description, class: cls, onclick }, label);
  const latch = (label, which) => {
    const b = key(label, `${label}, applies to the next key`, () => {
      sticky[which] = !sticky[which];
      b.classList.toggle("on", sticky[which]);
    });
    return b;
  };
  ctrlLatch = latch("Ctrl", "ctrl");
  altLatch = latch("Alt", "alt");
  const row = h("div", { class: "extra-keys", role: "toolbar", "aria-label": "Extra keys" },
    key("Esc", "Escape", () => tap("Escape")),
    key("Tab", "Tab", () => tap("Tab")),
    ctrlLatch,
    altLatch,
    key("←", "Left", () => tap("ArrowLeft")),
    key("↑", "Up", () => tap("ArrowUp")),
    key("↓", "Down", () => tap("ArrowDown")),
    key("→", "Right", () => tap("ArrowRight")),
    key("-", "Minus", () => typeText("-")),
    key("/", "Slash", () => typeText("/")),
    key("|", "Pipe", () => typeText("|")),
    key("~", "Tilde", () => typeText("~")),
    key(icon("keyboard"), "Hide keyboard", () => setKeyboard(false), "hide"));
  // Tapping a key must not move focus away from the sink (that would close the soft keyboard).
  row.addEventListener("pointerdown", (e) => e.preventDefault());
  row.addEventListener("mousedown", (e) => e.preventDefault());
  return row;
}

// ---------------------------------------------------------------- desktop-mode app grid

/** The taskbar's apps button (open_launcher): Terminal and the launcher apps. */
function openOverlay() {
  if (app.current !== "display") return;
  closeOverlay();
  const tiles = [builtinTiles.find((t) => t.id === TERMINAL), ...appTiles()];
  const start = (tile) => {
    closeOverlay();
    enter(tile.id === TERMINAL ? { terminal: true } : { app: tile.id });
  };
  overlay = h("div", { class: "overlay", onclick: (e) => e.target === overlay && closeOverlay() },
    h("div", { class: "overlay-card", role: "dialog", "aria-label": "Apps" },
      h("div", { class: "drawer-head" }, h("h2", {}, "Apps"),
        h("button", { class: "icon-btn", "aria-label": "Close", onclick: closeOverlay }, icon("close"))),
      appGrid(tiles, start)));
  root.append(overlay);
}

function closeOverlay() {
  overlay?.remove();
  overlay = null;
}
