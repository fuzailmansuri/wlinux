# wlinux architecture and contracts

Read PLAN.md first (goals, team, phases). This file fixes the interfaces
between the builders so they can work in parallel. Interfaces here, in
`abi/` and in `crates/api` change only through the head.

## Crates and who calls whom

```
userland/*.wasm ──imports──▶ wasi_snapshot_preview1 + lnx_proc + lnx_tty + lnx_gfx + lnx_net
                                      │ served by
crates/core (wlx-core, B1) ───────────┘  Kernel: processes, pipes, ttys, VFS, manifests
   │ calls WindowHost (gfx)        ▲ implements TtyPort, ProcessControl
   ▼                               │
crates/display (wlx-display, B2)   Compositor, WindowHost, terminal windows (TtySink)
   ▲                               ▲
   └──────── crates/jni (wlx-jni, B5): System = Kernel + Compositor; JNI exports
                    ▲
android/ (Kotlin): org.wlinux.app.Native (B5) ◀── UI (B4)
```

`crates/api` (wlx-api, head) holds the traits: `WindowHost`, `Compositor`,
`TtySink`, `TtyPort`, `ProcessControl`, `GuestEvent`, `InputEvent`, `ShellEvent`.
`wlx-core` and `wlx-display` do not depend on each other.

## Root filesystem

The rootfs is a directory in the app's private storage
(`<filesDir>/rootfs`), shipped in the APK under `assets/rootfs/` and
extracted on first run (and on app update, without touching `/home` or `/tmp`).

```
/bin/<app>.wasm          modules (read-only to every guest)
/bin/<command>           symlink → <app>.wasm, one per manifest command (made at install)
/etc/apps/<app>.toml     manifests (read-only to every guest)
/etc/profile             shell start-up (PATH=/bin, HOME=/home/user, PS1)
/usr/share/icons/<app>.png
/home/user               user files (rw)
/tmp                     scratch (rw, emptied at service start)
```

Only the Android-side installer (via `Kernel::install`) writes `/bin` and `/etc/apps`.

## App manifest (`/etc/apps/<app>.toml`)

```toml
name = "paint"              # [a-z0-9-]+, unique; module is /bin/<name>.wasm
title = "Paint"             # launcher label
version = "0.1.0"
kind = "gui"                # gui: has windows | tui: needs a terminal, full screen | cli: terminal command
commands = ["paint"]        # /bin symlinks; [] for launcher-only apps
icon = "paint.png"          # in /usr/share/icons; optional
launcher = true             # show in the app grid

[grants]
fs = [{ path = "/home/user", mode = "rw" }]   # mode: "ro" | "rw"
gfx = true                  # may create windows (lnx_gfx)
proc = false                # may spawn processes (lnx_proc.spawn)
system = false              # bundled system tools only: sees "/" (ro) and all processes
net = false                 # may open TCP connections (lnx_net); Android only
```

