// Drives the real kernel worker (with ?trace=tty) for the browser tests:
// window.kernel.call(op, args), .text(id), .run(id, line).
const worker = new Worker(new URL('../kernel.js?trace=tty', import.meta.url), { type: 'module' });
const waiting = new Map();
const out = new Map();
const dec = new TextDecoder();
let next = 1;

const kernel = {
  fatal: null,
  hungUp: new Set(),
  call(op, args = {}) {
    const id = next++;
    worker.postMessage({ id, op, args });
    return new Promise((resolve, reject) => waiting.set(id, { resolve, reject }));
  },
  /** Terminal `id`'s output so far, without "\r". */
  text: (id) => (out.get(id) ?? '').replaceAll('\r', ''),
  async waitFor(id, pat, from = 0, ms = 60_000) {
    const end = Date.now() + ms;
    for (;;) {
      const t = kernel.text(id).slice(from);
      if (pat instanceof RegExp ? pat.test(t) : t.includes(pat)) return t;
      if (Date.now() > end) throw new Error(`timed out waiting for ${pat}; output: ${JSON.stringify(t)}`);
      await new Promise((r) => setTimeout(r, 10));
    }
  },
  /** Types `line` and Enter; the output up to the next prompt, without escape sequences. */
  async run(id, line) {
    const from = kernel.text(id).length;
    await kernel.call('text', { text: `${line}\n` });
    const t = await kernel.waitFor(id, /\n[^]*\$ /, from);
    const rest = t.slice(t.indexOf('\n') + 1).replace(/\x1b\[[0-9;]*[A-Za-z]/g, '');
    return rest.slice(0, rest.lastIndexOf('\n') + 1);
  },
};

worker.onmessage = ({ data }) => {
  if (data.event === 'frame') worker.postMessage({ op: 'frameDone' });
  else if (data.event === 'tty') {
    if (data.hangup) kernel.hungUp.add(data.id);
    else out.set(data.id, (out.get(data.id) ?? '') + dec.decode(data.bytes));
  } else if (data.event === 'fatal') kernel.fatal = data.message;
  else if (waiting.has(data.id)) {
    const w = waiting.get(data.id);
    waiting.delete(data.id);
    if ('error' in data) w.reject(new Error(data.error));
    else w.resolve(data.result);
  }
};
worker.onerror = (e) => (kernel.fatal = `worker error: ${e.message}`);

kernel.ready = kernel.call('init', { width: 800, height: 600, dpi: 160 });
window.kernel = kernel;
