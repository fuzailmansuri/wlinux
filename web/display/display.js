// The wlinux display server (crates/display, built as display.wasm) for the
// kernel worker: docs/WEB.md, "Kernel worker <-> display". No method blocks.
// The C ABI it calls is documented in web/display/src/abi.rs.

const SHELL_EVENTS = [undefined, "open_launcher", "windows_changed", "show_keyboard"];
const ENOSYS = 52;
const EBADF = 8;
const EINVAL = 28;
/** MAX_FRAME in crates/display/src/lib.rs: the largest frame side `present` takes. */
const MAX_FRAME = 4096;
/** Terminal output is passed in pieces of this size (the VT parser streams). */
const CHUNK = 65536;
/**
 * Guest titles are cut to this many UTF-16 units before they are copied in:
 * the display keeps 256 characters, and wasm memory never shrinks.
 */
const MAX_TITLE = 1024;

/**
 * Load display.wasm and start the display server.
 * @param {string | URL} url
 * @returns {Promise<Display>}
 */
export async function loadDisplay(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  let memory;
  const { instance } = await WebAssembly.instantiate(await res.arrayBuffer(), {
    wasi_snapshot_preview1: wasi(() => memory),
  });
  memory = instance.exports.memory;
  instance.exports._initialize?.();
  return new Display(instance.exports);
}

/** The display server. Drain the take*() queues after every call. */
class Display {
  #ex;
  #enc = new TextEncoder();
  #dec = new TextDecoder();

  constructor(exports) {
    this.#ex = exports;
  }

  /** @param {number} width @param {number} height @param {number} dpi */
  setSurface(width, height, dpi) {
    this.#ex.wlx_set_surface(width, height, dpi);
  }

  /** @param {"phone" | "desktop"} mode */
  setMode(mode) {
    this.#ex.wlx_set_mode(mode === "desktop" ? 1 : 0);
  }

  /** @returns {"phone" | "desktop"} */
  mode() {
    return this.#ex.wlx_mode() ? "desktop" : "phone";
  }

  /**
   * @param {{type: "key", code: string, down: boolean, mods: number}
   *   | {type: "text", text: string}
   *   | {type: "touch", action: number, pointer: number, x: number, y: number}
   *   | {type: "mouse", action: number, button: number, x: number, y: number}
   *   | {type: "scroll", dx: number, dy: number, x: number, y: number}} ev
   *   touch action: 0 down, 1 move, 2 up; mouse action: 0 move, 1 down, 2 up
   *   (as the JNI surface). mods: LNX_MOD_* bits.
   */
  input(ev) {
    const ex = this.#ex;
    switch (ev.type) {
      case "key":
        this.#withBytes(this.#enc.encode(ev.code), (p, n) => ex.wlx_key(p, n, ev.down ? 1 : 0, ev.mods));
        break;
      case "text":
        this.#withBytes(this.#enc.encode(ev.text), (p, n) => ex.wlx_text(p, n));
        break;
      case "touch":
        ex.wlx_touch(ev.action, Math.max(0, ev.pointer | 0), ev.x, ev.y);
        break;
      case "mouse":
        ex.wlx_mouse(ev.action, Math.max(0, ev.button | 0), ev.x, ev.y);
        break;
      case "scroll":
        ex.wlx_scroll(ev.dx, ev.dy, ev.x, ev.y);
        break;
    }
  }

  /**
   * The scene as RGBA if it changed since the last call (or `force`), else null.
   * Cheap when nothing changed, so it can be called on a timer (the clock
   * changes once a minute).
   * @param {boolean} force
   * @returns {{width: number, height: number, pixels: Uint8Array} | null}
   */
  render(force) {
    const ex = this.#ex;
    ex.wlx_set_utc_offset(-new Date().getTimezoneOffset());
    const p = ex.wlx_render(force ? 1 : 0) >>> 0;
    if (!p) return null;
    const { width, height } = this.displayInfo();
    const pixels = new Uint8Array(ex.memory.buffer, p, width * height * 4).slice();
    return { width, height, pixels };
  }

  // ---------------------------------------------------------- guest windows

  /** @returns {number} window id, or -errno */
  createWindow(owner, title, width, height, flags) {
    return this.#withBytes(this.#enc.encode(title.slice(0, MAX_TITLE)), (p, n) =>
      this.#ex.wlx_create_window(owner, p, n, width, height, flags));
  }

  /** @returns {number} 0 or -errno */
  destroyWindow(owner, id) {
    return this.#ex.wlx_destroy_window(owner, id);
  }

