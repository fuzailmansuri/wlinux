# wlinux: a Linux experience on Android, sandboxed in WebAssembly

Working name `wlinux`, package id `org.wlinux.app` (placeholders: rename anytime).

## Goal

One APK that installs on any Android 7+ phone or tablet and gives a Linux-like OS:
a shell, coreutils, a file manager, and GUI apps on one shared display, in a
phone mode (fullscreen) and a desktop mode (windows and a taskbar). Every Linux
program is a `.wasm` file run by wasmtime in its own sandbox. It is not a real
kernel (unlike the reference, unkernel); it is a Linux *experience* whose
apps can only touch what their manifest grants.

## Decisions (agreed with the user)

| Topic | Decision |
| --- | --- |
| Architecture | Rust core embedding wasmtime, called from a Kotlin app via JNI. No WebView, no real kernel. |
| Apps | WASI preview1 core modules (`wasm32-wasip1`), all written in Rust. Bundled set + sideloaded `.wasm` with a manifest the user approves. |
| Bundled apps | shell, coreutils (uutils `feat_wasm`), file manager (Android-native), demo GUI apps + original games. |
| Display | ONE built-in display server (compositor in the Rust core) drawing into ONE Android `SurfaceView`. Phone mode = focused window fullscreen; desktop mode = floating resizable windows + taskbar. Switching modes is a relayout only: apps never restart. No Termux:X11/VNC (X11 apps cannot exist as WASI). |
| Shell UI | Android-native, Lomiri-inspired: home screen, app grid, settings, terminal. No Android activity per Linux app. |
| Distribution | One self-contained, release-signed **universal APK** (arm64-v8a + x86_64 + armeabi-v7a): download, install, use. No USB, no Expo/dev client, no Termux, no Play Services, no internet needed. |
| Platforms | The user has an iPhone (APKs can't run there). Phase 1–3: the Android APK with wasmtime. Phase 4: a web version (installable PWA) reusing the same `.wasm` apps, ABI and display server, running on the browser's WebAssembly engine, so it works on iPhone and every other device. |
| Testing | Host unit tests on the laptop. Android: a headless emulator on the laptop (x86_64, 2 cores, 2 GB), run by the head while holding the build lock so no build runs at the same time; screenshots go to the user. In-app Settings > Diagnostics shows and shares the app's logs. |
| Team | Head (orchestrator) + 5 builder agents + 2 reviewer/fixer agents, all Opus. |

Defaults chosen by the head (change if you disagree): minSdk 24, targetSdk 35,
Kotlin + Jetpack Compose, NDK 30, Rust pinned to 1.100.0 (wasmtime 51 needs ≥ 1.97), ABIs arm64-v8a and x86_64 first (Cranelift
JIT), armeabi-v7a later (Pulley interpreter, since Cranelift has no 32-bit ARM).

## Architecture

```
APK
├─ Kotlin app (android/)
│   ├─ Application + foreground Service: owns the core for the whole app lifetime
│   ├─ Launcher (home, app grid), Settings, File manager    Compose screens
│   └─ DisplayActivity: one SurfaceView + keyboard/mouse/touch → core
│           │ JNI (crates/jni)
├─ Rust core
│   ├─ crates/core     engine, processes, pipes, VFS, permissions, host APIs
│   └─ crates/display  compositor, window manager, terminal windows, input routing
└─ assets/rootfs      /bin/*.wasm, /etc, app manifests (extracted on first run)
```

### Runtime (crates/core)

- One wasmtime `Engine`; each process is a `Store` on its own OS thread.
- Guest APIs: WASI preview1 (wasmtime-wasi `p1`) plus three custom import modules,
  specified in `abi/` before any builder starts:
  - `lnx_proc`: spawn (argv, env, cwd, stdio), wait, kill, pipes, getpid, process list.
  - `lnx_tty`: terminal size, raw/cooked mode, foreground process (Ctrl-C target).
  - `lnx_gfx`: window create/destroy/resize, present a pixel buffer from guest
    memory, poll input events.
- Filesystem: a rootfs directory inside the app's private storage (`/bin`
  read-only, `/home/user`, `/tmp`, `/etc`). Each process is given only the
  preopened directories its manifest grants. Paths are never resolved outside them.
- Permissions per app manifest (`/etc/apps/<name>.toml`): `fs` (which dirs, ro/rw),
  `gfx`, `proc` (may spawn others), `system`. No network in v1 (WASI p1 has no
  sockets). Exact format and rules: docs/ARCHITECTURE.md. Sideloaded apps
  get a permission prompt in Android UI before install.
- Kill / Ctrl-C through epoch interruption.

### Display (crates/display)

