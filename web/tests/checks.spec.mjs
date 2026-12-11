// docs/WEB.md "Checks" (phase 4 is done when these pass), against the real
// kernel worker and display, through the UI like a user. Needs `scripts/web build`.
//
// Parts not delivered yet are SKIPPED with the reason, not failed:
//   needs W1  web/kernel/kernel.js (kernel worker)
//   needs W2  web/display/display.wasm (terminals and app windows)
// The isolation and offline tests need neither.
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import { BARE_PORT } from "./playwright.config.mjs";
import { boot, customSection, EMPTY_MODULE, has } from "./helpers.mjs";

const op = (page, name, args) => page.evaluate(([name, args]) => wlinux.call(name, args), [name, args]);
const windows = (page) => op(page, "listWindows");
const isolated = (page) => page.evaluate(() => crossOriginIsolated && !!navigator.serviceWorker.controller).catch(() => false);

test.describe("isolation and offline", () => {
  test("the page is crossOriginIsolated (server headers)", async ({ page }) => {
    await page.goto("./");
    await expect.poll(() => isolated(page)).toBe(true);
  });

  test("on a plain static host the service worker isolates the page", async ({ page }) => {
    await page.goto(`http://127.0.0.1:${BARE_PORT}/`);
    await expect.poll(() => isolated(page)).toBe(true); // after the one first-visit reload
    expect(await page.evaluate(() => typeof SharedArrayBuffer)).toBe("function");
  });

  test("the app shell works offline after one visit", async ({ page, context }) => {
    await page.goto(`http://127.0.0.1:${BARE_PORT}/`);
    await expect.poll(() => isolated(page)).toBe(true);
    await expect(page.locator("#home .clock")).toBeVisible();
    await page.waitForTimeout(1000); // the worker stores responses in the background
    await context.setOffline(true);
    // Really offline: a file this page never fetched cannot be had.
    expect(await page.evaluate(() => fetch("icons/icon-512.png").then(() => "fetched", () => "failed"))).toBe("failed");
    await page.reload();
    await expect(page.locator("#home .clock")).toBeVisible();
    await expect.poll(() => isolated(page)).toBe(true);
  });
});