  /** @returns {number} 0 or -errno */
  setTitle(owner, id, title) {
    return this.#withBytes(this.#enc.encode(title.slice(0, MAX_TITLE)), (p, n) =>
      this.#ex.wlx_set_title(owner, id, p, n));
  }

  /** @returns {[number, number] | number} [width, height], or -errno */
  windowSize(owner, id) {
    const r = this.#ex.wlx_window_size(owner, id);
    if (r < 0) return r;
    const v = this.#out(8);
    return [v.getUint32(0, true), v.getUint32(4, true)];
  }

  /**
   * @param {Uint8Array} bytes RGBA rows of `stride` bytes
   * @returns {number} 0 or -errno
   */
  present(owner, id, bytes, width, height, stride) {
    // The guest chooses these: copy only the rows the display reads, so a huge
    // stride cannot make display.wasm allocate more than one largest frame.
    const row = width * 4;
    const sizeOk = width >= 1 && width <= MAX_FRAME && height >= 1 && height <= MAX_FRAME;
    if (!sizeOk || !(stride >= row) || bytes.length < stride * (height - 1) + row) return -EINVAL;
    const ex = this.#ex;
    const n = row * height;
    const p = ex.wlx_alloc(n) >>> 0;
    const dst = new Uint8Array(ex.memory.buffer, p, n);
    if (stride === row) dst.set(bytes.subarray(0, n));
    else for (let y = 0; y < height; y++) dst.set(bytes.subarray(y * stride, y * stride + row), y * row);
    try {
      return ex.wlx_present(owner, id, p, n, width, height, row);
    } finally {
      ex.wlx_free(p, n);
    }
  }