- Software compositor (CPU) into `ANativeWindow` buffers: works on every device.
- Window list, z-order, focus, decorations, taskbar live in Rust, so a mode
  switch or Activity recreation only re-lays-out, never restarts apps.
- Terminal = a compositor window type: `alacritty_terminal` for VT parsing,
  a bitmap font rasterizer for drawing. Same window in both modes.
- Desktop mode: toggle in Settings, or automatic on an external display.

### Easy to break (every agent must respect)

1. **Android W^X:** never load compiled code with `Module::deserialize_file`
   (a file mmap that SELinux forbids executing for targetSdk ≥ 29). Cache
   compiled modules as bytes and load them with `Module::deserialize` (anonymous memory).
2. **Signals:** start with `Config::signals_based_traps(false)` (ART owns the
   signal chain); measure before turning it back on.
3. **Virtual memory:** set a small `memory_reservation` / guard size: the
   desktop defaults reserve GBs per instance.
4. **Lifecycle:** the core lives in the Service, not the Activity. The
   Activity only attaches and detaches the Surface.
5. **Sandbox:** no guest-controlled path may escape its preopens (`..`, symlinks,
   absolute paths). The reviewers test this specifically.
6. **ABI contracts** in `abi/` change only through the head, with every user updated together.

## Repository layout and ownership

| Path | Owner |
| --- | --- |
| `PLAN.md`, `abi/`, `docs/`, root `Cargo.toml` | Head |
| `crates/core/` | B1 Runtime |
| `crates/display/` | B2 Display |
| `userland/` (gfx-sdk, sh, coreutils, apps) | B3 Userland |
| `android/app/src/**/ui`, launcher, settings, file manager | B4 Android UI |
| `crates/jni/`, `android/` Gradle setup, `scripts/`, packaging | B5 Build & JNI |

One working tree, strict directory ownership (no worktrees: each would need its
own multi-GB wasmtime build). Builders do not edit outside their paths;
they ask the head.

## Agent team

- **Head (main session):** writes the contracts, spawns and coordinates agents,
  integrates, builds the release APK and gets it onto the user's phone.
- **B1 Runtime:** engine config, process table, spawn/wait/kill, pipes, VFS,
  manifests and permissions, `lnx_proc`. Host tests on Linux.
- **B2 Display:** compositor, window manager, phone/desktop presentations,
  input routing, `lnx_gfx` host side, terminal window. Host tests render to PNG.
- **B3 Userland:** `lnx-gfx` guest SDK crate, shell (pipes, redirects, env,
  `&&`/`||`, globs, history), coreutils build, demo GUI apps (paint, image viewer)
  and two original games.
- **B4 Android UI:** Lomiri-inspired launcher, app grid, settings (permissions,
  mode toggle, Diagnostics: view + share logs), file manager, sideload flow,
  extra-keys row, external display detection.
- **B5 Build & JNI:** Gradle project, cargo-ndk, JNI bridge, rootfs packaging and
  first-run extraction, build scripts, one-command `scripts/check`, release
  signing (local keystore, never committed) and `scripts/release` producing the
  universal APK.
- **R1 Rust/wasm reviewer:** reviews B1, B2 and B3: correctness, sandbox escapes,
  `unsafe`, the Easy-to-break list. Fixes small issues directly and returns
  large ones to the builder.
- **R2 Android/integration reviewer:** reviews B4 and B5: JNI safety (thread
  attach, references), lifecycle (mode switch without restart), surface
  handling, Gradle. Same fix policy.

Review loop: builder finishes a milestone → reviewer reviews the diff and runs
the checks → fixes or returns findings → head integrates.

## Laptop resource policy (i7-1255U, 12 threads, 15 GB RAM)

- The user chose **2 processors** for builds, and the laptop must never hang.
  All compiling goes through `scripts/build`: one global `flock` (one
  cargo/Gradle build at a time, however many agents run), a systemd scope
  capped at 2 cores (`CPUQuota=200%`), memory throttled above 2.5 GiB, swap
  limited to 1 GiB, hard stop at 3.5 GiB; `nice -n 19`, `ionice -c3`,
  `CARGO_BUILD_JOBS=2`.
- Gradle: `--no-daemon`, 2 workers, `-Xmx1536m`, Kotlin compiler in-process.
- One shared cargo target dir; dependencies built without debug info or
  optimization (except the code generator).
- rust-analyzer in VS Code never compiles this project (`.vscode/settings.json`:
  no check-on-save, build scripts or proc macros): it used to run a second,
  unthrottled build of wasmtime and froze the laptop.
- Agents run many things in parallel (reading, writing, reviewing) but never
  call `cargo`/`gradle` directly.

## Phases and success checks

