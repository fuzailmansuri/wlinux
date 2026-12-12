// Files: /home/user with upload, download, new folder, rename and delete, and a
// simple viewer for images and text. As FilesScreen.kt (upload/download take the
// place of Android's import/export/share).
import { actionSheet, confirmDialog, h, icon, iconButton, nameDialog, toast, topBar } from "./dom.js";
import { app, call, HOME_DIR, show } from "./app.js";

const IMAGE_TYPES = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp", bmp: "image/bmp" };
const MAX_TEXT_BYTES = 512 * 1024;
/** All of /home/user lives in the kernel worker's memory (and IndexedDB): an iPhone
 *  page is killed long before the VFS's 1 GiB file limit. */
const MAX_UPLOAD_BYTES = 128 * 1024 * 1024;
/** The viewer reads a file whole. */
const MAX_VIEW_BYTES = 32 * 1024 * 1024;

let root;
let dir = HOME_DIR;
/** fsList entries, as entry() reads them: [{name, dir, link, size, mtime (ms)}] */
let entries = [];
let objectUrl = null;

export function mount() {
  root = document.getElementById("files");
  app.screens.files = {
    el: root,
    enter: () => {
      dir = HOME_DIR;
      load();
    },
    leave: dropObjectUrl,
  };
}

const join = (name) => `${dir}/${name}`;

function up() {
  if (dir === HOME_DIR) show("home");
  else {
    dir = dir.slice(0, dir.lastIndexOf("/")) || HOME_DIR;
    load();
  }
}

