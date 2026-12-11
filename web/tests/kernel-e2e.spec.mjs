// The real kernel worker in headless Chromium (W1): a shell on a terminal,
// pipelines, /home/user surviving a reload, a spinning guest killed.
// Uses web/kernel/test/page.html, which posts every terminal's output.
import { expect, test } from "@playwright/test";
import { spinModule } from "../kernel/test/wasm.mjs";
import { has } from "./helpers.mjs";

const PAGE = "kernel/test/page.html";

async function open(page) {
  await page.goto(PAGE);
  await page.evaluate(() => kernel.ready);
}

/** A new terminal running /bin/sh -l, at its first prompt. */
async function shell(page) {
  return page.evaluate(async () => {
    const id = await kernel.call("openTerminal");
    if (id < 0) throw new Error(`openTerminal: ${id}`);
    await kernel.waitFor(id, "$ ");
    return id;
  });
}

const run = (page, id, line) => page.evaluate(([id, line]) => kernel.run(id, line), [id, line]);

test.beforeEach(async ({ request }) => {
  test.skip(!(await has(request, "rootfs/index.json")) || !(await has(request, "display/display.wasm")), "run scripts/web build");
});

test("a shell runs pipelines", async ({ page }) => {
  await open(page);
  expect(await page.evaluate(() => crossOriginIsolated)).toBe(true);
  const id = await shell(page);
  expect(await run(page, id, "ls /bin | wc -l")).toBe("100\n");
  expect(await run(page, id, "echo hi > f.txt; cat f.txt")).toBe("hi\n");
  expect(await run(page, id, "seq 1 5 | sort -r | head -n 2")).toBe("5\n4\n");
  expect(await run(page, id, "echo x > /bin/x")).toBe("sh: /bin/x: Operation not permitted\n");
  expect(await page.evaluate(() => kernel.fatal)).toBeNull();
});

test("/home/user survives a reload; /tmp does not", async ({ page }) => {
  await open(page);
  let id = await shell(page);
  // (Short lines: a line longer than the terminal is redrawn on a new row.)
  expect(await run(page, id, "mkdir notes; echo kept > notes/a.txt")).toBe("");
  expect(await run(page, id, "ln -s notes/a.txt l; echo x > /tmp/t")).toBe("");
  expect(await page.evaluate(() => kernel.call("flush"))).toBeNull();
  await page.reload();
  await page.evaluate(() => kernel.ready);
  id = await shell(page);
  expect(await run(page, id, "cat notes/a.txt l; ls /tmp")).toBe("kept\nkept\n");
  const list = await page.evaluate(() => kernel.call("fsList", { path: "/home/user/notes" }));
  expect(list.map((e) => [e.name, e.dir, e.size])).toEqual([["a.txt", false, 5]]);
  expect(Math.abs(list[0].mtime - Date.now())).toBeLessThan(60_000);
  // Deletions persist too.
  expect(await run(page, id, "rm -r notes l")).toBe("");
  expect(await page.evaluate(() => kernel.call("flush"))).toBeNull();
  await page.reload();
  await page.evaluate(() => kernel.ready);
  id = await shell(page);
  expect(await run(page, id, "ls")).toBe("");
});

test("a guest that spins forever is killed", async ({ page }) => {
  await open(page);
  const bytes = [...spinModule()];
  const name = await page.evaluate(async (bytes) => {
    const wasm = Uint8Array.from(bytes);
    const { manifest } = await kernel.call("inspectPackage", { bytes: wasm });
    manifest.commands = ["spin"];
    const r = await kernel.call("installPackage", { bytes: wasm, manifestJson: JSON.stringify(manifest) });
    if (!r.ok) throw new Error(r.error);
    return manifest.name;
  }, bytes);

  // ^C on the terminal: the foreground child never makes another syscall.
  const id = await shell(page);
  const spinning = (pid) => page.evaluate(async (pid) => (await kernel.call("listProcesses")).filter((p) => (pid ? p.pid === pid : p.name === "spin")).length, pid);
  await page.evaluate((id) => kernel.call("text", { text: "spin\n" }), id);
  await expect.poll(() => spinning()).toBe(1);
  await page.evaluate((id) => kernel.call("text", { text: "\x03" }), id);
  await expect.poll(() => spinning(), { timeout: 5000 }).toBe(0);
  expect(await run(page, id, "echo $?")).toBe("130\n");

  // The kill op (the task manager's).
  const pid = await page.evaluate((name) => kernel.call("launch", { app: name }), name);
  expect(pid).toBeGreaterThan(0);
  await expect.poll(() => spinning(pid)).toBe(1);
  await page.evaluate((pid) => kernel.call("kill", { pid }), pid);
  await expect.poll(() => spinning(pid), { timeout: 5000 }).toBe(0);
  expect(await run(page, id, "echo still here")).toBe("still here\n");
});
