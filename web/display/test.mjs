// Loads display.wasm through display.js and drives it like the kernel worker.
//   (cd web/display && ../../scripts/build cargo build --release --target wasm32-wasip1)
//   scripts/build node web/display/test.mjs
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { loadDisplay } from "./display.js";

// Node's fetch has no file: URLs.
globalThis.fetch = async (url) => new Response(await readFile(fileURLToPath(url)));

// display.js keeps its instance private: catch the memory, to check growth.
let memory;
const instantiate = WebAssembly.instantiate;
WebAssembly.instantiate = async (...args) => {
  const r = await instantiate(...args);
  memory = r.instance.exports.memory;
  return r;
};

// The cargo output (scripts/build puts it in the repository's target/) if
// there is one, so a stale copy cannot pass; else the copy scripts/web makes.
const target = process.env.CARGO_TARGET_DIR ?? fileURLToPath(new URL("../../target", import.meta.url));
const built = pathToFileURL(`${target}/wasm32-wasip1/release/wlx_display_web.wasm`);
const wasm = existsSync(built) ? built : new URL("./display.wasm", import.meta.url);
console.log(`testing ${fileURLToPath(wasm)}`);
const d = await loadDisplay(wasm);

const enc = (s) => new TextEncoder().encode(s);
const dec = (b) => new TextDecoder().decode(b);
const differs = (a, b) => a.length !== b.length || a.some((v, i) => v !== b[i]);
const pixel = (f, x, y) => [...f.pixels.subarray((y * f.width + x) * 4, (y * f.width + x) * 4 + 4)];
const drain = () => ({
  input: d.takeTtyInput().map(({ id, bytes }) => ({ id, text: dec(bytes) })),
  resize: d.takeTtyResize(),
  close: d.takeTtyClose(),
  kills: d.takeKills(),
  shell: d.takeShellEvents(),
  wakes: d.takeWakes(),
});
const events = (owner) => {
  const list = [];
  for (let b; (b = d.pollEvent(owner)); ) {
    assert.equal(b.length, 32);
    const v = new DataView(b.buffer);
    const [kind, window, x, y, key, mods, codepoint, pointer] = [0, 1, 2, 3, 4, 5, 6, 7].map((i) =>
      i === 2 || i === 3 ? v.getInt32(i * 4, true) : v.getUint32(i * 4, true));
    list.push({ kind, window, x, y, key, mods, codepoint, pointer });
  }
  return list;
};
const EV = { KEY_DOWN: 1, TEXT: 3, POINTER_DOWN: 4, POINTER_UP: 5, RESIZE: 8, CLOSE: 9, FOCUS_IN: 10, FOCUS_OUT: 11 };
const EINVAL = -28, EBADF = -8;
let q;

// ---- an empty display
d.setSurface(800, 600, 160);
assert.deepEqual(d.displayInfo(), { width: 800, height: 600, dpi: 160, mode: 0 });
assert.equal(d.mode(), "phone");
const empty = d.render(true);
assert.equal(empty.width, 800);
assert.equal(empty.height, 600);
assert.equal(empty.pixels.length, 800 * 600 * 4);
assert.deepEqual(pixel(empty, 400, 300), [0x15, 0x17, 0x1c, 0xff], "background colour");
assert.equal(d.render(false), null, "nothing changed");
empty.pixels.fill(0);
assert.deepEqual(pixel(d.render(true), 400, 300), [0x15, 0x17, 0x1c, 0xff], "render returns a copy");
drain();

// A guest's title is cut before it is copied in (wasm memory never shrinks).
const before = memory.buffer.byteLength;
const titled = d.createWindow(9, "t".repeat(16 << 20), 10, 10, 0);
assert.equal(d.setTitle(9, titled, "u".repeat(16 << 20)), 0);
assert.equal(d.windows().find((w) => w.id === titled).title, "u".repeat(256));
assert.ok(memory.buffer.byteLength - before < 1 << 20, "huge titles do not grow display.wasm");
d.processExited(9);
drain();