async function load() {
  try {
    const list = await call("fsList", { path: dir });
    entries = (Array.isArray(list) ? list : []).map(entry).sort((a, b) => (b.dir && !b.link) - (a.dir && !a.link) || a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
  } catch (e) {
    if (dir !== HOME_DIR) {
      dir = HOME_DIR; // the folder went away
      return load();
    }
    entries = [];
    toast(`Could not list files: ${e.message}`);
  }
  render();
}

/** docs/WEB.md does not fix fsList's entry shape (TODO(head)): accept {dir, link} or
 *  {type: "file"|"dir"|"symlink"}, and mtime in ms or as BigInt nanoseconds. */
function entry(e) {
  const t = Number(e.mtime ?? 0);
  return {
    name: String(e.name),
    dir: !!(e.dir ?? e.type === "dir"),
    link: !!(e.link ?? e.type === "symlink"),
    size: Number(e.size ?? 0),
    mtime: t > 1e14 ? t / 1e6 : t,
  };
}

/** Runs a file operation, reports a failure, then refreshes the list. */
async function io(failure, op) {
  try {
    await op();
  } catch (e) {
    toast(`${failure}: ${e.message}`);
  }
  await load();
}

function render() {
  dropObjectUrl();
  const upload = h("input", { type: "file", multiple: true, hidden: true });
  upload.addEventListener("change", () => {
    const files = [...upload.files];
    if (files.length) io("Could not upload every file", async () => {
      const taken = new Set(entries.map((e) => e.name));
      const tooBig = [];
      for (const f of files) {
        if (f.size > MAX_UPLOAD_BYTES) {
          tooBig.push(f.name);
          continue;
        }
        const name = freeName(taken, f.name.replace(/[/\0]/g, "_") || "uploaded");
        taken.add(name);
        const bytes = await f.arrayBuffer();
        await call("fsWrite", { path: join(name), bytes }, [bytes]);
      }
      if (tooBig.length) throw new Error(`larger than 128 MiB: ${tooBig.join(", ")}`);
    });
  });
  const titleText = dir === HOME_DIR ? "Home" : `~${dir.slice(HOME_DIR.length)}`;
  root.replaceChildren(
    topBar(titleText, up,
      iconButton("add", "New folder", async () => {
        const name = await nameDialog("New folder", "");
        if (name) io(`Could not create ${name}`, () => call("fsMkdir", { path: join(name) }));
      }),
      iconButton("upload", "Upload files", () => upload.click())),
    upload,
    h("div", { class: "scroll" },
      entries.length === 0 && h("div", { class: "empty" }, "This folder is empty."),
      entries.map(row)));
}

function row(e) {
  const detail = e.link ? "Link" : e.dir ? "Folder" : `${formatSize(e.size)}${e.mtime ? ` · ${new Date(e.mtime).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}` : ""}`;
  const openIt = () => {
    if (e.link) toast(`${e.name} is a link; links are not opened here`);
    else if (e.dir) {
      dir = join(e.name);
      load();
    } else view(e);
  };
  return h("div", { class: "row", "data-name": e.name },
    h("button", { class: "row-main", "aria-label": `${e.dir ? "Open folder" : "Open"} ${e.name}`, onclick: openIt },
      icon(e.dir ? "folder" : "file", `icon file-icon${e.dir ? " dir" : ""}`),
      h("div", { class: "body" }, h("div", { class: "name" }, e.name), h("div", { class: "muted small" }, detail))),
    iconButton("more", `Actions for ${e.name}`, () => actionSheet(e.name, [
      { label: "Rename", run: () => rename(e) },
      !e.dir && !e.link && { label: "Download", run: () => download(e) },
      { label: "Delete", danger: true, run: () => remove(e) },
    ].filter(Boolean))));
}

async function rename(e) {
  const name = await nameDialog("Rename", e.name);
  if (!name || name === e.name) return;
  if (entries.some((x) => x.name === name)) return toast(`${name} already exists`);
  io(`Could not rename to ${name}`, () => call("fsRename", { from: join(e.name), to: join(name) }));
}

async function remove(e) {
  const ok = await confirmDialog(`Delete ${e.name}?`, e.dir ? "The folder and everything in it will be deleted." : "The file will be deleted.", "Delete");
  if (ok) io(`Could not delete ${e.name}`, () => call("fsDelete", { path: join(e.name) }));
}

async function download(e) {
  try {
    const bytes = await call("fsRead", { path: join(e.name) });
    const url = URL.createObjectURL(new Blob([bytes]));
    const a = h("a", { href: url, download: e.name, hidden: true });
    document.body.append(a); // a detached link does not download in every browser
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  } catch (err) {
    toast(`Could not download ${e.name}: ${err.message}`);
  }
}

async function view(e) {
  const back = () => render();
  root.replaceChildren(topBar(e.name, back), h("div", { class: "empty" }, "Opening…"));
  let content;
  try {
    if (e.size > MAX_VIEW_BYTES) throw new Error("too large to view");
    const bytes = new Uint8Array(await call("fsRead", { path: join(e.name) }));
    const ext = e.name.includes(".") ? e.name.split(".").pop().toLowerCase() : "";
    if (IMAGE_TYPES[ext]) {
      dropObjectUrl();
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: IMAGE_TYPES[ext] }));
      content = h("div", { class: "viewer-image" }, h("img", { src: objectUrl, alt: e.name }));
    } else if (bytes.subarray(0, 4096).includes(0)) {
      content = null; // binary
    } else {
      content = h("div", { class: "scroll" },
        h("pre", { class: "lines" }, new TextDecoder().decode(bytes.subarray(0, MAX_TEXT_BYTES))));
    }
  } catch {
    content = null;
  }
  root.replaceChildren(topBar(e.name, back),
    content ?? h("div", { class: "empty" }, "No viewer for this file. Use Download to save it."));
}

function dropObjectUrl() {
  if (objectUrl) URL.revokeObjectURL(objectUrl);
  objectUrl = null;
}

/** [name], with " (2)", " (3)"... added before the extension if it is taken. */
function freeName(taken, name) {
  if (!taken.has(name)) return name;
  const dot = name.lastIndexOf(".");
  const [base, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
  let n = 2;
  while (taken.has(`${base} (${n})${ext}`)) n++;
  return `${base} (${n})${ext}`;
}

function formatSize(n = 0) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} kB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
