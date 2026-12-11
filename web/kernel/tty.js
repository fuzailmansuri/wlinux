// A terminal: the line discipline (abi/lnx_tty.h) between a sink (the
// display's terminal window) and the processes of one session. Port of
// crates/core/src/tty.rs; signals are left to the caller.

/** Input waiting for readers, and the line being edited, are capped like a tty buffer. */
export const MAX_INPUT = 64 * 1024;
export const MAX_LINE = 4096;

const EMPTY = new Uint8Array(0);

/**
 * @typedef {{output(bytes: Uint8Array): void, hangup(): void}} TtySink
 */

export class Tty {
  /** @param {TtySink} sink */
  constructor(sink, cols, rows) {
    this.sink = sink;
    this.raw = false;
    this.cols = cols;
    this.rows = rows;
    /** Cooked mode: the line being edited (bytes). @type {number[]} */
    this.line = [];
    /** Input ready for readers, one chunk per line in cooked mode; an empty chunk is end of file. @type {Uint8Array[]} */
    this.input = [];
    /** The window was closed: reads see EOF, output is dropped. */
    this.closed = false;
    /** sink.hangup() was called. */
    this.hungUp = false;
    this.leader = 0;
    this.fg = 0;
    /** Live processes whose controlling terminal this is. */
    this.procs = 0;
  }

  setRaw(raw) {
    if (raw && !this.raw && this.line.length) {
      this.input.push(Uint8Array.from(this.line));
      this.line = [];
    }
    this.raw = raw;
  }

  /** Guest output. Cooked mode translates "\n" to "\r\n" like ONLCR. */
  write(bytes) {
    if (this.closed) return;
    if (this.raw || !bytes.includes(10)) {
      this.sink.output(bytes);
      return;
    }
    let nl = 0;
    for (const b of bytes) if (b === 10) nl++;
    const out = new Uint8Array(bytes.length + nl);
    let j = 0;
    for (const b of bytes) {
      if (b === 10) out[j++] = 13;
      out[j++] = b;
    }
    this.sink.output(out);
  }

  /**
   * Typed input. Echoes through the sink; returns the pid to send SIGINT
   * to (the foreground process, when it is not the session leader), or 0.
   */
  type(bytes) {
    if (this.closed || bytes.length === 0) return 0;
    const full = this.input.reduce((n, c) => n + c.length + 1, 0) >= MAX_INPUT;
    const echo = [];
    let sigint = 0;
    if (this.raw) {
      if (!full) this.input.push(bytes.slice());
    } else {
      for (const b of bytes) {
        // When full, keys that queue nothing still work (Ctrl-C).
        if (full && b !== 0x03 && b !== 0x7f && b !== 0x08 && b !== 0x15) continue;
        const pid = this.#cooked(b, echo);
        if (pid) sigint = pid;
      }
    }
    if (echo.length) this.sink.output(Uint8Array.from(echo));
    return sigint;
  }

  #cooked(b, echo) {
    if (this.line.length >= MAX_LINE && ![13, 10, 0x7f, 0x08, 0x15, 0x03, 0x04].includes(b)) return 0;
    switch (b) {
      case 13:
      case 10:
        this.line.push(10);
        this.input.push(Uint8Array.from(this.line));
        this.line = [];
        echo.push(13, 10);
        break;
      case 0x7f:
      case 0x08: {
        const w = popChar(this.line);
        for (let k = 0; k < w; k++) echo.push(8, 32, 8);
        break;
      }
      case 0x15:
        for (let w; (w = popChar(this.line)); ) for (let k = 0; k < w; k++) echo.push(8, 32, 8);
        break;
      case 0x03:
        this.line = [];
        echo.push(0x5e, 0x43, 13, 10); // ^C
        if (this.fg !== this.leader) return this.fg;
        break;
      case 0x04:
        // Pending text goes out without a newline; on an empty line this
        // queues the empty end-of-file marker.
        this.input.push(Uint8Array.from(this.line));
        this.line = [];
        break;
      default:
        if (b < 0x20 && b !== 9) {
          this.line.push(b);
          echo.push(0x5e, b + 0x40);
        } else {
          this.line.push(b);
          echo.push(b);
        }
    }
    return 0;
  }

  /** Up to `max` bytes; an empty array at end of file; null when it would block. */
  read(max) {
    const chunk = this.input[0];
    if (!chunk) return this.closed ? EMPTY : null;
    if (chunk.length === 0) {
      this.input.shift();
      return EMPTY;
    }
    if (max === 0) return EMPTY;
    const n = Math.min(max, chunk.length);
    const out = chunk.slice(0, n);
    if (n === chunk.length) this.input.shift();
    else this.input[0] = chunk.subarray(n);
    return out;
  }

  /** poll_oneoff readiness for reading: [nbytes, flags] or null. */
  pollRead() {
    if (this.input.length) return [this.input[0].length, 0];
    if (this.closed) return [0, 1];
    return null;
  }

  resize(cols, rows) {
    this.cols = cols;
    this.rows = rows;
  }
}

/** Removes the last (UTF-8) character; returns the columns its echo used (0 if none). */
function popChar(line) {
  if (!line.length) return 0;
  let b = line.pop();
  while ((b & 0xc0) === 0x80 && line.length) b = line.pop();
  return b < 0x20 && b !== 9 ? 2 : 1;
}