// ---- a terminal: output shows, typing and replies come out as tty input
const term = d.createTerminal("Terminal");
assert.ok(term > 0);
const [cols, rows] = d.terminalSize(term);
q = drain();
assert.deepEqual(q.resize, [{ id: term, cols, rows }], "attach announces the size");
assert.ok(q.shell.includes("windows_changed"));
const blank = d.render(false);
assert.ok(blank, "a new window redraws");
d.termOutput(term, enc("hello from the web\r\n$ "));
const shown = d.render(false);
assert.ok(shown && differs(blank.pixels, shown.pixels), "terminal output changes pixels");

d.termOutput(term, enc("\x1b[6n"));
assert.deepEqual(drain().input, [{ id: term, text: "\x1b[2;3R" }], "cursor position report");
// Output goes in 64 KiB pieces: a query split across two pieces still parses.
d.termOutput(term, enc("\r\n" + "a".repeat(65536 - 4) + "\x1b[6n"));
assert.equal(drain().input.length, 1, "one reply to a query split across pieces");

d.input({ type: "text", text: "ls\n" });
d.input({ type: "key", code: "KeyC", down: true, mods: 2 });
d.input({ type: "key", code: "KeyC", down: false, mods: 2 });
d.input({ type: "key", code: "ArrowUp", down: true, mods: 0 });
d.input({ type: "key", code: "Unidentified", down: true, mods: 0 });
q = drain();
assert.deepEqual(q.input, [
  { id: term, text: "ls\r" },
  { id: term, text: "\x03" },
  { id: term, text: "\x1b[A" },
]);
assert.deepEqual(q.wakes, [], "no app windows, nobody to wake");

d.setSurface(640, 480, 160);
const [cols2, rows2] = d.terminalSize(term);
assert.ok(cols2 < cols && rows2 < rows);
assert.deepEqual(drain().resize, [{ id: term, cols: cols2, rows: rows2 }]);

// ---- a guest window (owner 7, fixed size: letterboxed)
const win = d.createWindow(7, "Game", 320, 200, 2);
assert.ok(win > 0);
assert.deepEqual(drain().wakes, [7]);
const [ww, wh] = d.windowSize(7, win);
assert.deepEqual([ww, wh], [640, 480 - 24], "phone mode: the screen below the status bar");
let evs = events(7);
assert.deepEqual(evs.map((e) => e.kind), [EV.RESIZE, EV.FOCUS_IN]);
assert.deepEqual([evs[0].window, evs[0].x, evs[0].y], [win, ww, wh]);
assert.equal(d.pollEvent(7), null);

const red = new Uint8Array(320 * 200 * 4);
for (let i = 0; i < red.length; i += 4) red.set([255, 0, 0, 255], i);
assert.equal(d.present(7, win, red, 320, 200, 1280), 0);
const game = d.render(false);
assert.deepEqual(pixel(game, 320, 240), [255, 0, 0, 255], "the frame is shown");
// Rows with padding (stride > width * 4) are packed: no green may show.
const padded = new Uint8Array(1296 * 199 + 1280);
for (let i = 0; i < padded.length; i += 4) padded.set([0, 255, 0, 255], i);
for (let y = 0; y < 200; y++) padded.set(red.subarray(0, 1280), y * 1296);
assert.equal(d.present(7, win, padded, 320, 200, 1296), 0);
const packed = d.render(false);
for (const [x, y] of [[0, 52], [639, 52], [320, 240], [0, 451], [639, 451]]) {
  assert.deepEqual(pixel(packed, x, y), [255, 0, 0, 255], `packed frame at ${x},${y}`);
}
// A huge stride over two rows copies two rows, not the whole buffer.
assert.equal(d.present(7, win, new Uint8Array((1 << 24) + 1280), 320, 2, 1 << 24), 0);
assert.equal(d.present(7, win, red, 320, 200, 1280), 0);
assert.equal(d.present(7, win, red.subarray(0, 100), 320, 200, 1280), EINVAL);
assert.equal(d.present(7, win, red, 320, 200, 100), EINVAL);
assert.equal(d.present(7, win, red, 5000, 1, 20000), EINVAL);
assert.equal(d.present(8, win, red, 320, 200, 1280), EBADF);
assert.equal(d.windowSize(8, win), EBADF);
assert.equal(d.destroyWindow(8, win), EBADF);
assert.equal(d.createWindow(0, "x", 1, 1, 0), EINVAL);
assert.equal(d.setTitle(7, win, "Game 2"), 0);