test.describe("with the kernel", () => {
  test.beforeEach(async ({ request }) => {
    test.skip(!(await has(request, "kernel/kernel.js")), "needs W1: web/kernel/kernel.js");
    test.skip(!(await has(request, "rootfs/index.json")), "run scripts/web build first");
  });

  test("the launcher shows the six apps", async ({ page }) => {
    await boot(page);
    const names = (await op(page, "listApps")).map((a) => a.name).sort();
    expect(names).toEqual(["brookbend", "coreutils", "huekeeper", "imgview", "paint", "sh"]);
    await page.getByRole("button", { name: "All apps" }).click();
    await expect(page.getByRole("dialog", { name: "All apps" }).locator(".tile .label"))
      .toHaveText(["Terminal", "Files", "Settings", "Brookbend", "Hue Keeper", "Images", "Paint"]);
    await page.getByRole("button", { name: "Close" }).click();
    await page.locator('#home .pinned [data-tile="@settings"]').click();
    await expect(page.locator("#settings [data-app]")).toHaveCount(6);
  });

  test("a file written in /home/user survives a reload", async ({ page }) => {
    await boot(page);
    await page.locator('#home .pinned [data-tile="@files"]').click();
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Upload files" }).click();
    await (await chooser).setFiles({ name: "kept.txt", mimeType: "text/plain", buffer: Buffer.from("still here\n") });
    await expect(page.locator('#files [data-name="kept.txt"]')).toBeVisible();
    await page.evaluate(() => wlinux.call("flush")); // answers once the write is in IndexedDB
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("data-status", "ready", { timeout: 60_000 });
    await page.locator('#home .pinned [data-tile="@files"]').click();
    await page.getByRole("button", { name: "Open kept.txt" }).click();
    await expect(page.locator("#files pre")).toHaveText("still here\n");
  });

  test("a sideloaded .wasm shows its permission prompt and installs", async ({ page }) => {
    await boot(page);
    // A real WASI program (userland/hello) with a wlinux.manifest custom section appended.
    const hello = new URL("../../target/wasm32-wasip1/release/hello.wasm", import.meta.url);
    const module = fs.existsSync(hello) ? fs.readFileSync(hello) : Buffer.from(EMPTY_MODULE);
    const manifest = `name = "hello-web"\ntitle = "Hello web"\nversion = "1.0.0"\nkind = "cli"\ncommands = ["hello-web"]\nlauncher = false\n\n[grants]\nfs = [{ path = "/home/user", mode = "rw" }]\ngfx = false\nproc = false\nsystem = false\n`;
    const pkg = Buffer.concat([module, customSection("wlinux.manifest", manifest)]);

    await page.locator('#home .pinned [data-tile="@settings"]').click();
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: /Install a package/ }).click();
    await (await chooser).setFiles({ name: "hello-web.wasm", mimeType: "application/wasm", buffer: pkg });
    const screen = page.locator("#sideload");
    await expect(screen.getByRole("heading", { name: "Hello web" })).toBeVisible();
    await expect(screen.getByRole("switch", { name: /Files in \/home\/user/ })).toContainText("Read and change");
    await screen.getByRole("button", { name: "Install" }).click();
    await expect(screen.getByRole("status")).toHaveText("Hello web is installed. Run it in the Terminal: hello-web");
    await screen.getByRole("button", { name: "Done" }).click();
    await expect(page.locator('#settings [data-app="hello-web"]')).toContainText("Can use: /home/user (read-write)");
    await expect(page.getByRole("button", { name: "Uninstall Hello web" })).toBeVisible();
  });

  test.describe("with the display", () => {
    test.beforeEach(async ({ request }) => {
      test.skip(!(await has(request, "display/display.wasm")), "needs W2: web/display/display.wasm");
    });

    test("a terminal runs ls /bin | wc -l (100) and echo hi > f; cat f", async ({ page }) => {
      await boot(page);
      await page.locator('#home .pinned [data-tile="@terminal"]').click();
      await expect(page.locator("#display")).toHaveClass(/active/);
      await expect.poll(async () => (await windows(page)).some((w) => w.owner === 0)).toBe(true); // a terminal
      // Typed like a hardware keyboard; output that cannot be read off the canvas goes to files.
      await page.keyboard.type("cd /home/user; ls /bin | wc -l > n.txt; echo hi > f; cat f > g\n");
      const read = (path) => page.evaluate(async (path) => new TextDecoder().decode(await wlinux.call("fsRead", { path })), path).catch(() => null);
      await expect.poll(() => read("/home/user/g"), { timeout: 60_000 }).toBe("hi\n");
      expect((await read("/home/user/n.txt")).trim()).toBe("100");
      // And through the Files page.
      const hide = page.getByRole("button", { name: "Hide keyboard" }); // up only if the terminal asked for it
      if (await hide.isVisible()) await hide.click();
      await page.locator("#display").getByRole("button", { name: "Home" }).click();
      await page.locator('#home .pinned [data-tile="@files"]').click();
      await page.getByRole("button", { name: "Open n.txt" }).click();
      await expect(page.locator("#files pre")).toHaveText(/^\s*100\s*$/);
    });

    test("Brookbend opens, a tap changes its move count, desktop mode keeps the game's state", async ({ page }) => {
      await boot(page);
      await page.getByRole("button", { name: "All apps" }).click();
      await page.locator('[data-tile="brookbend"]').click();
      await expect(page.locator("#display")).toHaveClass(/active/);
      await expect.poll(async () => (await windows(page)).find((w) => w.title === "Brookbend")?.id ?? 0, { timeout: 60_000 }).toBeGreaterThan(0);
      const win = (await windows(page)).find((w) => w.title === "Brookbend");
      const canvas = page.locator("#display canvas");
      const box = await canvas.boundingBox();
      // The game area, below the phone-mode status bar.
      const game = { x: box.x + box.width * 0.1, y: box.y + box.height * 0.2, width: box.width * 0.8, height: box.height * 0.6 };
      const shot = () => page.screenshot({ clip: game });
      await page.waitForTimeout(1000); // first frame
      const before = await shot();

      // A tap on a tile turns it (one move); a stone does not, so try a few tiles.
      let changed = false;
      for (const [fx, fy] of [[0.5, 0.5], [0.35, 0.45], [0.65, 0.55], [0.4, 0.6], [0.6, 0.4]]) {
        await page.touchscreen.tap(box.x + box.width * fx, box.y + box.height * fy);
        await page.waitForTimeout(500);
        if (!(await shot()).equals(before)) {
          changed = true;
          break;
        }
      }
      expect(changed).toBe(true);
      const played = await shot();
      const pid = win.owner;

      // Desktop mode on and off again: same process, same window, same board.
      const setDesktop = async (on) => {
        await page.locator("#display").getByRole("button", { name: "Home" }).click();
        await page.locator('#home .pinned [data-tile="@settings"]').click();
        const toggle = page.getByRole("switch", { name: /Desktop mode/ });
        if ((await toggle.getAttribute("aria-checked")) !== String(on)) await toggle.click();
        await expect(toggle).toHaveAttribute("aria-checked", String(on));
        await page.locator("#settings").getByRole("button", { name: "Back" }).click();
        await page.getByRole("button", { name: "Running apps" }).click();
        await page.getByRole("button", { name: "Switch to Brookbend" }).click();
        await expect(page.locator("#display")).toHaveClass(/active/);
      };
      await setDesktop(true);
      expect(await op(page, "isDesktopMode")).toBe(true);
      await expect(page.locator("#display")).toHaveClass(/desktop/);
      expect((await windows(page)).find((w) => w.id === win.id)?.owner).toBe(pid);
      expect((await op(page, "listProcesses")).some((p) => p.pid === pid)).toBe(true);
      await setDesktop(false);
      await page.waitForTimeout(1000);
      expect((await shot()).equals(played)).toBe(true);
    });
  });
});
