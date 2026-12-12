// The shell UI on its own, against web/tests/fake-kernel.js: runs without W1's
// kernel or W2's display. Needs `scripts/web build` (rootfs/index.json, licenses.txt).
import { expect, test } from "@playwright/test";
import { boot, EMPTY_MODULE, opLog, useFakeKernel } from "./helpers.mjs";

test.use({ serviceWorkers: "block" });
test.beforeEach(async ({ page }) => {
  await useFakeKernel(page);
  await boot(page);
});

const fake = (page, op, args) => page.evaluate(([op, args]) => wlinux.call(op, args), [op, args]);

test("home: clock, pinned tiles and All apps", async ({ page }) => {
  const home = page.locator("#home");
  await expect(home.locator(".clock")).toHaveText(/\d:\d\d/);
  await expect(home.locator(".pinned .label")).toHaveText(["Terminal", "Files", "Settings"]);

  await home.getByRole("button", { name: "All apps" }).click();
  const drawer = page.getByRole("dialog", { name: "All apps" });
  // Built-in tiles, then launcher = true apps by title (not coreutils or sh).
  await expect(drawer.locator(".tile .label")).toHaveText(["Terminal", "Files", "Settings", "Brookbend", "Hue Keeper", "Images", "Paint"]);
  await drawer.getByRole("searchbox").fill("pai");
  await expect(drawer.locator(".tile .label")).toHaveText(["Paint"]);
  // Long-press (right-click with a mouse) pins.
  await drawer.locator('[data-tile="paint"]').click({ button: "right" });
  await expect(page.locator("#toast")).toHaveText("Paint pinned");
  await drawer.getByRole("button", { name: "Close" }).click();
  await expect(home.locator(".pinned .label")).toHaveText(["Terminal", "Files", "Settings", "Paint"]);
  await page.reload();
  await expect(page.locator("#home .pinned .label")).toHaveText(["Terminal", "Files", "Settings", "Paint"]);
});

test("display: surface size, frames, keyboard, text, touch and extra keys", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@terminal"]').click();
  const display = page.locator("#display");
  await expect(display).toHaveClass(/active/);
  expect((await opLog(page, "openTerminal")).length).toBe(1);

  // show_keyboard (the fake sends it with a terminal): extra keys up, text sink focused.
  await expect(page.getByRole("toolbar", { name: "Extra keys" })).toBeVisible();
  await expect(page.locator(".text-sink")).toBeFocused();

  // Surface = canvas CSS size x min(devicePixelRatio = 3, 2); dpi = 160 x 2.
  const canvas = display.locator("canvas");
  await expect.poll(async () => {
    const box = await canvas.boundingBox();
    const sizes = [...await opLog(page, "init"), ...await opLog(page, "resize")].map((e) => e.args);
    const last = sizes.at(-1);
    const drawn = await canvas.evaluate((c) => [c.width, c.height]);
    return [last.width, last.height, last.dpi, ...drawn].join() === [Math.round(box.width * 2), Math.round(box.height * 2), 320, Math.round(box.width * 2), Math.round(box.height * 2)].join();
  }).toBe(true);
  // The frame is drawn: the fake paints window 1 as rgb(0x17, 0x5f, 0x3a).
  await expect.poll(() => canvas.evaluate((c) => [...c.getContext("2d").getImageData(5, 5, 1, 1).data].join())).toBe("23,95,58,255");

  // Hardware keys: key events by KeyboardEvent.code, printable ones also as text.
  await page.keyboard.type("ls");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Control+c");
  // A soft keyboard or IME: text with no key events.
  await page.keyboard.insertText("héllo");
  // Sticky Ctrl from the extra keys turns the next character into a chord.
  await page.getByRole("button", { name: "Ctrl, applies to the next key" }).click();
  await page.keyboard.type("d");
  await page.getByRole("button", { name: "Escape" }).click();
  await page.getByRole("button", { name: "Pipe" }).click();
  await expect.poll(async () => (await opLog(page, "text")).map((e) => e.args.text).join("")).toBe("lshéllo|");
  const keys = (await opLog(page, "key")).filter((e) => e.args.down).map((e) => `${e.args.code}/${e.args.mods}`);
  expect(keys).toEqual(["KeyL/0", "KeyS/0", "Enter/0", "ControlLeft/2", "KeyC/2", "KeyD/2", "Escape/0"]);

  // A soft keyboard's Backspace deletes the sink's placeholder: the Backspace key.
  await page.locator(".text-sink").evaluate((el) => {
    el.value = "";
    el.dispatchEvent(new InputEvent("input", { inputType: "deleteContentBackward" }));
  });
  await expect.poll(async () => (await opLog(page, "key")).at(-1).args.code).toBe("Backspace");

  // Touch, in surface pixels, with small pointer ids.
  const box = await canvas.boundingBox();
  await page.touchscreen.tap(box.x + 100, box.y + 150);
  await expect.poll(async () => (await opLog(page, "touch")).map((e) => `${e.args.action}:${e.args.pointer}`).join()).toBe("0:0,2:0");
  const down = (await opLog(page, "touch"))[0].args;
  expect(down.x).toBeCloseTo(200, 0);
  expect(down.y).toBeCloseTo(300, 0);
  // The fake draws a white square where it was touched.
  await expect.poll(() => canvas.evaluate((c) => [...c.getContext("2d").getImageData(200, 300, 1, 1).data].join())).toBe("255,255,255,255");

  // Wheel: dy > 0 scrolls down, in surface pixels.
  await canvas.evaluate((c) => c.addEventListener("wheel", (e) => (window.lastWheel = e.deltaY)));
  await page.mouse.move(box.x + 50, box.y + 50);
  await page.mouse.wheel(0, 30);
  await expect.poll(async () => (await opLog(page, "scroll")).length).toBe(1);
  const deltaY = await page.evaluate(() => window.lastWheel); // device emulation rescales it
  expect(deltaY).toBeGreaterThan(0);
  expect((await opLog(page, "scroll"))[0].args.dy).toBeCloseTo(deltaY * 2, 3);

  // Hide the keyboard, go home; the terminal keeps running in the task switcher.
  await page.getByRole("button", { name: "Hide keyboard" }).click();
  await expect(page.getByRole("toolbar", { name: "Extra keys" })).toBeHidden();
  await display.getByRole("button", { name: "Home" }).click();
  await expect(page.locator("#home")).toHaveClass(/active/);
  await page.getByRole("button", { name: "Running apps" }).click();
  const tasks = page.getByRole("dialog", { name: "Running" });
  await expect(tasks.locator(".task")).toHaveCount(1);
  await expect(tasks.locator(".task")).toContainText("Terminal");
  await tasks.getByRole("button", { name: "Switch to Terminal" }).click();
  await expect(display).toHaveClass(/active/);
  expect((await opLog(page, "focusWindow")).at(-1).args).toEqual({ id: 1 });
});

