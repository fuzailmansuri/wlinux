# wlinux: a Linux experience on Android, sandboxed in WebAssembly

Working name `wlinux`, package id `org.wlinux.app` (placeholders: rename anytime).

## Goal

One APK that installs on any Android 7+ phone or tablet and gives a Linux-like OS:
a shell, coreutils, a file manager, and GUI apps on one shared display, in a
phone mode (fullscreen) and a desktop mode (windows and a taskbar). Every Linux
program is a `.wasm` file run by wasmtime in its own sandbox, and can only touch
what its manifest grants.

Since 2026-12-13 the goal for v0.1 also includes a **real Linux machine**: the
unkernel Linux kernel with Alpine, running inside wasmtime in the same APK, so
people can install normal Linux software. See "v0.1: the Linux machine" below.
The `.wasm` apps stay as they are.

## Decisions (agreed with the user)

| Topic | Decision |
| --- | --- |
| Architecture | Rust core embedding wasmtime, called from a Kotlin app via JNI. No WebView, except for the code editor's text (2026-12-15). The real Linux kernel (v0.1) is one more wasm module run by that core. |
| Licence | Our code is MIT (2026-12-13). No GPL code may be copied into it. The kernel is a separate GPL-2.0 program in the APK: ship its licence and a link to its exact source. unkernel's `js/` and `web/` are MIT and may be translated with their notice. |
| Focus | Android only for now (2026-12-13). The web version and iPhone are on hold; `web/` stays but new features need not work there. |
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

## v0.1: the Linux machine (user's choice, 2026-12-13)

A real Linux terminal that can install apps, keeps its files, and cannot harm the
phone. Code: `crates/machine` (wlx-machine). arm64 and x86_64 only; 32-bit phones
keep just the `.wasm` apps.

In v0.1: Alpine in the existing terminal window; a disk that survives restarts;
internet through the phone's own connection; a "Get apps" screen (about 10
terminal apps) next to `apk add`; copy, paste and text size in the terminal; one
folder shared with Android; reset and backup; storage and memory limits.

Safety rules:
- Linux reaches the host only through the imports `crates/machine` links, and
  every address it passes is checked.
- Local addresses (the home network and the phone itself) are blocked unless the
  user allows them. Check the resolved address, not the name.
- The engine runs in an Android `isolatedProcess`, which cannot open files or
  create network sockets; the main process passes it open files and does the
  networking.
- Permissions: only internet access is added. Never storage or contacts.

Steps:
1. Boot on the laptop. *Check:* an Alpine shell answers `uname -a`, and a file
   survives a restart.
   - Done 2026-12-13, both checks met (`crates/machine/tests/alpine.rs`). A shell
     prompt comes 0.3 s after the kernel is loaded; loading it precompiled takes
     0.06 s, compiling it 29 s, so the APK build must do that.
   - `scripts/kernel` downloads the pinned kernel and Alpine and prepares the
     kernel: Binaryen's Asyncify pass lets it switch between tasks, which wasmtime
     cannot do for such a module on arm64.
   - Speed on the laptop (on battery): ordinary commands start in 4 ms, but
     computing is far slower than native. 100,000 rounds of a shell loop 8 s,
     `seq 100000 | sort -r` 4.8 s, sha256 of 8 MB 0.8 s, busybox awk about 50 times
     native. unkernel reports 3.1 s for the `sort` in Node on a desktop, so this is
     what the design gives, not a fault of ours.
   - The engine uses hardware memory checks (1.75 times faster), so it must run in
     its own process, which step 3 does anyway.
   - Open: wasmtime never frees compiled guest code. At 128 MiB of it new code is
     only interpreted (2-4 times slower) until the machine restarts. If a long
     session reaches that, move the kernel to a fresh wasmtime store while no task
     is running (its stacks are in memory at every task switch).
2. Speed test on a real arm64 phone. *Check:* boot time, `apk add python3`, memory
   and heat are acceptable; decide here whether to go on.
   - `crates/machine` compiles for arm64 Android; not run on a phone yet.
   - To compare with, on the laptop: `apk add python3` 16 s, `python3 -c "print(1)"`
     0.7-1.0 s, `node -e` 3.2 s, git, nano, htop and ssh work. 102 MB of memory after
     boot, 189 MB after installing and running Python (Linux has 256 MB). 0.1% of one
     core when idle.
