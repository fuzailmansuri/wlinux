// The kernel worker (W1's web/kernel/kernel.js), spoken to only through the op
// protocol of docs/WEB.md: requests {id, op, args}, answers {id, result} or
// {id, error}, and pushed {event, ...} messages.

export class Kernel {
  /** @param {(msg: {event: string}) => void} onEvent frame and shell events */
  constructor(url, onEvent) {
    this.pending = new Map();
    this.nextId = 1;
    this.failure = null;
    this.worker = new Worker(url, { type: "module" });
    this.worker.onmessage = ({ data }) => {
      if (data.event === "fatal") this.fail(new Error(String(data.message))); // the kernel stopped answering
      if (data.event) return onEvent(data);
      const p = this.pending.get(data.id);
      if (!p) return;
      this.pending.delete(data.id);
      if ("error" in data) p.reject(new Error(String(data.error)));
      else p.resolve(parse(data.result));
    };
    // A worker that fails to load (missing file, syntax error) only reports here.
    this.worker.onerror = (e) => {
      e.preventDefault();
      this.fail(new Error(e.message || "the kernel worker could not start"));
      onEvent({ event: "failed", message: this.failure.message });
    };
  }

  /** Every pending and later call fails with `error`. */
  fail(error) {
    this.failure = error;
    for (const p of this.pending.values()) p.reject(error);
    this.pending.clear();
  }

  /** Sends an op; resolves with its result. `transfer` lists ArrayBuffers to move, not copy. */
  call(op, args = {}, transfer = []) {
    if (this.failure) return Promise.reject(this.failure);
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.worker.postMessage({ id, op, args }, transfer);
    });
  }

  /** A message that has no answer ({op: "frameDone"}). */
  post(msg) {
    this.worker.postMessage(msg);
  }
}

/** The JNI surface answers with JSON strings; accept them as well as plain values. */
function parse(result) {
  if (typeof result !== "string" || !/^\s*[[{]/.test(result)) return result;
  try {
    return JSON.parse(result);
  } catch {
    return result;
  }
}
