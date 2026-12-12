// TEST ONLY: a stand-in for web/kernel/kernel.js (W1) that speaks the same op
// protocol (docs/WEB.md) from memory, so the shell UI can be tested on its own.
// The UI tests route kernel/kernel.js to this file. Extra ops: "__log" returns
// every op received (frameDone excluded); "__shell {name}" pushes a shell event;
// "__fatal {message}" pushes a fatal event; "__nextManifest {manifest}" is what the
// next inspectPackage of a module answers.

const manifest = (name, title, kind, launcher, grants) => ({
  name, title, version: "0.1.0", kind, commands: [name], icon: `${name}.png`, launcher,
  grants: { fs: [], gfx: false, proc: false, system: false, ...grants },
});
const apps = [
  manifest("brookbend", "Brookbend", "gui", true, { gfx: true }),
  manifest("coreutils", "Core utilities", "cli", false, { fs: [{ path: "/home/user", mode: "rw" }, { path: "/tmp", mode: "rw" }], system: true }),
  manifest("huekeeper", "Hue Keeper", "gui", true, { gfx: true }),
  manifest("imgview", "Images", "gui", true, { fs: [{ path: "/home/user", mode: "ro" }], gfx: true }),
  manifest("paint", "Paint", "gui", true, { fs: [{ path: "/home/user", mode: "rw" }], gfx: true }),
  manifest("sh", "Shell", "cli", false, { fs: [{ path: "/home/user", mode: "rw" }, { path: "/tmp", mode: "rw" }], gfx: true, proc: true, system: true }),
];

const log = [];
let desktop = false;
let size = { width: 1, height: 1 };
let windows = [];
let nextWindow = 1;
let nextPid = 100;
let lastTouch = null;
let dirty = false;
let inFlight = false;
let nextManifest = null;
/** path -> {dir: true} | {bytes: Uint8Array, mtime} */
const files = new Map([["/home/user", { dir: true }]]);

const shell = (name) => postMessage({ event: "shell", name });

function inHome(path) {
  if (typeof path !== "string" || !(path === "/home/user" || path.startsWith("/home/user/")) || path.split("/").includes("..")) {
    throw new Error(`not in /home/user: ${path}`);
  }
  return path;
}

function parentOf(path) {
  return path.slice(0, path.lastIndexOf("/"));
}

function addWindow(owner, title) {
  for (const w of windows) w.focused = false;
  const w = { id: nextWindow++, owner, title, focused: true };
  windows.push(w);
  dirty = true;
  shell("windows_changed");
  return w;
}