3. The isolated process and the filtered network. *Check:* root inside Linux can
   reach neither the app's files nor local addresses.
   - Network done 2026-12-13 on the laptop (`gateway.rs`, smoltcp for TCP/IP), and
     the check for local addresses is an automated test. The engine only passes
     Ethernet frames through a socket pair; `gateway::run` at the other end makes the
     connections, so on Android it runs in the main process, outside the sandbox.
   - Not offered: IPv6, UDP other than DNS, ping beyond the router.
   - In the APK, 2026-12-13, checked on the x86_64 emulator (Android 15): Linux boots
     in the isolated process (`isolated_app`), `apk add python3 nano htop git`, files
     kept after closing and after a force-stop, home network refused until switched on
     in Settings, the phone itself always refused, power-off, reset. 0% CPU when
     idle, about 140 MB. `scripts/kernel` must have run before the APK is built.
   - The Terminal icon opens Linux (one window); there is no icon of its own. The small
     shell of the .wasm apps opens there only on phones that cannot run Linux (32-bit).
   - The arm64 APK is built (`dist/wlinux-0.1.0-linux-arm64.apk`, 28 MB), but not yet
     tried on a real phone.
   - The `ssh` app is left out of the APK for now (its source stays).
4. Get apps, shared folder, backup and reset, copy/paste and text size.
   - Shared folder done 2026-12-13: `~/Files` in Linux is the Files app's folder
     (`crates/machine/src/files.rs`, 9P over the network cable, served outside the
     sandbox). Checked on the emulator with Files and Paint, and on the laptop with
     git. 10-20 MB/s. Links cannot be made there (`npm install` and Python's `venv`
     need them: keep such projects in Linux's own home folder), and Linux leaves
     512 MB free on the phone.
   - Copy, paste and text size done 2026-12-14: a long press selects a word (a link in
     one piece), dragging selects more, then Android's Copy / Paste / Select all menu;
     a pinch changes the text size, which is remembered. Checked on the emulator, with a
     22 KB paste. The font is a bitmap, so there are only whole steps: 135, 67 or 45
     columns on a 1080-pixel phone held upright.
   - "Get apps" done 2026-12-14: Python, Node.js, Git, nano, Vim, tmux, htop, Midnight
     Commander, SQLite and Lynx, installed and started on the emulator or the laptop.
     2-14 s each on the laptop. Checked: no internet, removing, leaving the screen during
     an install, Linux closed during an install. Alpine's community packages are on.
     A C compiler (`apk add build-base`, 236 MB) works too, but is not in the list.
   - Reset done (in Settings).
   - "Get apps" has 22 programs since 2026-12-14, all installed and started in the real
     Linux. Left out after trying: Go (4 minutes to build one line), Rust (out of memory).
   - "Linux home" in the Files app done 2026-12-14: the files made in Terminal, to open, add,
     export, share, rename and delete. Linux starts if it is closed. Checked on the emulator,
     with odd names and a 120 MB file.
   - First real phone 2026-12-14: Redmi Note 8 (Android 11, 4 GB). Linux starts, typing and
     Ctrl+C work. The phone's secure keyboard (Mint Secure Keyboard) comes up in Terminal, and
     letters appear as typed. Changed to the ordinary keyboard, then back (user's choice,
     2026-12-15): the ordinary Mint Keyboard showed each word only after space.
   - No browser (user's choice, 2026-12-15). Chromium was built in with wland, as unkernel
     does it, and worked on the emulator, then taken out: an 800 MB download, 1 GB of memory,
     48-102 s to open there, and phones have a faster one. If graphical programs come back:
     let wland ask for only 4-10 frames a second (a long page took 18-30 s instead of 82), and
     give Android keyboards' Enter and Backspace a `code`, without which wland ignores them.
     Firefox was slower still.
   - Code editor (2026-12-15): CodeMirror in a page of the app. Files of Linux and of the Files
     app, tabs, colours for common languages, and a button that runs the file in Terminal and
     first installs what that needs. It replaces the idea of VS Code, which Alpine does not
     have. Checked on the emulator: rotation, Android ending the page, the app ended 2 s after
     typing, Linux off while saving, Windows line ends, a line of 400,000 letters.
   - The shared folder is also in Android's own Files app and file picker since 2026-12-15, as
     "wlinux", with Linux closed too. Checked on the emulator: copying in, opening, renaming,
     deleting, new folders. Not checked: Xiaomi's own file manager, which may not show it.
   - Logo (the user's, 2026-12-15): `docs/logo.png`. It is the app's icon and nowhere else in the
     app (the user's choice).
   - Logos in Get apps (the user's request, 2026-12-15): 14 programs show their own logo. Vim,
     htop and nano do not, as their logos are GPL; SSH, Midnight Commander, Zip, Lynx and
     fastfetch have none we can use. They keep a letter. Java shows OpenJDK's Duke: Oracle's
     coffee cup needs Oracle's written licence (the user chose Duke, 2026-12-15).
   - New look (the user's choice, 2026-12-15): the colours and layout of a picture the user
     chose, navy and blue, with a light version and a switch; see `docs/ARCHITECTURE.md`, "Look".
     Only the look changed: nothing was added that the app could not do before. Paint is left out of the APK; its
     source stays, for the web version's tests.
   - `remote` (2026-12-15): logs a laptop in to the phone's Linux, with tmux to share one
     screen and `sshfs` to see its files on the laptop. No account. First over Cloudflare's free
     tunnel; then dumbpipe (user's choice, 2026-12-15), because Cloudflare refused new tunnels
     ("429") after several `remote` in an hour from one home network, and each new address
     took a minute to work. dumbpipe's ticket stays the same (its key stays), the password is
     new each time. The laptop needs `dumbpipe` instead of `cloudflared`. `README.md` and
     `docs/REMOTE.md` are the guides; going from the phone to a laptop is not tried.
     Tried by hand on the real phone 2026-12-15 with an Ubuntu 22.04 laptop: dumbpipe 0.40.4
     runs in Linux; the laptop connected with the short ticket in 8 s and `sshfs` showed the
     phone's files, and an edit in Code showed there. At its start dumbpipe said "Failed to
     connect to the home relay", yet connected.
   - Claude Code runs in Linux (tried on the laptop with 512 MB, 2026-12-15): `apk add nodejs npm
     git`, then `npm install -g @anthropic-ai/claude-code`, 2 minutes and 312 MB; its first
     screen after 4 s. Not tried: logging in, long sessions, a phone. Not in "Get apps" yet.
   - More terminals (the user's request, 2026-12-15): a "+" after tabs in the phone's top bar
     opens another Linux terminal with a shell of its own; the tabs switch between windows.
     Linux has one console, so each further terminal is a small program of ours in Linux
     (`crates/guest-term`) with its own pty, joined to the app through the network cable. Its
     window closes with `exit`; closing the first terminal still ends Linux, and all of them.
     Tried on the laptop (the program, with a stand-in app) and on the emulator: its own pty,
     the size (also with the keyboard up), both terminals running at once, `top`, Ctrl+C,
     `exit`, and Linux powering off closing all of them. Ctrl+C first did nothing: Linux starts
     the program in the background, where it is ignored, so the program resets the signals.
     On the real phone 2026-12-15 it works. There, Xiaomi ends Linux when wlinux is removed from
     the recent apps ("SwipeUpClean"); its tab says so until Linux starts again, then closes
     (before, such tabs piled up as more "Terminal" tabs).
   - Backup and restore done 2026-12-14 (Settings): one `.tar.gz` with Linux and the Files
     app's folder, saved where the user chooses (Android's own file window; no account, no
     server). Checked on the emulator, mostly with Linux open: 570 MB saved in 12 s and
     restored in 9 s, everything back; leaving the app; the app killed during a backup or a
     restore; wrong and half-written files; a full phone. Linux stayed as it was each time
     it failed. The file is not encrypted. Not automatic.
   - Clock, storage and memory done 2026-12-14. Linux has the phone's time zone (read when
     Linux starts; checked with `date`, Python and Node.js, India and New York). Settings
     shows what Linux takes of the storage (up to 4 GB) and its memory limit (256 MB, or
     512 MB on phones with more than 3 GB). What is deleted in Linux is free again on the
     phone, and no longer in backups.
5. Limits, licences, signing, Android developer verification, release.

Not in v0.1: graphical Linux apps, sound, Debian, opening a Linux web server in the
phone's browser, several machines (v0.2); USB, Bluetooth, camera, GPU, Docker.
On Android, Alpine's packages replace the `ssh` command of phase 6 and the `edit`
command of phase 5.

## Risks

- wasmtime on Android is less exercised than on desktop (signals, JIT memory):
  mitigated by the Easy-to-break rules and testing early on the phone.
- uutils `feat_wasm` covers the common tools, not all; missing ones are written small in Rust.
- The laptop has little free RAM: mitigated by the build lock and adaptive job count.
- No adb on the phone means slower debugging: mitigated by host tests, the
  in-app log viewer, and proving wasmtime on the phone in phase 0.
- wasmdroid.dev could not be evaluated (it only renders in a browser); the plan
  relies on the real phone.