0. **Setup (head):** install NDK 30, build-tools, platform 35, Rust Android and
   `wasm32-wasip1` targets, cargo-ndk; git init; workspace skeleton;
   `abi/lnx_proc.h`, `abi/lnx_gfx.h`, `docs/ARCHITECTURE.md`; `scripts/build`.
   *Check:* a host test runs a hello-world `.wasm` via wasmtime; a skeleton APK
   builds that runs that `.wasm` with wasmtime on the phone (the riskiest part, proven first).
1. **Parallel build (B1–B5, reviewed by R1/R2):**
   *Check:* `scripts/check` passes the host tests: pipes `ls | grep | wc`, a
   sandbox-escape test suite, compositor golden PNGs for both modes, and the shell's test suite.
2. **Integration on the phone:**
   *Check:* the downloaded APK installs on the user's phone, boots to the launcher, a terminal runs
   `ls /bin | wc -l`, a GUI game runs, a desktop-mode toggle keeps the
   game's state, and a sideloaded `.wasm` shows its permission prompt and runs.
3. **Reach and polish:** armeabi-v7a via Pulley, start-up time, APK size
   (keep one universal APK as the download), external-display auto desktop mode.
   Deferred from the phase-1 reviews:
   - AltGr on non-US hardware keyboards should send its character as Text, not
     ESC plus the US key.
   - Shell events sent while DisplayActivity is stopped are lost.
   - After a fresh-process restore, DisplayActivity should go home if there are no windows.
   - `2>&1` and `>&2` in sh: add stdio kind LNX_STDIO_PARENT_FD (4) to abi/lnx_proc.h.
   - sh: a `$(...)` capture over 64 KiB deadlocks; it needs to read while the command writes.
   - Display speed: `present` allocates about 10 MB per frame, the whole scene is redrawn
     every time, `blit_scaled` allocates, and `poll_event` wakes every poller.
   - A process cap per session (e.g. 64) under the global 512, against fork bombs.
   - Cosmetic: `ls -l` shows somebody/somegroup, `uname` says wasi, `date` is UTC,
     and a sideloaded module without a manifest is named app-<hash>, not after its file.
4. **Web version for iPhone and every device:** the same userland `.wasm` apps
   and ABI on a browser host (Web Workers per process, SharedArrayBuffer for
   blocking calls, the display server compiled to wasm drawing to a canvas),
   installable from Safari via Add to Home Screen. Contracts, owners and
   checks are in docs/WEB.md. Team: W1 web kernel (JS: VFS, processes, WASI +
   lnx_* service, guest workers), W2 display server built for wasm + `display.js`,
   W3 web shell UI, PWA, service worker, `scripts/web`, Playwright tests; then
   R1/R2 review. Hosting the PWA is outward-facing, so the user chooses where.
   To check on the user's iPhone (headless Chromium cannot):
   - Isolation from the service worker alone on a host that sends no headers, including
     the guest workers that the kernel worker starts.
   - The soft keyboard opens from the keyboard button and when a terminal is touched,
     and each character arrives once (keydown preventDefault really stops the insert).
   - The package picker lets a `.wasm` be chosen.
   - File download in standalone mode (if it opens a preview, use `navigator.share`).
   - Files survive the app being swiped away right after a write.
   Deferred from the phase-4 reviews: the network-first fetch has no timeout on a
   barely-working connection; cache entries of files removed by a later deploy stay.
5. **More apps (user's choice, 2026-12-12):** `edit` (nano-style terminal editor,
   also as `nano`), Notes and Calculator window apps, and the LNX_WIN_TEXT_INPUT
   window flag so the soft keyboard opens for Notes. Both platforms.
6. **Network and SSH, APK only (user's choice, 2026-12-12):** a new `net` grant the
   user approves per app at install (child ≤ parent, like the others), a host ABI
   `lnx_net` in crates/core (TCP connect with host-side DNS, send/recv, and a poll
   that also covers the tty), Android INTERNET permission, and an `ssh` command
   (known_hosts trust on first use, password and ed25519 key auth, `ssh-keygen`).
   The web version stays offline: browsers cannot open TCP, and a relay was declined.
   An app catalog (`pkg install`) comes later, once hosting is chosen.

## Risks

- wasmtime on Android is less exercised than on desktop (signals, JIT memory):
  mitigated by the Easy-to-break rules and testing early on the phone.
- uutils `feat_wasm` covers the common tools, not all; missing ones are written small in Rust.
- The laptop has little free RAM: mitigated by the build lock and adaptive job count.
- No adb on the phone means slower debugging: mitigated by host tests, the
  in-app log viewer, and proving wasmtime on the phone in phase 0.
- wasmdroid.dev could not be evaluated (it only renders in a browser); the plan
  relies on the real phone.
