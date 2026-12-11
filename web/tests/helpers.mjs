// Shared by the specs.
import { expect } from "@playwright/test";
import { fileURLToPath } from "node:url";

export const FAKE_KERNEL = fileURLToPath(new URL("fake-kernel.js", import.meta.url));

/** Serve web/tests/fake-kernel.js as kernel/kernel.js. Service workers are blocked
 *  (routes do not see requests a service worker answers); the server's headers isolate. */
export async function useFakeKernel(page) {
  await page.route("**/kernel/kernel.js", (route) => route.fulfill({
    path: FAKE_KERNEL,
    headers: {
      "Content-Type": "text/javascript",
      "Cross-Origin-Embedder-Policy": "require-corp",
      "Cross-Origin-Opener-Policy": "same-origin",
    },
  }));
}

/** Opens the app and waits until the kernel answered init. */
export async function boot(page, path = "./") {
  await page.goto(path);
  await expect(page.locator("html")).toHaveAttribute("data-status", "ready", { timeout: 60_000 });
}

/** The ops the fake kernel received, optionally only those named `op`. */
export async function opLog(page, op) {
  const log = await page.evaluate(() => wlinux.call("__log"));
  return op ? log.filter((e) => e.op === op) : log;
}

/** Whether the server has `path` (a part another builder has not delivered yet may be missing). */
export async function has(request, path) {
  return (await request.head(path)).ok();
}

/** A WebAssembly custom section: id 0, size, name, payload. */
export function customSection(name, payload) {
  const enc = new TextEncoder();
  const body = [...leb(enc.encode(name).length), ...enc.encode(name), ...enc.encode(payload)];
  return Uint8Array.from([0, ...leb(body.length), ...body]);
}

function leb(n) {
  const out = [];
  do {
    let b = n & 0x7f;
    n >>>= 7;
    if (n) b |= 0x80;
    out.push(b);
  } while (n);
  return out;
}

/** The smallest valid module: magic and version. */
export const EMPTY_MODULE = Uint8Array.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);
