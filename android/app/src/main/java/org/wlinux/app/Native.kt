package org.wlinux.app

import android.view.Surface

/**
 * JNI surface of libwlinux.so (crates/jni). Contract: docs/ARCHITECTURE.md.
 *
 * Before [init] has succeeded every call does nothing and returns an empty
 * value ("", "[]", false, or a negative errno). Rust errors and panics never
 * reach Kotlin, except from [init], which throws RuntimeException.
 *
 * Calls marked "blocks" may take a while: make them off the main thread.
 * JSON results are UTF-8 strings; `errno` values are WASI's (abi/lnx_proc.h).
 */
object Native {
    init {
        System.loadLibrary("wlinux")
    }

    // ------------------------------------------------ lifecycle

    /** Start the core (runtime + display server). Idempotent: later calls do nothing. Blocks. */
    external fun init(rootfs: String, cacheDir: String)

    /** SurfaceHolder.Callback: start drawing into [surface] (width, height in pixels).
     *  Only after WlinuxService.state is Ready: a surface attached earlier is not drawn. */
    external fun surfaceCreated(surface: Surface, width: Int, height: Int, dpi: Int)

    external fun surfaceChanged(width: Int, height: Int, dpi: Int)

    /** Stops drawing and releases the surface before it returns. */
    external fun surfaceDestroyed()

    // ------------------------------------------------ display

    external fun setDesktopMode(desktop: Boolean)

    external fun isDesktopMode(): Boolean

    /** Light colours for the Terminal and what is around windows. */
    external fun setLight(light: Boolean)

    /** action: 0 down, 1 move, 2 up; [pointer] is the MotionEvent pointer id; surface pixels. */
    external fun touch(action: Int, pointer: Int, x: Float, y: Float)

    /** action: 0 move, 1 button down, 2 button up; button: 1 left, 2 middle, 3 right. */
    external fun mouse(action: Int, button: Int, x: Float, y: Float)

    /** Wheel or touchpad scroll at (x, y). dx/dy are in surface pixels; dy > 0 scrolls
     *  down, towards newer content (Android's AXIS_VSCROLL has the opposite sign). */
    external fun scroll(dx: Float, dy: Float, x: Float, y: Float)

    /** A KeyEvent: Android key code and meta state; mapped to Linux evdev in Rust.
     *  Send every key event, and for a printable character without Ctrl or Alt
     *  also send [text]: terminals read printable input only from [text]. */
    external fun key(androidKeyCode: Int, down: Boolean, metaState: Int)

    /** Committed text from the soft keyboard / IME, for the focused window ("\n" = Enter). */
    external fun text(text: String)

    // String results are null only if the core failed (it logs why).

    /** JSON `[{"id", "owner", "title", "focused"}]`. */
    external fun listWindows(): String?

    external fun focusWindow(id: Int)

    external fun closeWindow(id: Int)

    /** "" (timeout), "open_launcher", "windows_changed" or "show_keyboard". Blocks up to [timeoutMs]. */
    external fun waitShellEvent(timeoutMs: Int): String?

    // ------------------------------------------------ copy, paste and text size in terminals

    /** Selects the word at (x, y); the finger there then selects more by moving.
     *  False if there is no terminal. */
    external fun select(x: Float, y: Float): Boolean

    /** Selects all of the focused terminal, its history too. */
    external fun selectAll()

    /** The selected text of the focused terminal. */
    external fun selection(): String?

    external fun clearSelection()

    /** Types [text] into the focused terminal as a paste. */
    external fun paste(text: String)

    /** Makes terminal text [zoom] steps bigger than normal (negative: smaller) and
     *  returns the zoom it has now: there is a smallest and a biggest size. */
    external fun zoomText(zoom: Int): Int

    /** Whether the focused window is a terminal. */
    external fun terminalFocused(): Boolean

    // ------------------------------------------------ apps and processes

    /** JSON array of app manifests (docs/ARCHITECTURE.md, "App manifest"). */
    external fun listApps(): String?

    /** gui app: starts it and returns its pid; cli/tui app: opens a terminal running it
     *  and returns the pid. < 0 = -errno. Blocks (the first run compiles the module). */
    external fun launch(app: String): Int

    /** A new terminal window running /bin/sh; returns the window id or -errno. Blocks. */
    external fun openTerminal(): Int

    /** JSON `[{"pid", "ppid", "name", "state"}]`. */
    external fun listProcesses(): String?

    external fun kill(pid: Int)

    /** Reads the .wasm at [path]: JSON `{"manifest": {...}}` or `{"error": "..."}`. Blocks. */
    external fun inspectPackage(path: String): String?

    /** Installs the .wasm at [path] with the (user-approved) manifest JSON:
     *  `{"ok": true}` or `{"error": "..."}`. Blocks. */
    external fun installPackage(path: String, manifestJson: String): String?

    external fun uninstall(app: String): Boolean

    // ------------------------------------------------ the Linux machine (runtime/Machine.kt)
    // Only on 64-bit phones: elsewhere these throw UnsatisfiedLinkError.

    /** Shows the window of the machine whose disk file is [disk], and which shares the
     *  folder [files]. The boot files are
     *  [bootLen] bytes at [bootStart] of [bootFd]. Returns `[window id]` if it was running,
     *  `[window id, console, net, disk]` (file descriptors, now the caller's) if it must be
     *  started: pass them to [runLinux], then call [serveLinux]. Null on failure. Blocks. */
    external fun openLinux(disk: String, files: String, bootFd: Int, bootStart: Long, bootLen: Long): IntArray?

    /** Shows what the machine writes until it ends. Blocks. */
    external fun serveLinux()

    /** A socket (a file descriptor, now the caller's) that takes one shell command in the
     *  running machine: send it in a line, then read what it prints until the last line,
     *  "end" and the exit status. [line] is 0 to 2. -1 if Linux does not answer. Blocks. */
    external fun callLinux(line: Int): Int

    /** Another terminal in the running machine, with a shell of its own: its window id; -1 if
     *  it cannot be opened, -2 if the machine is not running. Blocks. */
    external fun newLinuxTerminal(): Int

    /** Linux writes its files to the disk now. May block. */
    external fun syncLinux()

    external fun setLinuxLocalNetwork(allow: Boolean)

    /** Deletes the disk; false if it is in use. Blocks. */
    external fun resetLinux(disk: String): Boolean

    /** Closes the machine if it is running, then writes a backup of its [disk] and the folder
     *  [files] to [fd]. Returns what to tell the user, "" if all went well. Blocks. */
    external fun saveLinux(disk: String, files: String, fd: Int): String?

    /** Closes the machine if it is running, then replaces it with the backup in [fd]. Files of
     *  the backup go into [files], over those with the same names. Returns the same. Blocks. */
    external fun restoreLinux(disk: String, files: String, fd: Int): String?

    /** The bytes that [saveLinux] or [restoreLinux] has come to. */
    external fun linuxCopied(): Long

    /** In the isolated process: the machine itself. [fds] (taken over): console, net, disk, then
     *  the files with the kernel, the boot files and the system disk, each a start and a length
     *  in [ranges]. [timeZone] is the phone's, like "Asia/Kolkata". Blocks until the machine
     *  ends. */
    external fun runLinux(fds: IntArray, ranges: LongArray, memoryMib: Int, timeZone: String)
}
