// Runs the whole kernel (System) under Node: guest workers on worker_threads,
// the real display.wasm, the rootfs from web/rootfs (scripts/web build).
import fs from 'node:fs';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { Worker } from 'node:worker_threads';
import { System } from '../system.js';

const here = (p) => new URL(p, import.meta.url);
export const ROOT = fileURLToPath(here('../../../'));
const GUEST = here('../guest.js').href;

// Node's fetch has no file: URLs.
const netFetch = globalThis.fetch;
globalThis.fetch = async (url) => {
  const u = new URL(url);
  if (u.protocol !== 'file:') return netFetch(url);
  try {
    return new Response(await readFile(fileURLToPath(u)));
  } catch {
    return new Response('not found', { status: 404 });
  }
};

/** A guest worker as the kernel sees a Worker. */
export function nodeWorker(name) {
  const w = new Worker(here('./node-worker.mjs'), { workerData: { url: GUEST }, name });
  const o = {
    onmessage: null,
    onerror: null,
    postMessage: (m, t) => w.postMessage(m, t),
    terminate: () => void w.terminate(),
  };
  w.on('message', (data) => o.onmessage?.({ data }));
  w.on('error', (e) => o.onerror?.({ message: String(e?.stack ?? e) }));
  return o;
}

export const haveRootfs = () => fs.existsSync(here('../../rootfs/index.json')) && fs.existsSync(here('../../display/display.wasm'));

/** A booted System with terminal output collected per window id. */
export async function boot() {
  const events = [];
  const out = new Map();
  const hungUp = new Set();
  const sys = new System({
    post: (m) => {
      if (m.event === 'tty') {
        if (m.hangup) hungUp.add(m.id);
        else out.set(m.id, (out.get(m.id) ?? '') + new TextDecoder().decode(m.bytes));
      } else {
        events.push(m);
        if (m.event === 'frame') queueMicrotask(() => sys.frameDone());
      }
    },
    newWorker: nodeWorker,
    persist: false,
    traceTty: true,
  });
  await sys.op('init', { width: 1000, height: 700, dpi: 160 });
  const text = (id) => (out.get(id) ?? '').replaceAll('\r', '');
  return {
    sys,
    events,
    text,
    hungUp,
    /** Waits until terminal `id`'s output after `from` contains `pat`. */
    async waitFor(id, pat, from = 0, ms = 60_000) {
      const end = Date.now() + ms;
      for (;;) {
        const t = text(id).slice(from);
        if (pat instanceof RegExp ? pat.test(t) : t.includes(pat)) return t;
        if (Date.now() > end) throw new Error(`timed out waiting for ${pat}; output: ${JSON.stringify(t)}`);
        await new Promise((r) => setTimeout(r, 10));
      }
    },
    /**
     * Types `line` and Enter; returns the output after Enter's line break up
     * to the next prompt, without escape sequences. (The line editor redraws
     * the prompt on every key, so only output after the line break counts.)
     */
    async run(id, line) {
      const from = text(id).length;
      await sys.op('text', { text: `${line}\n` });
      const t = await this.waitFor(id, /\n[^]*\$ /, from);
      const rest = t.slice(t.indexOf('\n') + 1).replace(/\x1b\[[0-9;]*[A-Za-z]/g, '');
      return rest.slice(0, rest.lastIndexOf('\n') + 1);
    },
    /** Kills every process and ends the render loop, so Node can exit. */
    async stop() {
      for (const p of sys.kernel.processes()) sys.kernel.kill(p.pid, 9);
      const end = Date.now() + 5000;
      while (sys.kernel.processes().length && Date.now() < end) await new Promise((r) => setTimeout(r, 20));
      sys.display = null;
      clearTimeout(sys.renderTimer);
    },
  };
}