test("display: soft-keyboard chords, pasted line ends, repaint when shown again", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@terminal"]').click();
  const sink = page.locator(".text-sink");
  await expect(sink).toBeFocused();

  // iOS soft keyboards leave KeyboardEvent.code empty: sticky Ctrl + "c" is a whole Ctrl+C press.
  await page.getByRole("button", { name: "Ctrl, applies to the next key" }).click();
  await sink.evaluate((el) => {
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "c", code: "", bubbles: true, cancelable: true }));
    el.dispatchEvent(new KeyboardEvent("keyup", { key: "c", code: "", bubbles: true, cancelable: true }));
  });
  const keys = async () => (await opLog(page, "key")).map((e) => `${e.args.code}/${e.args.down ? "down" : "up"}/${e.args.mods}`);
  await expect.poll(keys).toEqual(["KeyC/down/2", "KeyC/up/2"]);
  expect(await opLog(page, "text")).toEqual([]);

  // Pasted CRLF text: one Enter per line break, no stray CR.
  await sink.evaluate((el) => {
    const data = new DataTransfer();
    data.setData("text/plain", "a\r\nb");
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await expect.poll(async () => (await opLog(page, "text")).map((e) => e.args.text)).toEqual(["a", "b"]);
  expect((await keys()).slice(2)).toEqual(["Enter/down/0", "Enter/up/0"]);

  // A canvas whose contents the browser dropped while hidden is painted again from the last frame.
  const canvas = page.locator("#display canvas");
  const pixel = () => canvas.evaluate((c) => [...c.getContext("2d").getImageData(5, 5, 1, 1).data].join());
  await expect.poll(pixel).toBe("23,95,58,255");
  const cleared = await canvas.evaluate((c) => {
    const ctx = c.getContext("2d");
    ctx.clearRect(0, 0, c.width, c.height);
    return [...ctx.getImageData(5, 5, 1, 1).data].join();
  });
  expect(cleared).toBe("0,0,0,0");
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  expect(await pixel()).toBe("23,95,58,255");
});