// Touch (pointer 0 → guest pointer 1) at the centre maps to frame pixels.
d.input({ type: "touch", action: 0, pointer: 0, x: 320, y: 240 });
d.input({ type: "touch", action: 2, pointer: 0, x: 320, y: 240 });
assert.ok(drain().wakes.includes(7));
evs = events(7);
assert.deepEqual(evs.map((e) => [e.kind, e.x, e.y, e.key, e.pointer]), [
  [EV.POINTER_DOWN, 160, 94, 1, 1],
  [EV.POINTER_UP, 160, 94, 1, 1],
]);
d.input({ type: "key", code: "KeyA", down: true, mods: 1 });
d.input({ type: "text", text: "é" });
evs = events(7);
assert.deepEqual(evs.map((e) => [e.kind, e.key, e.mods, e.codepoint]), [
  [EV.KEY_DOWN, 30, 1, 0],
  [EV.TEXT, 0, 0, 0xe9],
]);

// ---- desktop mode: relayout only, the game keeps its window
d.setMode("desktop");
assert.equal(d.mode(), "desktop");
assert.equal(d.displayInfo().mode, 1);
assert.ok(events(7).some((e) => e.kind === EV.RESIZE));
assert.ok(d.render(false));
assert.deepEqual(d.windows(), [
  { id: term, owner: 0, title: "Terminal", focused: false },
  { id: win, owner: 7, title: "Game 2", focused: true },
]);
drain();
d.input({ type: "mouse", action: 1, button: 1, x: 5, y: 475 });
d.input({ type: "mouse", action: 2, button: 1, x: 5, y: 475 });
assert.ok(drain().shell.includes("open_launcher"), "taskbar apps button");

// A tap on the focused terminal asks for the soft keyboard.
d.focus(term);
d.setMode("phone");
assert.deepEqual(events(7).filter((e) => e.kind === EV.FOCUS_OUT).length, 1);
drain();
d.input({ type: "touch", action: 0, pointer: 3, x: 320, y: 240 });
d.input({ type: "touch", action: 2, pointer: 3, x: 320, y: 240 });
assert.ok(drain().shell.includes("show_keyboard"));

// ---- closing: an app gets CLOSE, then is killed; a terminal hangs up
d.close(win);
assert.ok(events(7).some((e) => e.kind === EV.CLOSE));
d.close(win);
assert.deepEqual(drain().kills, [{ pid: 7, sig: 9 }]);
d.processExited(7);
assert.deepEqual(d.windows().map((w) => w.id), [term]);
assert.equal(d.pollEvent(7), null);

d.close(term);
q = drain();
assert.deepEqual(q.close, [term]);
assert.deepEqual(d.windows(), []);
d.termOutput(term, enc("late output is dropped"));
assert.equal(d.terminalSize(term), null);

const t2 = d.createTerminal("Second");
drain();
d.termHangup(t2);
assert.deepEqual(d.windows(), []);
assert.deepEqual(drain().close, [], "a hangup is not a close");

// ---- all guests' frames share display.wasm's memory: a total budget
const huge = new Uint8Array(4096 * 4096 * 4);
const owners = [101, 102, 103, 104, 105];
const ids = owners.map((o) => d.createWindow(o, "big", 4096, 4096, 2));
assert.deepEqual(owners.map((o, i) => d.present(o, ids[i], huge, 4096, 4096, 16384)), [0, 0, 0, 0, EINVAL],
  "at most four of the largest frames in all");
d.processExited(101);
assert.equal(d.present(105, ids[4], huge, 4096, 4096, 16384), 0, "room again once a guest exits");
for (const o of owners) d.processExited(o);
drain();

// ---- a phone-sized surface: time a full redraw of a busy terminal
d.setSurface(1170, 2532, 480);
const t3 = d.createTerminal("Busy");
d.termOutput(t3, enc("x".repeat(4000)));
let t0 = performance.now();
const big = d.render(true);
const ms = performance.now() - t0;
assert.equal(big.pixels.length, 1170 * 2532 * 4);
console.log(`render 1170x2532 with a full terminal: ${ms.toFixed(1)} ms`);

console.log("display.wasm: all checks passed");