  /** @returns {Uint8Array | null} the next lnx_event_t (32 bytes) for `owner` */
  pollEvent(owner) {
    if (!this.#ex.wlx_poll_event(owner)) return null;
    const v = this.#out(32);
    return new Uint8Array(v.buffer, v.byteOffset, 32).slice();
  }

  processExited(owner) {
    this.#ex.wlx_process_exited(owner);
  }

  /** @returns {{width: number, height: number, dpi: number, mode: number}} mode: LNX_MODE_* (0 phone, 1 desktop) */
  displayInfo() {
    const v = this.#out(this.#ex.wlx_display_info());
    const u = (i) => v.getUint32(i * 4, true);
    return { width: u(0), height: u(1), dpi: u(2), mode: u(3) };
  }

  // ---------------------------------------------------------- terminals

  /** @returns {number} window id; its tty traffic comes out of the take*() queues */
  createTerminal(title) {
    return this.#withBytes(this.#enc.encode(title), (p, n) => this.#ex.wlx_create_terminal(p, n)) >>> 0;
  }

  /** @returns {[number, number] | null} [cols, rows] */
  terminalSize(id) {
    if (!this.#ex.wlx_terminal_size(id)) return null;
    const v = this.#out(4);
    return [v.getUint16(0, true), v.getUint16(2, true)];
  }

  /** @param {Uint8Array} bytes what the terminal's processes wrote */
  termOutput(id, bytes) {
    // In pieces, so a huge write does not grow display.wasm's memory.
    for (let i = 0; i < bytes.length; i += CHUNK) {
      this.#withBytes(bytes.subarray(i, i + CHUNK), (p, n) => this.#ex.wlx_term_output(id, p, n));
    }
  }

  /** Every process on the terminal exited: its window goes away. */
  termHangup(id) {
    this.#ex.wlx_term_hangup(id);
  }

  // ---------------------------------------------------------- queues

  /** @returns {{id: number, bytes: Uint8Array}[]} typed into terminal `id`, already encoded */
  takeTtyInput() {
    const v = this.#out(this.#ex.wlx_take_tty_input());
    const list = [];
    for (let i = 0; i < v.byteLength; ) {
      const id = v.getUint32(i, true);
      const n = v.getUint32(i + 4, true);
      list.push({ id, bytes: new Uint8Array(v.buffer, v.byteOffset + i + 8, n).slice() });
      i += 8 + n;
    }
    return list;
  }

  /** @returns {{id: number, cols: number, rows: number}[]} */
  takeTtyResize() {
    const v = this.#out(this.#ex.wlx_take_tty_resize());
    const list = [];
    for (let i = 0; i < v.byteLength; i += 8) {
      list.push({ id: v.getUint32(i, true), cols: v.getUint16(i + 4, true), rows: v.getUint16(i + 6, true) });
    }
    return list;
  }

  /** @returns {number[]} terminals the user closed: hang up their processes */
  takeTtyClose() {
    const v = this.#out(this.#ex.wlx_take_tty_close());
    const list = [];
    for (let i = 0; i < v.byteLength; i += 4) list.push(v.getUint32(i, true));
    return list;
  }

  /** @returns {{pid: number, sig: number}[]} */
  takeKills() {
    const v = this.#out(this.#ex.wlx_take_kills());
    const list = [];
    for (let i = 0; i < v.byteLength; i += 8) list.push({ pid: v.getInt32(i, true), sig: v.getUint32(i + 4, true) });
    return list;
  }

  /** @returns {("open_launcher" | "windows_changed" | "show_keyboard")[]} */
  takeShellEvents() {
    const v = this.#out(this.#ex.wlx_take_shell_events());
    const list = [];
    for (let i = 0; i < v.byteLength; i++) list.push(SHELL_EVENTS[v.getUint8(i)]);
    return list;
  }

  /** @returns {number[]} owners that may have new events (a re-poll may find none) */
  takeWakes() {
    const v = this.#out(this.#ex.wlx_take_wakes());
    const list = [];
    for (let i = 0; i < v.byteLength; i += 4) list.push(v.getInt32(i, true));
    return list;
  }

  // ---------------------------------------------------------- window list

  /** @returns {{id: number, owner: number, title: string, focused: boolean}[]} */
  windows() {
    const v = this.#out(this.#ex.wlx_windows());
    const list = [];
    for (let i = 0; i < v.byteLength; ) {
      const n = v.getUint32(i + 12, true);
      list.push({
        id: v.getUint32(i, true),
        owner: v.getInt32(i + 4, true),
        title: this.#dec.decode(new Uint8Array(v.buffer, v.byteOffset + i + 16, n)),
        focused: v.getUint32(i + 8, true) !== 0,
      });
      i += 16 + n;
    }
    return list;
  }

  focus(id) {
    this.#ex.wlx_focus(id);
  }

  /** LNX_EV_CLOSE to an app (a second close kills it), or close a terminal. */
  close(id) {
    this.#ex.wlx_close(id);
  }

  // ---------------------------------------------------------- plumbing

  /** Copy `bytes` into wasm memory for the length of `f(ptr, len)`. */
  #withBytes(bytes, f) {
    const ex = this.#ex;
    const n = bytes.length;
    const p = ex.wlx_alloc(n) >>> 0;
    new Uint8Array(ex.memory.buffer, p, n).set(bytes);
    try {
      return f(p, n);
    } finally {
      ex.wlx_free(p, n);
    }
  }

  /** The out buffer the last call filled (valid until the next call). */
  #out(len) {
    return new DataView(this.#ex.memory.buffer, this.#ex.wlx_out_ptr() >>> 0, len);
  }
}

/**
 * The WASI preview1 functions display.wasm imports; nothing else is used.
 * @param {() => WebAssembly.Memory} memory
 */
function wasi(memory) {
  const view = () => new DataView(memory().buffer);
  const bytes = (p, n) => new Uint8Array(memory().buffer, p >>> 0, n >>> 0);
  const dec = new TextDecoder();
  const lines = { 1: "", 2: "" };
  return {
    clock_time_get: (id, _precision, out) => {
      // 0 = realtime; the others are monotonic enough as performance.now().
      const ms = id === 0 ? performance.timeOrigin + performance.now() : performance.now();
      view().setBigUint64(out >>> 0, BigInt(Math.round(ms * 1e6)), true);
      return 0;
    },
    random_get: (p, n) => {
      for (let i = 0; i < n; i += 65536) crypto.getRandomValues(bytes((p >>> 0) + i, Math.min(65536, n - i)));
      return 0;
    },
    environ_sizes_get: (count, size) => {
      view().setUint32(count >>> 0, 0, true);
      view().setUint32(size >>> 0, 0, true);
      return 0;
    },
    environ_get: () => 0,
    fd_write: (fd, iovs, iovsLen, nwritten) => {
      if (fd !== 1 && fd !== 2) return EBADF;
      const v = view();
      let text = "";
      let total = 0;
      for (let i = 0; i < iovsLen; i++) {
        const p = v.getUint32((iovs >>> 0) + i * 8, true);
        const n = v.getUint32((iovs >>> 0) + i * 8 + 4, true);
        text += dec.decode(bytes(p, n));
        total += n;
      }
      const split = (lines[fd] + text).split("\n");
      lines[fd] = split.pop();
      for (const line of split) (fd === 1 ? console.log : console.error)(`display.wasm: ${line}`);
      v.setUint32(nwritten >>> 0, total, true);
      return 0;
    },
    // Only reached by a blocking wait, which the glue never makes.
    poll_oneoff: () => ENOSYS,
    sched_yield: () => 0,
    proc_exit: (code) => {
      throw new Error(`display.wasm exited with status ${code}`);
    },
  };
}