test("display: phone mode goes home when the last window closes", async ({ page }) => {
  await page.getByRole("button", { name: "All apps" }).click();
  await page.locator('[data-tile="brookbend"]').click();
  await expect(page.locator("#display")).toHaveClass(/active/);
  expect((await opLog(page, "launch")).map((e) => e.args.app)).toEqual(["brookbend"]);
  await expect.poll(() => fake(page, "listWindows")).toHaveLength(1);
  await fake(page, "closeWindow", { id: 1 });
  await expect(page.locator("#home")).toHaveClass(/active/);
});

test("settings: desktop mode, app list, licences; desktop-mode app grid", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@settings"]').click();
  const settings = page.locator("#settings");
  await expect(settings).toHaveClass(/active/);
  // The six bundled apps, none of them uninstallable.
  await expect(settings.locator("[data-app]")).toHaveCount(6);
  await expect(settings.getByRole("button", { name: /^Uninstall/ })).toHaveCount(0);
  await expect(settings.locator('[data-app="paint"]')).toContainText("Can use: /home/user (read-write), windows");

  const toggle = settings.getByRole("switch", { name: /Desktop mode/ });
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  expect((await opLog(page, "setDesktopMode")).at(-1).args).toEqual({ desktop: true });

  await settings.getByRole("button", { name: /Licences/ }).click();
  await expect(settings.locator("pre")).toContainText("Frederic Cambus");
  await settings.getByRole("button", { name: "Back" }).click();
  await settings.getByRole("button", { name: "Back" }).click();
  await expect(page.getByRole("img", { name: "Desktop mode is on" })).toBeVisible();

  // Desktop mode: the floating buttons sit above the taskbar; its apps button opens the grid.
  await page.locator('#home .pinned [data-tile="@terminal"]').click();
  await expect(page.locator("#display")).toHaveClass(/desktop/);
  await fake(page, "__shell", { name: "open_launcher" });
  const grid = page.getByRole("dialog", { name: "Apps" });
  await expect(grid.locator(".tile .label")).toHaveText(["Terminal", "Brookbend", "Hue Keeper", "Images", "Paint"]);
  await grid.locator('[data-tile="paint"]').click();
  await expect(grid).toBeHidden();
  expect((await opLog(page, "launch")).map((e) => e.args.app)).toEqual(["paint"]);
});

test("sideload: permission review, reduced grants, install and uninstall", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@settings"]').click();
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: /Install a package/ }).click();
  await (await chooser).setFiles({ name: "demo.wasm", mimeType: "application/wasm", buffer: Buffer.from(EMPTY_MODULE) });

  const screen = page.locator("#sideload");
  await expect(screen).toHaveClass(/active/);
  await expect(screen.getByRole("heading", { name: "Demo" })).toBeVisible();
  const files = screen.getByRole("switch", { name: /Files in \/home\/user/ });
  await expect(files).toContainText("Read and change");
  await screen.getByRole("checkbox", { name: "Allow changes" }).click();
  await expect(files).toContainText("Read only");
  await expect(screen.getByRole("switch", { name: /Windows/ })).toHaveAttribute("aria-checked", "true");
  await screen.getByRole("switch", { name: /Programs/ }).click();
  await screen.getByRole("button", { name: "Install" }).click();
  await expect(screen.getByRole("status")).toHaveText("Demo is installed. Find it in All apps.");

  const install = (await opLog(page, "installPackage"))[0].args;
  expect(install.bytes).toBe(EMPTY_MODULE.length);
  expect(JSON.parse(install.manifestJson).grants).toEqual({ fs: [{ path: "/home/user", mode: "ro" }], gfx: true, proc: false, system: false });

  await screen.getByRole("button", { name: "Done" }).click();
  const settings = page.locator("#settings");
  await expect(settings).toHaveClass(/active/);
  await settings.getByRole("button", { name: "Uninstall Demo" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Uninstall" }).click();
  await expect(settings.locator('[data-app="demo"]')).toHaveCount(0);

  // Not a module: the kernel's error is shown.
  const chooser2 = page.waitForEvent("filechooser");
  await settings.getByRole("button", { name: /Install a package/ }).click();
  await (await chooser2).setFiles({ name: "notes.wasm", mimeType: "application/wasm", buffer: Buffer.from("hello") });
  await expect(screen.getByRole("status")).toHaveText("This is not a WebAssembly module.");
});

