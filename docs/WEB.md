# wlinux on the web (phase 4): contracts

Goal: the same userland `.wasm` apps, the same three ABIs (`abi/*.h`) and
the same display server as the APK, running in a browser and installable
on an iPhone from Safari (Add to Home Screen). It is a static site: no
server code.

Read first: PLAN.md, docs/ARCHITECTURE.md (manifests, grant rules, Look,
JNI surface), `abi/*.h`, `crates/api/src/lib.rs`, docs/TEAM.md (team rules;
they apply here too).

## Targets

- iOS Safari 16.4+ (the user's iPhone), current Chrome, Firefox.
- Requires `crossOriginIsolated` (SharedArrayBuffer). `web/sw.js` adds
  `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp` to every response it serves,
  so any static host works (first visit reloads once when the worker takes control).
- Plain ES modules and module workers: **no bundler, no npm runtime
  dependencies, no TypeScript build**. JSDoc types are welcome. Node and
  Playwright are for tests only (`web/tests/node_modules`, gitignored).

## Threads

```
main thread (W3)          kernel worker (W1)                    guest workers (W1)
 DOM shell UI     <--->    kernel.js: VFS, processes, pipes,  <--->  guest.js: one per process,
 <canvas> + input  msgs    ttys, WASI p1 + lnx_* service,      SAB    runs the app's .wasm with
                           display.js + display.wasm (W2)     +Atomics  WASI p1 + lnx_* imports
```

- Guest workers block in `Atomics.wait` on a per-process SharedArrayBuffer
  channel; the kernel worker never blocks (it answers when it can: a read on
  an empty pipe is answered when data arrives). Channel layout and syscall
  marshalling are W1-internal.
- Kill: flag in the channel, checked at every syscall; a guest that makes no
  syscalls for 1 s after a kill is ended with `worker.terminate()`.
- Guest semantics are those of wlx-core (docs/ARCHITECTURE.md "Runtime"):
  same grant rules 1–4 (there is no `lnx_net` and the `net` grant is ignored:
  `ssh` is left out of the rootfs, and a package that needs it is refused), preopens, PWD, cooked/raw tty, ^C to the foreground
  tree, exit status 128+sig, the same limits where practical.

## Files and owners

| Path | Owner |
| --- | --- |
| `docs/WEB.md`, PLAN.md | Head |
| `web/kernel/` (kernel worker, guest worker, VFS, persistence) | W1 |
| `web/display/` (Rust cdylib crate in its own cargo workspace, `display.js`), `third_party/` | W2 |
| `crates/display/` changes needed for wasm (cfg only, with tests) | W2 |
| `web/index.html`, `web/app.css`, `web/ui/`, `web/sw.js`, `web/manifest.webmanifest`, `web/icons/`, `web/tests/`, `scripts/web` | W3 |

`web/rootfs/` and `web/display/display.wasm` are build outputs of
`scripts/web build` (gitignored).

## Main thread <-> kernel worker (W3 calls, W1 implements)

`new Worker("kernel/kernel.js", {type: "module"})`. Requests are
`{id, op, args}`, answered by `{id, result}` or `{id, error}`. The ops are
the JNI surface of docs/ARCHITECTURE.md, same names, with the JNI's JSON
results as plain structured-clone values (not JSON strings):

- `init {width, height, dpi}`: loads the rootfs (see below), restores
  /home/user and sideloaded apps from IndexedDB, then answers.
- `resize {width, height, dpi}`.
- `setDesktopMode {desktop}`, `isDesktopMode`.
- `touch {action, pointer, x, y}`, `mouse {action, button, x, y}`, `scroll {dx, dy, x, y}`.
- `key {code, down, mods}`: `code` is `KeyboardEvent.code`; mods use the
  LNX_MOD_* bits. `text {text}`: committed text (soft keyboard, IME, paste).
  The key/text rule is the InputEvent rule in crates/api.
- `listWindows`, `focusWindow {id}`, `closeWindow {id}`.
- `listApps`, `launch {app}`, `openTerminal`, `listProcesses`, `kill {pid}`.
  `launch` and `openTerminal` answer a number, -errno when below 0 (`launch`
  gives the pid; the process is named after the app). `listProcesses` →
  `[{pid, ppid, name, state: "running"|"zombie"}]`.
- `inspectPackage {bytes}`, `installPackage {bytes, manifestJson}`, `uninstall {app}`.
- Files page: `fsList {path}`, `fsRead {path}` (bytes), `fsWrite {path, bytes}`,
  `fsMkdir {path}`, `fsRename {from, to}`, `fsDelete {path}`. Paths must be inside /home/user.
  `fsList` → `[{name, dir, link, size, mtime}]`, `mtime` in ms since the epoch.
- `flush`: answers `null` once every change so far is committed to IndexedDB,
  or `{error}` if a write failed (for example, storage is full)
  (guest writes are saved 50 ms after they happen). The UI calls it on
  `visibilitychange` to hidden and on `pagehide`, because iOS can kill a
  home-screen app without further warning.

Tests only: `kernel.js?trace=tty` also pushes `{event: "tty", id, bytes}` with
each terminal's output and `{event: "tty", id, hangup: true}`.

Pushed by the kernel worker without a request:
- `{event: "frame", width, height, pixels}`: RGBA, `pixels` an ArrayBuffer
  (transferred). At most one frame in flight: the kernel sends the next only
  after the main thread posts `{op: "frameDone"}`. The kernel only sends when
  something changed.
- `{event: "shell", name}`: `open_launcher`, `windows_changed`, `show_keyboard`.
- `{event: "fatal", message}`: the display trapped (see below). The kernel
  stops; the UI covers the screen with the message and a Reload button.

The main thread chooses the surface: canvas CSS size × `min(devicePixelRatio, 2)`,
`dpi = 160 × that scale`.

## Kernel worker <-> display (W1 calls, W2 implements)

`web/display/display.js` exports `async function loadDisplay(url)` returning a
`Display` whose methods never block. Pass
`new URL("../display/display.wasm", import.meta.url)` as `url`.

- `setSurface(width, height, dpi)`, `setMode("phone"|"desktop")`, `mode()`.
- `input(ev)`: `ev` is one of `{type:"key", code (KeyboardEvent.code), down, mods}`,
  `{type:"text", text}`, `{type:"touch", action, pointer, x, y}`,
  `{type:"mouse", action, button, x, y}`, `{type:"scroll", dx, dy, x, y}`.
  `action` is the JNI integer: touch 0 down, 1 move, 2 up; mouse 0 move, 1 down, 2 up.
  The KeyboardEvent.code → evdev mapping lives here.
- `render(force)` → `{width, height, pixels: Uint8Array}` (a copy) or `null` if nothing changed.
  There is no `wait_dirty` on the web: the kernel calls `render(false)` on a
  timer (the clock, new terminal output); it is cheap when nothing changed.
- Guest windows (the lnx_gfx host side; same rules as `WindowHost`):
  `createWindow(owner, title, w, h, flags)` → id or -errno, `destroyWindow(owner, id)`,
  `setTitle(owner, id, title)` (titles cut to 1024 UTF-16 units), `windowSize(owner, id)` → `[w, h]` or -errno,
  `present(owner, id, bytes, w, h, stride)` → 0 or -errno (`-EINVAL` past the
  per-owner budget of 4096² pixels, or once all guests' frames together pass
  4 × 4096²: they share display.wasm's memory, which never shrinks),
  `pollEvent(owner)` → `Uint8Array(32)` (lnx_event_t) or `null`,
  `processExited(owner)`, `displayInfo()` → `{width, height, dpi, mode}` where
  `mode` is the LNX_MODE_* number (0 phone, 1 desktop), ready for `lnx_display_info`.
- Terminals: `createTerminal(title)` → window id; `terminalSize(id)` → `[cols, rows]`;
  `termOutput(id, bytes)`, `termHangup(id)`.
- Queues the kernel drains after every call into the display (not only
  `input`/`render`: `createTerminal` queues the first size, `termOutput` can
  queue replies as tty input, `setSurface`/`setMode` queue resizes, window
  calls queue wakes):
  `takeTtyInput()` → `[{id, bytes}]` (typed into terminal `id`, already encoded),
  `takeTtyResize()` → `[{id, cols, rows}]`, `takeTtyClose()` → `[id]`,
  `takeKills()` → `[{pid, sig}]` (from closing an app window twice),
  `takeShellEvents()` → `["open_launcher" | "windows_changed" | "show_keyboard"]`,
  `takeWakes()` → `[owner]` (a guest blocked in `poll_event` should re-poll;
  it may over-report, so a re-poll can find nothing).
- `windows()` → `[{id, owner, title, focused}]`, `focus(id)`, `close(id)`.

The wasm is built from `crates/display` (one display server for both
platforms) for `wasm32-wasip1` as a reactor; `display.js` supplies the few WASI
imports it needs (clock, random, stderr to `console`).

A trap in display.wasm (a `WebAssembly.RuntimeError` from any `Display`
method) is fatal: on one thread a lock held at the trap stays held, so every
later call would trap too. The kernel does not retry or reload it; it posts
`{event: "fatal", message}` and stops answering ops.

## Kernel limits on the web

The same guarantees as crates/core (docs/ARCHITECTURE.md), with these limits
on what a guest may hand the kernel:
- A module has at most one memory, 32-bit and unshared, with no custom page
  size and not imported; its maximum is set to 512 MiB. At most one table,
  not imported, 32-bit and with no initializer, at most 1M entries.
  Modules outside these rules are refused.
- At most 1024 iovecs per read or write (`IOV_MAX`) and 4096 poll
  subscriptions, otherwise EINVAL.
- Symlinks with absolute targets cannot be made (EPERM, as cap-std).
- A hard link needs both directories writable, as wasmtime's `link_at`.
- A package named after a built-in app (one listed in `etc/apps/` of the
  rootfs) is refused by `installPackage`.

Build handshake: `scripts/web build` writes `web/kernel/build.js`
(`export const BUILD`, a hash of the kernel and display files). The kernel
sends its BUILD in each guest's start message; a guest worker loaded from a
newer deploy answers `{t: "stale"}` and stops, and the kernel posts
`{event: "fatal", message: "wlinux was updated. Reload to use the new version."}`.

## Root filesystem on the web

`scripts/web build` lays out `web/rootfs/` like the APK's assets
(`bin/<app>.wasm`, `etc/apps/<app>.toml`, `etc/profile`, `etc/motd`,
`usr/share/icons/<app>.png`) plus `web/rootfs/index.json` listing every file
with its size and sha256 (`[{"path": "bin/sh.wasm", "size": n, "sha256": "hex"}]`,
paths relative to `rootfs/`). The kernel fetches them at `init` (the service
worker caches them for offline use). /home/user and sideloaded apps persist
in IndexedDB; /tmp is in memory only.

## Checks (phase 4 is done when)

Run them with:
- `scripts/web build`
- `scripts/build node --test 'web/kernel/test/*.test.mjs'`
  - Use this glob form: Node 24 rejects a directory.
  - `kernel.test.mjs` needs `t.wasm` from `scripts/build cargo test -p wlx-core`.
- `scripts/build node web/display/test.mjs`
- `scripts/web test`

Headless Chromium (Playwright) against `scripts/web serve`:
the page is crossOriginIsolated, `listApps` and Settings show the six apps
(All apps adds Terminal, Files and Settings, as on the APK), a terminal
runs `ls /bin | wc -l` (100) and `echo hi > f; cat f`, a file written in
/home/user survives a reload, Brookbend opens and a tap changes its move
count, desktop mode keeps the game's state, and a sideloaded `.wasm` shows its
permission prompt and installs. Then the head checks the PWA on the user's
iPhone once the user has chosen where to host it.
