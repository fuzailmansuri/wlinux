// The kernel worker (docs/WEB.md): `new Worker("kernel/kernel.js", {type: "module"})`.
// It owns the VFS, processes, pipes, terminals and the display, and answers
// the main thread's ops: {id, op, args} → {id, result} or {id, error}.
// It pushes {event: "frame", width, height, pixels} (one in flight until
// {op: "frameDone"}), {event: "shell", name}, and {event: "fatal", message}
// if the display traps or a guest worker loaded another build's guest.js
// (the page outlived a deploy), after which it answers nothing.
//
// Op results (the JNI surface's JSON, as plain values):
//   init, resize, setDesktopMode, touch, mouse, scroll, key, text,
//     focusWindow, closeWindow, kill, fsWrite, fsMkdir, fsRename, fsDelete → null
//   isDesktopMode → boolean;  listWindows → [{id, owner, title, focused}]
//   listApps → [manifest];  listProcesses → [{pid, ppid, name, state: "running"|"zombie"}]
//   launch → pid (gui) or the pid on a new terminal (cli/tui); openTerminal → window id;
//     both < 0 = -errno
//   inspectPackage → {manifest} | {error};  installPackage → {ok: true} | {error};  uninstall → boolean
//   fsList → [{name, dir, link, size, mtime (ms since the epoch)}];  fsRead → ArrayBuffer (transferred)
//   fs* paths must be absolute and inside /home/user; failures are {error}.
//   flush → null once every change so far (files under /home/user, installed
//     and uninstalled apps) is committed to IndexedDB; an error if a write failed.
//
// Tests only: "kernel.js?trace=tty" also posts {event: "tty", id, bytes} with
// each terminal's output, and {event: "tty", id, hangup: true}.

import { System } from './system.js';

const params = new URL(self.location.href).searchParams;
const sys = new System({
  post: (msg, transfer) => self.postMessage(msg, transfer ?? []),
  traceTty: params.get('trace') === 'tty',
});

self.onmessage = async ({ data }) => {
  if (!data || typeof data !== 'object') return;
  // After a display trap ({event: "fatal"}) nothing is answered any more.
  if (sys.fatal) return;
  if (data.op === 'frameDone') {
    try {
      sys.frameDone();
    } catch (e) {
      if (!sys.fatal) throw e;
    }
    return;
  }
  const { id, op, args } = data;
  let reply;
  try {
    const result = await sys.op(op, args ?? {});
    reply = () => self.postMessage({ id, result }, result instanceof ArrayBuffer ? [result] : []);
  } catch (e) {
    reply = () => self.postMessage({ id, error: e instanceof Error ? e.message : String(e) });
  }
  if (!sys.fatal) reply();
};