test("sideload: built-in names are refused; replacing and commands are shown", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@settings"]').click();
  const settings = page.locator("#settings");
  const screen = page.locator("#sideload");
  const sideload = async (manifest) => {
    if (manifest) await fake(page, "__nextManifest", { manifest });
    const chooser = page.waitForEvent("filechooser");
    await settings.getByRole("button", { name: /Install a package/ }).click();
    await (await chooser).setFiles({ name: "pkg.wasm", mimeType: "application/wasm", buffer: Buffer.from(EMPTY_MODULE) });
    await expect(screen).toHaveClass(/active/);
  };
  const back = () => screen.getByRole("button", { name: /Done|Cancel/ }).click();

  // A package named like the built-in shell would replace it, and could then not be uninstalled.
  const sh = { name: "sh", title: "Shell", version: "9.9", kind: "cli", commands: ["sh"], launcher: false, grants: { fs: [], gfx: false, proc: false, system: false } };
  await sideload(sh);
  await expect(screen.getByRole("status")).toHaveText("Not installed: sh is the name of a built-in app.");
  await expect(screen.getByRole("button", { name: "Install" })).toHaveCount(0);
  expect(await opLog(page, "installPackage")).toEqual([]);
  await back();

  // The commands it adds are listed; a second install says what it replaces.
  await sideload();
  await expect(screen).toContainText("Terminal commands it adds: demo");
  await expect(screen).not.toContainText("It replaces");
  await screen.getByRole("button", { name: "Install" }).click();
  await expect(screen.getByRole("status")).toHaveText("Demo is installed. Find it in All apps.");
  await back();
  await sideload();
  await expect(screen).toContainText("It replaces the installed Demo 0.1.0.");
});

test("files: new folder, upload, view, rename, download, delete", async ({ page }) => {
  await page.locator('#home .pinned [data-tile="@files"]').click();
  const files = page.locator("#files");
  await expect(files.getByRole("heading", { name: "Home" })).toBeVisible();
  await expect(files).toContainText("This folder is empty.");

  await files.getByRole("button", { name: "New folder" }).click();
  await page.getByRole("dialog").getByRole("textbox", { name: "Name" }).fill("docs");
  await page.getByRole("dialog").getByRole("button", { name: "OK" }).click();
  await expect(files.locator('[data-name="docs"]')).toContainText("Folder");

  const chooser = page.waitForEvent("filechooser");
  await files.getByRole("button", { name: "Upload files" }).click();
  await (await chooser).setFiles({ name: "note.txt", mimeType: "text/plain", buffer: Buffer.from("hello web\n") });
  await expect(files.locator('[data-name="note.txt"]')).toContainText("10 B");

  await files.getByRole("button", { name: "Open note.txt" }).click();
  await expect(files.locator("pre")).toHaveText("hello web\n");
  await files.getByRole("button", { name: "Back" }).click();

  await files.getByRole("button", { name: "Actions for note.txt" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Rename" }).click();
  await page.getByRole("dialog").getByRole("textbox", { name: "Name" }).fill("renamed.txt");
  await page.getByRole("dialog").getByRole("button", { name: "OK" }).click();
  await expect(files.locator('[data-name="renamed.txt"]')).toBeVisible();
  expect((await opLog(page, "fsRename"))[0].args).toEqual({ from: "/home/user/note.txt", to: "/home/user/renamed.txt" });

  await files.getByRole("button", { name: "Actions for renamed.txt" }).click();
  const download = page.waitForEvent("download");
  await page.getByRole("dialog").getByRole("button", { name: "Download" }).click();
  expect((await download).suggestedFilename()).toBe("renamed.txt");

  await files.getByRole("button", { name: "Actions for renamed.txt" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
  await expect(files.locator('[data-name="renamed.txt"]')).toHaveCount(0);

  await files.getByRole("button", { name: "Open folder docs" }).click();
  await expect(files.getByRole("heading", { name: "~/docs" })).toBeVisible();
  await files.getByRole("button", { name: "Back" }).click();
  await expect(files.getByRole("heading", { name: "Home" })).toBeVisible();
  await files.getByRole("button", { name: "Back" }).click();
  await expect(page.locator("#home")).toHaveClass(/active/);
});

test("fatal: the message covers the screen and Reload starts again", async ({ page }) => {
  // Not awaited: after a fatal event every call fails, this one included.
  await page.evaluate(() => void wlinux.call("__fatal", { message: "display.wasm trapped: unreachable" }).catch(() => {}));
  const fatal = page.getByRole("alertdialog", { name: "wlinux stopped" });
  await expect(fatal).toContainText("display.wasm trapped: unreachable");
  await fatal.getByRole("button", { name: "Reload" }).click();
  await expect(fatal).toBeHidden();
  await expect(page.locator("html")).toHaveAttribute("data-status", "ready");
});