`kind = "cli"` apps always have `launcher = false`: they run from a terminal
(a launched CLI app's window would close the moment it exits). The launcher
shows `gui` and `tui` apps; `tui` apps open in a terminal window.

Grant rules (enforced in wlx-core, tested by R1):

1. A process sees only its `fs` paths as WASI preopens (plus "/" read-only if
   `system`). `/`, `/bin`, `/etc`, `/usr` can never be granted `rw`; such grants are
   downgraded to `ro`. No `..`, symlink or absolute path may escape a preopen.
2. A child gets its own manifest's grants intersected with its parent's:
   never more than the parent. Processes started by the Android UI use their
   manifest as is. So `sh` holds `gfx` and `net` (it never draws or connects)
   only so that apps started from a terminal can open windows and connections.
3. A module with no manifest (sideloaded, user chose not to grant anything)
   runs with `fs = [{path="/home/user", mode="rw"}]` and `gfx = true` (it can
   only draw in its own window), `proc`, `system` and `net` false.
4. `net` covers every host: the internet, the local network and the device
   itself (ssh to a machine at home or to a server on the phone is normal use).
   So an app with `net` can send away whatever its `fs` grants let it read;
   the install prompt says so. There is no listening, UDP or raw socket.

Sideloaded packages are single `.wasm` files. An optional custom section
named `wlinux.manifest` holds the TOML above; the Android UI shows its
grants (or rule 3's defaults) for the user to approve or reduce before
`install`. WASI p2 components are rejected with a clear message.

## Runtime (wlx-core, B1)

Public surface used by wlx-jni (B1 may add to it; tell the head before changing it):

```rust
pub struct KernelConfig { pub rootfs: PathBuf, pub cache_dir: PathBuf, pub windows: Arc<dyn WindowHost> }
pub struct Kernel { .. }               // Clone or Arc; Send + Sync
impl Kernel {
    pub fn new(cfg: KernelConfig) -> anyhow::Result<Kernel>;
    /// Start an app as the Android UI does (manifest grants, stdio null, logs stdout/stderr).
    pub fn launch(&self, app: &str, args: &[String]) -> Result<Pid, Errno>;
    /// Start `argv` (default: /bin/sh -l) as session leader of a new tty
    /// whose output goes to `sink`. Returns the leader pid and the tty port.
    pub fn spawn_on_tty(&self, argv: &[String], sink: Arc<dyn TtySink>, cols: u16, rows: u16)
        -> Result<(Pid, Arc<dyn TtyPort>), Errno>;
    pub fn kill(&self, pid: Pid, sig: u32);            // pid and all its descendants
    pub fn processes(&self) -> Vec<ProcInfo>;          // pid, ppid, name, state
    pub fn apps(&self) -> Vec<Manifest>;               // Manifest: Serialize
    pub fn inspect_package(&self, wasm: &[u8]) -> Result<Manifest, String>;
    pub fn install(&self, wasm: &[u8], manifest: Manifest) -> Result<(), String>;
    pub fn uninstall(&self, app: &str) -> Result<(), String>;
}
impl ProcessControl for Kernel { .. }
```

Limits (a guest that hits one gets an errno or a failed allocation, never
takes the app down): 512 processes in all; per guest one memory of at most
512 MiB and one table of at most 1M entries; tty input 64 KiB queued, a cooked
line 4096 bytes; per owner 4096x4096 pixels of presented frames across its
windows; 32 connects in progress in all, each for at most 2 minutes. A granted
directory that is a symlink is honoured only if its target is granted too (at
the smaller of the two modes).

Implementation notes:
- One `Engine`: Cranelift on arm64/x86_64, Pulley on 32-bit ARM (phase 3);
  `signals_based_traps(false)` (this also turns off Cranelift's Spectre
  heap-hardening: a known trade-off, revisited once signals are tested with
  ART), `memory_reservation` 64 MiB plus growth, `memory_guard_size(0)`,
  `epoch_interruption(true)` with a ticker thread.
- Compiled-module cache: `<cache_dir>/<sha256 of module>-<engine hash>.cwasm`,
  read into memory and loaded with `Module::deserialize`, never `deserialize_file`.
- One OS thread per process. Kill = epoch interrupt + wake any blocking host call
  (pipe read, tty read, `WindowHost::wake`). Exit status 128 + signal.
- Pipes and the tty plug into wasmtime-wasi as custom `StdinStream`/`StdoutStream`;
  tty streams report `is_terminal() == true`.
- Shared-state guest memory access goes through wasmtime's bounds-checked
  accessors; any out-of-range pointer returns `LNX_EFAULT`, never panics.

## Display server (wlx-display, B2)

- Implements `WindowHost` (for the runtime) and `Compositor` (for wlx-jni).
- CPU rendering into `FrameBuffer` (RGBA8888). Window contents are the last
  presented frame, copied on `present`.
- Phone mode: the focused window fills the surface (minus a slim status bar
  drawn by the compositor: title, clock, back-to-home handled by Android).
  Desktop mode: decorated floating windows (title bar, close, maximize,
  drag to move, drag the corner to resize), a taskbar along the bottom with
  an apps button (emits `ShellEvent::OpenLauncher`), one entry per window,
  and a clock. Keyboard focus follows click.
- Mode switch and `set_surface` only relayout and queue `LNX_EV_RESIZE`.
- `WIN_FIXED_SIZE` windows are scaled with letterboxing; pointer events are
  mapped back to frame pixels.
- Terminal windows: `alacritty_terminal` for VT state, a built-in bitmap
  font (no font files needed), cursor, scrollback (touch drag / wheel),
  key → byte encoding (arrows, Ctrl-letters, Tab, Esc). Size changes call
  `TtyPort::resize`. A tap on a terminal shows the soft keyboard (via the
  Android side, which always forwards text/keys to the focused window).
- Copy, paste and text size in terminals: the host recognises the gestures
  (Android: `DisplaySurface`) and calls `select` at a long press; the finger
  that is down then selects more, and the host shows its own menu. Two fingers
  neither scroll nor type; the host turns a pinch into `zoom_text`. Text size
  goes in whole steps, because the font is a bitmap. Pasted text loses its
  control characters, so it cannot press keys.
- Golden-image host tests: render scenes to PNG under `crates/display/tests/golden/`.

## Look (shared by the compositor and the Android UI)

Navy and blue-grey, or light grey and white, after a picture the user chose (2026-12-15): the
user chooses on the home screen or in Settings, and at first it is as the phone is. Rows in
cards with lines between them, icons in soft blue, a bar at the bottom of Home, Get apps and
Settings, and a wallpaper of our own (mountains) behind the top of Home. Lomiri-inspired
*behaviour* (edge gestures, launcher bar). Ours (`docs/logo.png`) is only the app's icon. Get
apps shows programs' own logos on white tiles (`res/drawable-nodpi/logo_*.webp`, from Devicon
and Simple Icons, the user's request, 2026-12-15), only where the logo is not GPL (as our code),
credited in `third-party-notices.txt`; the others keep a letter. Nothing moves by itself.

| Token | Dark | Light | Use |
| --- | --- | --- | --- |
| background | `#0C0C12` | `#F4F5F9` | screens, Terminal, desktop |
| surface | `#171A22` | `#FFFFFF` | windows, cards, panels, taskbar |
| surface2 | `#22252F` | `#E8EAF1` | title bars, buttons |
| outline (Android UI) | `#23262F` | `#E2E5EC` | lines between rows |
| text | `#F2F3F7` | `#12131A` | primary text, Terminal's cursor |
| muted | `#A3ADC2` | `#5B6478` | secondary text, inactive titles |
| accent | `#5AD4FC` | `#0369A1` | links, focus, active window, the bottom bar's choice |
| danger | `#FF6166` | `#C4161C` | close buttons, destructive actions |
| button (Android UI) | `#4152CC` | `#4152CC` | a screen's main button, with white text |
| icon (Android UI) | `#8EA2F0` | `#4F63D6` | icons in cards and rows |
| ok (Android UI) | `#22D53C` | `#15803D` | "Ready", installed |
| switchOn (Android UI) | `#368AEA` | `#2F7FE0` | switches that are on |

They are in `ui/theme/Theme.kt` (`Wl`), `crates/display/src/draw.rs` (`Look`, with Terminal's 16
colours) and `android/pages/editor.html`.

## JNI surface (B5 implements in crates/jni; B4 calls from Kotlin)

```kotlin
package org.wlinux.app
object Native {
    // Lifecycle (called by WlinuxService / DisplayActivity)
    external fun init(rootfs: String, cacheDir: String): Unit      // idempotent
    external fun surfaceCreated(surface: android.view.Surface, width: Int, height: Int, dpi: Int)
    external fun surfaceChanged(width: Int, height: Int, dpi: Int)
    external fun surfaceDestroyed()
    // Display
    external fun setDesktopMode(desktop: Boolean)
    external fun isDesktopMode(): Boolean
    external fun touch(action: Int, pointer: Int, x: Float, y: Float)   // 0 down, 1 move, 2 up
    external fun mouse(action: Int, button: Int, x: Float, y: Float)    // 0 move, 1 down, 2 up
    external fun scroll(dx: Float, dy: Float, x: Float, y: Float)
    external fun key(androidKeyCode: Int, down: Boolean, metaState: Int) // mapped to evdev in Rust
    external fun text(text: String)
    external fun listWindows(): String          // JSON [{id, owner, title, focused}]
    external fun focusWindow(id: Int)
    external fun closeWindow(id: Int)
    external fun waitShellEvent(timeoutMs: Int): String   // "" | "open_launcher" | "windows_changed" | "show_keyboard"
    // Copy, paste and text size in terminals
    external fun select(x: Float, y: Float): Boolean      // the word there; false: no terminal
    external fun selectAll()
    external fun selection(): String
    external fun clearSelection()
    external fun paste(text: String)
    external fun zoomText(zoom: Int): Int       // steps from the normal size; returns what it has now
    external fun terminalFocused(): Boolean
    // Apps and processes
    external fun listApps(): String             // JSON array of manifests
    external fun launch(app: String): Int       // gui: pid; cli/tui: opens a terminal running it; < 0 = -errno
    external fun openTerminal(): Int            // new terminal window with /bin/sh; window id or -errno
    external fun listProcesses(): String        // JSON [{pid, ppid, name, state}]
    external fun kill(pid: Int)
    external fun inspectPackage(path: String): String              // JSON {manifest} or {error}
    external fun installPackage(path: String, manifestJson: String): String  // JSON {ok} or {error}
    external fun uninstall(app: String): Boolean
}
```

Kotlin packages: `org.wlinux.app.Native` and `org.wlinux.app.runtime.*`
(foreground `WlinuxService`, rootfs extraction) belong to B5;
`org.wlinux.app.ui.*` (launcher, `DisplayActivity`, settings, file manager,
sideload screen, theme) to B4.

Android components (B5 declares them in `AndroidManifest.xml` and sets up
Gradle; B4 implements the `ui` classes and owns `res/`):

| Component | Owner | Role |
| --- | --- | --- |
| `runtime.WlinuxService` (foreground, `specialUse`) | B5 | extracts the rootfs, calls `Native.init`, keeps apps alive |
| `ui.HomeActivity` (MAIN/LAUNCHER; also VIEW of `*.wasm` files) | B4 | Compose: home, app grid, task switcher, settings, file manager, sideload prompt, diagnostics |
| `ui.FilesProvider` | B4 | the shared folder in Android's own file picker, for other apps |
| `ui.DisplayActivity` (`singleTask`, `configChanges` as below) | B4 | the one `SurfaceView` + soft keyboard + extra-keys row + Compose overlay for the desktop-mode app grid |

Gradle (B5): Kotlin via AGP 9 built-in Kotlin, Jetpack Compose (BOM,
material3, activity-compose), cargo-ndk run from a Gradle task for all three
ABIs, rootfs assets generated from `userland/` outputs, release signing from
a keystore outside git.

Lifecycle invariant: `Native.init` runs from `WlinuxService`, which keeps the
process (and every Linux app) alive. `DisplayActivity` only attaches and
detaches its `SurfaceView`; it declares `configChanges` for orientation,
screen size, layout and density so rotation does not recreate it. Leaving
`DisplayActivity` (Back/Home) never stops apps.

## The Linux machine (crates/machine)

The Terminal on 64-bit phones: Alpine Linux on the unkernel kernel, a wasm module.

- `MachineService`, an isolated process, runs the kernel (`Native.runLinux`). It can open
  no file and no connection: it has a console socket, a network cable (a socket with
  Ethernet frames), the disk file and the APK's read-only parts.
- The app's process has the rest (`Native.openLinux`, `serveLinux`): the window, and the
  far end of the cable, `gateway.rs`. It makes Linux's internet connections, refuses the
  home network unless Settings allows it, and always refuses the phone itself.
- `files.rs` serves /home/user (the Files app) to Linux as `~/Files`, at 10.0.2.2:564.
  Every path is opened from that folder one name at a time and never through a link.
  `FilesProvider` shows the same folder to other Android apps, through Android's file picker.
- The app's commands in Linux (`calls.rs`, `LinuxCall`): Linux calls 10.0.2.2:565 and :566
  and waits (`guest-login.sh`); each call carries out one shell command of the app's as
  Linux's user and returns what it prints. Only the code editor's Run button types into the
  terminal, and only while a shell waits for a command there.
  - "Get apps" (`LinuxApps`, `GetAppsScreen`) sends `apk` commands on the first.
  - "Linux home" in the Files screen (`LinuxFiles`) uses the second, so that an install does
    not hold it up. Files come out as copies in the cache folder.
- More terminals: the "+" after the tabs in the phone's top bar (or after the apps button of
  the desktop taskbar) opens "Terminal 2" and so on. The app has Linux start
  `/usr/libexec/wlinux-term` (`crates/guest-term`, built for Linux by `scripts/kernel`) on the
  second line; it calls 10.0.2.2:567, the third, and runs the user's login shell in a
  terminal of its own (a pty). The app sends it packets with what is typed and the window's
  size. Closing such a window ends its shell; closing the first ends Linux and all of them.
- The disk file is sparse: it grows as Linux writes, and shrinks when Linux deletes
  (`disk.rs`, discard). `zone.rs` adds the phone's time zone to the files Linux starts with.
- A backup (`backup.rs`, `LinuxBackup`) is a `.tar.gz` with the disk as a sparse file and
  the Files app's folder, written with Linux closed to a document the user chooses. One to
  restore may come from anyone: it is unpacked and checked in `linux.restore/` first, only
  plain files and folders are taken, and then it replaces the disk with a rename.
- `remote`, a command in Linux (`guest-remote.sh`), lets a computer log in from outside: an SSH
  server that only Linux itself can reach, and dumbpipe to it, which reaches a relay with an
  ordinary connection outwards (it needs no UDP). dumbpipe (MIT or Apache-2.0) is not in the
  APK: `remote` downloads one pinned version and checks its SHA-256. Its key, in
  `~/.config/remote/key`, makes the ticket, so the ticket stays; the password is new each time,
  and `remote stop` locks it and cuts off whoever is logged in. The guides for users are
  `README.md` and `docs/REMOTE.md`.
- What comes out of the isolated process is hostile input to all of these.
- `scripts/kernel` fetches the kernel and Alpine into target/machine and adds our own files
  for Linux; Gradle packs them.

## The code editor

The text in the Code screen is a web page in a WebView (`Page.kt`), CodeMirror. `android/pages`
has its source; `scripts/pages` bundles it into target/pages and Gradle packs that.

- The page comes from the APK and can load nothing else: `Page.kt` answers every request, also
  those for `https://wlinux.invalid/`, its made-up address. It reaches the app only through its
  `Host` object.
- `Editor` in `EditorScreen.kt` has the text of every open file, so nothing is lost if Android
  ends the page. It saves when the user leaves.

## Licences

Third-party notices ship in the APK as `assets/licenses.txt` (B5's assets
task concatenates every bundled licence file, starting with
`crates/display/src/font/LICENSE-spleen`, which BSD-2-Clause requires in
binary distributions). Settings > About > Licences shows it (B4).

## Builds and checks

Always through `scripts/build` (see PLAN.md, laptop resource policy).

```sh
(cd userland && ../scripts/build cargo build --release)   # guest apps
scripts/build cargo test --workspace                       # host crates
scripts/kernel && scripts/pages                            # what the APK packs besides our code
scripts/build gradle assembleDebug                         # APK (runs cargo-ndk via Gradle)
scripts/check                                              # everything a reviewer runs (B5 writes it)
```

A change of `Cargo.lock` makes cargo compile all of uutils again (uucore watches it). Run
the first command alone then: together with Gradle it needs more memory than
`scripts/build` allows.

Rust toolchain pinned to 1.100.0 (`rust-toolchain.toml`; wasmtime 51 needs ≥ 1.97).
