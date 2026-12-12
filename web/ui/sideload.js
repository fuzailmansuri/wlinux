// Install a Linux app from a .wasm file: the permission review. As SideloadScreen.kt.
import { h } from "./dom.js";
import { app, call, reloadApps, show, title } from "./app.js";

/** The kernel reads a package whole into memory: refuse anything this large. */
const MAX_PACKAGE_BYTES = 128 * 1024 * 1024;

let root;
let back = "settings";
/** Bumped per package, so a late answer for an old one is ignored. */
let generation = 0;

export function mount() {
  root = document.getElementById("sideload");
  app.screens.sideload = { el: root, enter, leave: () => generation++ };
}

function frame(...content) {
  root.replaceChildren(h("div", { class: "scroll" },
    h("div", { class: "sideload" }, h("h1", {}, "Install a Linux app"), content)));
}

function done(ok, message) {
  frame(h("div", { class: ok ? "" : "danger-text", role: "status" }, message),
    h("div", {}, h("button", { class: "btn", onclick: () => show(back) }, "Done")));
}

/** @param {File} file */
async function enter(file) {
  if (!(file instanceof Blob)) return;
  back = app.previous === "sideload" ? "settings" : app.previous;
  const gen = ++generation;
  frame(h("div", { class: "muted" }, "Reading the package…"));
  if (file.size > MAX_PACKAGE_BYTES) return done(false, "Could not read the file: larger than 128 MiB");
  let bytes, answer;
  try {
    bytes = await file.arrayBuffer();
    answer = await call("inspectPackage", { bytes: bytes.slice(0) });
  } catch (e) {
    if (gen === generation) done(false, `Could not read the file: ${e.message}`);
    return;
  }
  if (gen !== generation) return;
  if (answer?.error) return done(false, answer.error);
  if (!answer?.manifest) return done(false, "The package has no manifest the kernel could read.");
  // Same name = the kernel replaces that app's program. A built-in (sh, coreutils...) replaced
  // that way would keep its built-in label, so Settings would offer no Uninstall for it.
  if (app.bundled.has(answer.manifest.name)) return done(false, `Not installed: ${answer.manifest.name} is the name of a built-in app.`);
  review(answer.manifest, async (manifest) => {
    frame(h("div", { class: "muted" }, "Installing…"));
    let result;
    try {
      result = await call("installPackage", { bytes, manifestJson: JSON.stringify(manifest) }, [bytes]);
    } catch (e) {
      result = { error: e.message };
    }
    if (gen !== generation) return;
    await reloadApps().catch(() => {});
    if (result?.error) return done(false, `Not installed: ${result.error}`);
    const t = title(manifest);
    done(true, manifest.launcher ? `${t} is installed. Find it in All apps.` : `${t} is installed. Run it in the Terminal: ${manifest.name}`);
  });
}

/** The requested grants, each of which the user may turn off (or reduce to read-only). */
function review(manifest, onInstall) {
  const g = manifest.grants ?? {};
  const fs = (g.fs ?? []).map((f) => ({ path: f.path, rw: f.mode === "rw", on: true, write: f.mode === "rw" }));
  const flags = { gfx: !!g.gfx, proc: !!g.proc, system: !!g.system };
  const asksNothing = !fs.length && !flags.gfx && !flags.proc && !flags.system;
  const installed = app.apps.find((a) => a.name === manifest.name);
  const commands = Array.isArray(manifest.commands) ? manifest.commands : [];

  const grantRow = (name, subtitle, on, onChange) => {
    const sub = h("div", { class: "muted small" }, typeof subtitle === "function" ? subtitle() : subtitle);
    const row = h("button", { class: "row", role: "switch", "aria-checked": String(on) },
      h("div", { class: "body" }, h("div", {}, name), sub),
      h("span", { class: "switch", "aria-hidden": "true" }));
    row.onclick = () => {
      on = !on;
      row.setAttribute("aria-checked", String(on));
      onChange(on);
      if (typeof subtitle === "function") sub.textContent = subtitle();
    };
    return row;
  };

  const fsRows = fs.map((f) => {
    const label = () => (f.on ? (f.write ? "Read and change" : "Read only") : "No access");
    const allow = f.rw && h("button", { class: "row sub-row", role: "checkbox", "aria-checked": String(f.write) },
      h("span", { class: "checkbox", "aria-hidden": "true" }), "Allow changes");
    let main;
    const sync = () => {
      main.querySelector(".muted").textContent = label();
      if (allow) allow.hidden = !f.on;
    };
    if (allow) allow.onclick = () => {
      f.write = !f.write;
      allow.setAttribute("aria-checked", String(f.write));
      sync();
    };
    main = grantRow(`Files in ${f.path}`, label, true, (on) => {
      f.on = on;
      sync();
    });
    return [main, allow];
  });

  frame(
    h("h2", {}, title(manifest)),
    h("div", { class: "muted" }, [manifest.name, manifest.version, manifest.kind].filter(Boolean).join(" · ")),
    installed && h("div", { class: "danger-text" }, `It replaces the installed ${title(installed)}${installed.version ? ` ${installed.version}` : ""}.`),
    commands.length > 0 && h("div", {}, `Terminal commands it adds: ${commands.join(", ")}`),
    h("div", {}, asksNothing ? "It asks for no permissions." : "It asks for these permissions. Turn off any you do not want to give:"),
    fsRows,
    flags.gfx && grantRow("Windows", "Open windows on the display", true, (on) => (flags.gfx = on)),
    flags.proc && grantRow("Programs", "Start other programs", true, (on) => (flags.proc = on)),
    flags.system && grantRow("System", "See every file (read-only) and every process", true, (on) => (flags.system = on)),
    h("div", { class: "actions" },
      h("button", { class: "btn outline", onclick: () => show(back) }, "Cancel"),
      h("button", {
        class: "btn",
        onclick: () => onInstall({
          ...manifest,
          grants: {
            fs: fs.filter((f) => f.on).map((f) => ({ path: f.path, mode: f.rw && f.write ? "rw" : "ro" })),
            gfx: !!g.gfx && flags.gfx,
            proc: !!g.proc && flags.proc,
            system: !!g.system && flags.system,
          },
        }),
      }, "Install")),
  );
}