const ops = {
  init: (a) => ((size = a), (dirty = true)),
  resize: (a) => ((size = a), (dirty = true)),
  setDesktopMode: (a) => ((desktop = !!a.desktop), (dirty = true)),
  isDesktopMode: () => desktop,
  touch: (a) => ((lastTouch = a), (dirty = true)),
  mouse: (a) => ((lastTouch = a), (dirty = true)),
  scroll: () => {},
  key: () => {},
  text: () => {},
  listWindows: () => windows,
  focusWindow: (a) => {
    for (const w of windows) w.focused = w.id === a.id;
    dirty = true;
  },
  closeWindow: (a) => {
    windows = windows.filter((w) => w.id !== a.id);
    if (windows.length && !windows.some((w) => w.focused)) windows.at(-1).focused = true;
    dirty = true;
    shell("windows_changed");
  },
  listApps: () => JSON.stringify(apps), // a JSON string, as the JNI surface answers
  launch: (a) => {
    const m = apps.find((x) => x.name === a.app);
    if (!m) return -2; // ENOENT
    const pid = nextPid++;
    addWindow(m.kind === "gui" ? pid : 0, m.title);
    return pid;
  },
  openTerminal: () => {
    const w = addWindow(0, "Terminal");
    shell("show_keyboard");
    return w.id;
  },
  listProcesses: () => windows.filter((w) => w.owner).map((w) => ({ pid: w.owner, ppid: 0, name: w.title, state: "running" })),
  kill: () => {},
  inspectPackage: (a) => {
    const b = new Uint8Array(a.bytes);
    if (b[0] !== 0 || b[1] !== 0x61 || b[2] !== 0x73 || b[3] !== 0x6d) return { error: "This is not a WebAssembly module." };
    if (nextManifest) {
      const m = nextManifest;
      nextManifest = null;
      return { manifest: m };
    }
    return { manifest: manifest("demo", "Demo", "gui", true, { fs: [{ path: "/home/user", mode: "rw" }], gfx: true, proc: true }) };
  },
  installPackage: (a) => {
    const m = JSON.parse(a.manifestJson);
    apps.push(m);
    return { ok: true };
  },
  uninstall: (a) => {
    const i = apps.findIndex((x) => x.name === a.app);
    if (i >= 0) apps.splice(i, 1);
    return i >= 0;
  },
  fsList: (a) => {
    const dir = inHome(a.path);
    if (!files.get(dir)?.dir) throw new Error("not a folder");
    return [...files].filter(([p]) => parentOf(p) === dir).map(([p, f]) => ({
      name: p.slice(dir.length + 1), dir: !!f.dir, size: f.bytes?.length ?? 0, mtime: f.mtime ?? 0, link: false,
    }));
  },
  fsRead: (a) => {
    const f = files.get(inHome(a.path));
    if (!f || f.dir) throw new Error("not a file");
    return f.bytes.slice().buffer;
  },
  fsWrite: (a) => void files.set(inHome(a.path), { bytes: new Uint8Array(a.bytes), mtime: Date.now() }),
  fsMkdir: (a) => {
    if (files.has(inHome(a.path))) throw new Error("exists");
    files.set(a.path, { dir: true });
  },
  fsRename: (a) => {
    inHome(a.from);
    inHome(a.to);
    for (const [p, f] of [...files]) {
      if (p === a.from || p.startsWith(`${a.from}/`)) {
        files.delete(p);
        files.set(a.to + p.slice(a.from.length), f);
      }
    }
  },
  fsDelete: (a) => {
    inHome(a.path);
    for (const p of [...files.keys()]) if (p === a.path || p.startsWith(`${a.path}/`)) files.delete(p);
  },
  __log: () => log,
  __shell: (a) => shell(a.name),
  __fatal: (a) => postMessage({ event: "fatal", message: a.message }),
  __nextManifest: (a) => void (nextManifest = a.manifest),
};

/** A frame: background, the focused window as a coloured area, a square at the last touch. */
function sendFrame() {
  if (!dirty || inFlight) return;
  dirty = false;
  inFlight = true;
  const { width, height } = size;
  const px = new Uint32Array(width * height);
  const focused = windows.find((w) => w.focused);
  px.fill(focused ? 0xff000000 | (focused.id * 0x3a5f17) : 0xff1c1715); // ABGR in memory = RGBA bytes
  if (lastTouch) {
    const x0 = Math.round(lastTouch.x), y0 = Math.round(lastTouch.y);
    for (let y = Math.max(0, y0 - 10); y < Math.min(height, y0 + 10); y++) {
      for (let x = Math.max(0, x0 - 10); x < Math.min(width, x0 + 10); x++) px[y * width + x] = 0xffffffff;
    }
  }
  postMessage({ event: "frame", width, height, pixels: px.buffer }, [px.buffer]);
}

onmessage = ({ data }) => {
  if (data.op === "frameDone") {
    inFlight = false;
  } else {
    if (!data.op.startsWith("__")) log.push({ op: data.op, args: data.args?.bytes ? { ...data.args, bytes: data.args.bytes.byteLength } : data.args });
    try {
      const fn = ops[data.op];
      if (!fn) throw new Error(`unknown op ${data.op}`);
      postMessage({ id: data.id, result: fn(data.args ?? {}) });
    } catch (e) {
      postMessage({ id: data.id, error: e.message });
    }
  }
  sendFrame();
};
