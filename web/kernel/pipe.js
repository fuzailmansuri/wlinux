// Pipes: a 64 KiB buffer shared by counted read and write ends
// (crates/core/src/pipe.rs). The kernel worker never blocks: a call that
// would block returns null and is retried when something changes.

export const PIPE_CAP = 64 * 1024;

export class Pipe {
  constructor() {
    /** @type {Uint8Array[]} */
    this.chunks = [];
    this.size = 0;
    this.readers = 1;
    this.writers = 1;
  }

  /**
   * Up to `max` bytes; an empty array at end of file (no writer left);
   * null when it would block.
   */
  read(max) {
    if (this.size === 0 || max === 0) return this.writers === 0 || max === 0 ? new Uint8Array(0) : null;
    const n = Math.min(max, this.size);
    const out = new Uint8Array(n);
    let got = 0;
    while (got < n) {
      const c = this.chunks[0];
      const take = Math.min(c.length, n - got);
      out.set(c.subarray(0, take), got);
      got += take;
      if (take === c.length) this.chunks.shift();
      else this.chunks[0] = c.subarray(take);
    }
    this.size -= n;
    return out;
  }

  /** Free space. */
  room() {
    return Math.max(0, PIPE_CAP - this.size);
  }

  /**
   * Queues as much of `bytes` as fits: the count (0 when full), or -1
   * when no reader is left (EPIPE).
   */
  write(bytes) {
    if (this.readers === 0) return -1;
    const n = Math.min(bytes.length, this.room());
    if (n > 0) {
      this.chunks.push(bytes.slice(0, n));
      this.size += n;
    }
    return n;
  }
}
