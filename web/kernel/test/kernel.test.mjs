// The process kernel with real guests: a port of crates/core/tests/kernel.rs,
// driving the same test guest (crates/core/tests/guests, built by
// `scripts/build cargo test -p wlx-core` into target/core-test-guests).
// Guests run on worker_threads; the display is a fake like the Rust test's.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { E } from '../abi.js';
import { Kernel } from '../proc.js';
import { Tty } from '../tty.js';
import { Vfs } from '../vfs.js';
import { nodeWorker, ROOT } from './helpers.mjs';
import { checkModule, MAX_MEMORY_PAGES } from '../manifest.js';
import { callModule, leb, tinyModule, withManifest } from './wasm.mjs';

const T_WASM = `${ROOT}target/core-test-guests/wasm32-wasip1/release/t.wasm`;
const skip = fs.existsSync(T_WASM) ? false : 'no t.wasm: run `scripts/build cargo test -p wlx-core` once';
const guest = skip ? null : new Uint8Array(fs.readFileSync(T_WASM));
const enc = new TextEncoder();
const WAIT = 30_000;

const rw = (path) => ({ path, mode: 'rw' });
const ro = (path) => ({ path, mode: 'ro' });
const grants = (system, proc, gfx, fs) => ({ system, proc, gfx, fs });
const manifest = (name, kind, g) => ({ name, title: '', version: '1', kind, commands: [name], launcher: true, grants: g });

/** Fake windows (kernel.rs FakeWindows): a resize event follows creation. */
class FakeWindows {
  next = 0;
  windows = [];
  events = [];
  presents = [];
  exited = [];
  find(owner, id) {
    return this.windows.findIndex((w) => w.id === id && w.owner === owner);
  }
  createWindow(owner, title, w, h) {
    const id = ++this.next;
    this.windows.push({ id, owner, title, w, h });
    const ev = new Uint8Array(32);
    const v = new DataView(ev.buffer);
    [8, id, w, h].forEach((x, i) => v.setUint32(i * 4, x, true));
    this.events.push({ owner, ev });
    return id;
  }
  destroyWindow(owner, id) {
    const i = this.find(owner, id);
    if (i < 0) return -E.BADF;
    this.windows.splice(i, 1);
    return 0;
  }
  setTitle(owner, id, title) {
    const i = this.find(owner, id);
    if (i < 0) return -E.BADF;
    this.windows[i].title = title;
    return 0;
  }
  windowSize(owner, id) {
    const w = this.windows[this.find(owner, id)];
    return w ? [w.w, w.h] : -E.BADF;
  }
  present(owner, id, px, w, h, stride) {
    if (this.find(owner, id) < 0) return -E.BADF;
    this.presents.push([id, w, h, stride, [...px.subarray(0, 4)], px.length]);
    return 0;
  }
  pollEvent(owner) {
    const i = this.events.findIndex((e) => e.owner === owner);
    return i < 0 ? null : this.events.splice(i, 1)[0].ev;
  }
  displayInfo() {
    return { width: 1080, height: 2400, dpi: 440, mode: 0 };
  }
  processExited(owner) {
    this.exited.push(owner);
    this.windows = this.windows.filter((w) => w.owner !== owner);
  }
}

class Sink {
  bytes = [];
  hungUp = false;
  output(b) {
    this.bytes.push(...b);
  }
  hangup() {
    this.hungUp = true;
  }
  text() {
    return new TextDecoder().decode(Uint8Array.from(this.bytes)).replaceAll('\r', '');
  }
  async waitFor(pat) {
    await until(() => this.text().includes(pat), () => `${pat}; output: ${JSON.stringify(this.text())}`);
  }
}

async function until(f, what) {
  const end = Date.now() + WAIT;
  while (!f()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what()}`);
    await new Promise((r) => setTimeout(r, 5));
  }
}

function setup() {
  const vfs = new Vfs();
  for (const d of ['/bin', '/etc/apps', '/home/user', '/tmp']) vfs.mkdirp(d);
  const win = new FakeWindows();
  const k = new Kernel({ vfs, display: win, newWorker: nodeWorker });
  for (const m of [
    manifest('t', 'cli', grants(true, true, false, [rw('/home/user'), rw('/tmp')])),
    manifest('user', 'cli', grants(false, true, false, [rw('/home/user')])),
    manifest('ro', 'cli', grants(false, true, false, [ro('/home/user'), ro('/bin')])),
    manifest('noproc', 'cli', grants(false, false, false, [rw('/home/user')])),
    manifest('gfx', 'gui', grants(false, false, true, [rw('/home/user')])),
  ]) {
    k.install(guest, m);
  }
  const e = {
    k, vfs, win,
    async start(argv) {
      const sink = new Sink();
      const tty = new Tty(sink, 80, 24);
      const pid = await k.spawnOnTty(argv, tty);
      return { pid, tty, sink };
    },
    async exit(pid) {
      let timer;
      const late = new Promise((_, reject) => (timer = setTimeout(() => reject(new Error(`pid ${pid} did not exit`)), WAIT)));
      try {
        return await Promise.race([k.waitExit(pid), late]);
      } finally {
        clearTimeout(timer);
      }
    },
    async run(argv) {
      const { pid, sink } = await e.start(argv);
      const st = await e.exit(pid);
      return [st, sink.text()];
    },
    async output(argv) {
      const [st, out] = await e.run(argv);
      assert.equal(st, 0, `${argv} failed: ${out}`);
      return out;
    },
    async stop() {
      for (const p of k.processes()) k.kill(p.pid, 9);
      await until(() => k.processes().every((p) => p.state === 'zombie'), () => 'all killed');
    },
  };
  return e;
}

const contains = (out, s) => assert.ok(out.includes(s), `expected ${JSON.stringify(s)} in ${JSON.stringify(out)}`);

test('spawn and exit codes', { skip }, async () => {
  const e = setup();
  assert.equal((await e.run(['t', 'exit', '3']))[0], 3);
  assert.equal(await e.exit(await e.k.launch('t', ['exit', '5'])), 5);
  contains(await e.output(['t', 'spawnx', '/bin/t', '--', 't', 'exit', '7']), 'spawn=0 wait=0 status=7');
  contains(await e.output(['t', 'spawnx', '/nonexistent', '--', 'x']), 'spawn=44');
  contains(await e.output(['t', 'spawnx', '/bin/t', 'cwd=/tmp', '--', 't', 'env']), 'PWD=/tmp A=1');
  await assert.rejects(e.k.launch('nope', []), (x) => x === E.NOENT);
  const tty = new Tty(new Sink(), 80, 24);
  await assert.rejects(e.k.spawnOnTty(['nope'], tty), (x) => x === E.NOENT);
  await assert.rejects(e.k.spawnOnTty(['/../../../etc/passwd'], tty), (x) => x === E.NOENT);
  assert.deepEqual(e.k.processes(), []);
});

test('pipes and handles', { skip }, async () => {
  const e = setup();
  const out = await e.output(['t', 'pipeline']);
  contains(out, 'count=12\n');
  contains(out, 'pipeline 0 0');
  contains(await e.output(['t', 'handles']), 'read=abc wr_on_r=8 rd_on_w=8 wrongdir=28 unknown=8 close=0 close2=8');
  contains(await e.output(['t', 'epipe']), 'epipe=64');
});

test('wait, WNOHANG and zombies', { skip }, async () => {
  const e = setup();
  contains(await e.output(['t', 'wnohang']), 'nohang=6 kill=0 pid_ok=true status=143 echild=12');
  // Fresh kernels, so the pids are 1 (parent) and 2 (child).
  const z = await setup().output(['t', 'zombie']);
  contains(z, '2 1 Z t\n');
  contains(z, 'status=4');
  const ps = await setup().output(['t', 'ps']);
  contains(ps, '1 0 R t\n2 1 R t\n');
  contains(ps, 'small=28 need_ok=true me=1');

  // A child outlives its parent: no longer waitable, reaped at exit.
  const parent = await e.k.launch('t', ['orphan']);
  assert.equal(await e.exit(parent), 0);
  const child = e.k.processes().find((p) => p.ppid === parent);
  assert.deepEqual([child?.name, child?.state], ['t', 'running']);
  e.k.kill(child.pid, 9);
  await until(() => !e.k.processes().some((p) => p.pid === child.pid), () => 'orphan reaped');
});

test('kill blocked and spinning guests', { skip }, async () => {
  const e = setup();
  for (const argv of [
    ['t', 'kill_child', '/bin/t', 'spin'],
    ['t', 'kill_child', '/bin/t', 'sleep', '100000'],
    ['t', 'kill_child', 'pipe', '/bin/t', 'cat'],
  ]) {
    contains(await e.output(argv), 'kill=0 status=137');
  }

  // Blocked in lnx_proc.handle_read.
  let s = await e.start(['t', 'readpipe']);
  await s.sink.waitFor('reading');
  e.k.kill(s.pid, 9);
  assert.equal(await e.exit(s.pid), 137);
  assert.ok(!s.sink.text().includes('returned'));

  // Spinning without syscalls: terminated after the grace period.
  s = await e.start(['t', 'spin']);
  await new Promise((r) => setTimeout(r, 200));
  const t0 = Date.now();
  e.k.kill(s.pid, 15);
  assert.equal(await e.exit(s.pid), 143);
  assert.ok(Date.now() - t0 < 3000);

  // Only descendants.
  const other = await e.start(['t', 'sleep', '100000']);
  contains(await e.output(['t', 'kill_other', String(other.pid)]), 'kill=63');
  contains(await e.output(['t', 'kill_other', '999']), 'kill=8');
  e.k.kill(other.pid, 9);
  assert.equal(await e.exit(other.pid), 137);
});

test('hostile pointers', { skip }, async () => {
  const e = setup();
  contains(await e.output(['t', 'badptr']), 'pipe=21 wait=21 list=21 read=8 spawn=21 argc=28 close=8 sig=28 size=21 mode=28');
});

test('guest-supplied counts are bounded', { skip }, async () => {
  const e = setup();
  const status = async (mod, fn, args, pages) => {
    e.k.install(callModule(mod, fn, args, pages), manifest('c', 'cli', grants(false, false, false, [])));
    return (await e.run(['c']))[0];
  };
  // fd_write(1, iovs = 0, n, nwritten = 0): n empty iovecs, all inside memory.
  assert.equal(await status('wasi_snapshot_preview1', 'fd_write', [1, 0, 1024, 0]), 0);
  assert.equal(await status('wasi_snapshot_preview1', 'fd_read', [99, 0, 1025, 0]), E.INVAL);
  assert.equal(await status('wasi_snapshot_preview1', 'fd_write', [1, 0, 1025, 0]), E.INVAL);
  // poll_oneoff(in = 0, out = 0, nsubs, nevents = 0): zeroed subscriptions are clocks that fire at once.
  assert.equal(await status('wasi_snapshot_preview1', 'poll_oneoff', [0, 0, 4096, 0], 4), 0);
  assert.equal(await status('wasi_snapshot_preview1', 'poll_oneoff', [0, 0, 4097, 0], 4), E.INVAL);
  assert.equal(await status('wasi_snapshot_preview1', 'poll_oneoff', [0, 0, -1, 0], 4), E.INVAL);
});

test('tty cooked mode', { skip }, async () => {
  const e = setup();
  const { pid, tty, sink } = await e.start(['t', 'readline']);
  const input = (s) => e.k.ttyInput(tty, enc.encode(s));
  input('ab\x7fc\r');
  await sink.waitFor('got:ac');
  contains(sink.text(), 'ab\b \bc\n');
  input('x\x15yz\r');
  await sink.waitFor('got:yz');
  // ^C with the leader in the foreground: discards the line, no signal.
  input('abc\x03');
  await sink.waitFor('^C\n');
  input('d\r');
  await sink.waitFor('got:d\n');
  input('\x04');
  await sink.waitFor('eof');
  assert.equal(await e.exit(pid), 0);
  await until(() => sink.hungUp, () => 'hangup');
});

test('tty raw mode and isatty', { skip }, async () => {
  const e = setup();
  contains(await e.output(['t', 'tty']), 'isatty=true true size=0:80x24');
  const { pid, tty, sink } = await e.start(['t', 'rawecho']);
  await sink.waitFor('raw on');
  e.k.ttyInput(tty, enc.encode('a\x03b'));
  e.k.ttyInput(tty, enc.encode('q'));
  assert.equal(await e.exit(pid), 0);
  assert.ok(sink.text().endsWith('raw on\nraw:610362\n'), JSON.stringify(sink.text()));
});

test('tty foreground and signals', { skip }, async () => {
  const e = setup();
  // ^C goes to the foreground child only.
  let s = await e.start(['t', 'fg', '/bin/t', 'sleep', '100000']);
  await s.sink.waitFor('fg set 0');
  e.k.ttyInput(s.tty, enc.encode('\x03'));
  await s.sink.waitFor('child=130');
  await s.sink.waitFor('back');
  e.k.ttyInput(s.tty, enc.encode('ok\r'));
  await s.sink.waitFor('got:ok');
  assert.equal(await e.exit(s.pid), 0);

  // A foreground child that leaves raw mode on: cooked mode is restored.
  s = await e.start(['t', 'fg', '/bin/t', 'setraw']);
  await s.sink.waitFor('back');
  e.k.ttyInput(s.tty, enc.encode('zz\r'));
  await s.sink.waitFor('got:zz');
  contains(s.sink.text(), 'back\nzz\ngot:zz\n');
  assert.equal(await e.exit(s.pid), 0);

  contains(await e.output(['t', 'fg_bad', '999']), 'fg=8');
  const other = await e.start(['t', 'sleep', '100000']);
  contains(await e.output(['t', 'fg_bad', String(other.pid)]), 'fg=63');
  e.k.kill(other.pid, 9);

  // No terminal: ENOTTY (the guest exits with the errno).
  assert.equal(await e.exit(await e.k.launch('t', ['notty'])), 59);

  // Closing the window hangs up the session.
  s = await e.start(['t', 'readline']);
  e.k.ttyClose(s.tty);
  assert.equal(await e.exit(s.pid), 129);
  await until(() => s.sink.hungUp, () => 'hangup');

  // Killed while blocked reading the terminal.
  s = await e.start(['t', 'readline']);
  e.k.kill(s.pid, 15);
  assert.equal(await e.exit(s.pid), 143);
});

test('sandbox escapes', { skip }, async () => {
  const e = setup();
  const v = e.vfs;
  v.writeFile('/home/user/f', enc.encode('data'));
  v.symlink('/home/user/esc1', '/etc/apps/t.toml');
  v.symlink('/home/user/esc2', '../../etc/apps/t.toml');
  v.symlink('/home/user/esc3', '/etc/passwd');
  v.symlink('/home/user/tlink', '/bin/t.wasm');

  let out = await e.output(['user', 'fs', 'r:/etc/apps/t.toml', 'r:/home/user/../../etc/apps/t.toml', 'r:/home/user/esc1',
    'r:/home/user/esc2', 'r:/home/user/esc3', 'l:/', 'r:/home/user/f', 'w:/home/user/new']);
  contains(out, 'r:/etc/apps/t.toml=err r:/home/user/../../etc/apps/t.toml=err r:/home/user/esc1=err '
    + 'r:/home/user/esc2=err r:/home/user/esc3=err l:/=err r:/home/user/f=ok w:/home/user/new=ok');

  // System app: "/" read-only, but the longer /home/user preopen is writable.
  out = await e.output(['t', 'fs', 'w:/bin/x', 'w:/etc/x', 'r:/etc/apps/t.toml', 'w:/home/user/lp', 'w:/x', 'w:/tmp/y']);
  contains(out, 'w:/bin/x=err w:/etc/x=err r:/etc/apps/t.toml=ok w:/home/user/lp=ok w:/x=err w:/tmp/y=ok');
  assert.ok(!v.lookup('/bin/x') && !v.lookup('/etc/x') && !v.lookup('/x') && v.lookup('/home/user/lp'));

  // A child never exceeds its parent: t (rw) under ro gets read-only.
  out = await e.output(['ro', 'spawnx', '/bin/t', '--', 't', 'fs', 'w:/home/user/x', 'r:/home/user/f']);
  contains(out, 'w:/home/user/x=err r:/home/user/f=ok');
  contains(out, 'spawn=0');
  contains(await e.output(['ro', 'spawnx', '/bin/t', 'out=/home/user/o2', '--', 't', 'echo', 'x']), 'spawn=76');

  // Programs the caller cannot see.
  for (const path of ['/bin/t', '/home/user/../bin/t', '/home/user/tlink']) {
    contains(await e.output(['user', 'spawnx', path, '--', 't', 'echo', 'hi']), 'spawn=76');
  }
  contains(await e.output(['noproc', 'spawnx', '/bin/t', '--', 't', 'echo', 'hi']), 'spawn=63');
  // The child's cwd must be inside the child's own sandbox.
  contains(await e.output(['t', 'spawnx', '/bin/user', 'cwd=/tmp', '--', 'user', 'env']), 'spawn=76');

  // LNX_STDIO_FILE is opened in the child's sandbox, never rw under /etc.
  out = await e.output(['t', 'spawnx', '/bin/t', 'out=/home/user/out.txt', '--', 't', 'echo', 'filed']);
  contains(out, 'spawn=0 wait=0 status=0');
  const n = v.lookup('/home/user/out.txt');
  assert.equal(new TextDecoder().decode(n.data.subarray(0, n.size)), 'filed\n');
  contains(await e.output(['t', 'spawnx', '/bin/t', 'out=/etc/evil', '--', 't', 'echo', 'x']), 'spawn=76');
  assert.ok(!v.lookup('/etc/evil'));
});

test('guest memory is limited', { skip }, async () => {
  const e = setup();
  contains(await e.output(['t', 'grow', '16']), 'grow=ok');
  // 64 KiB pages: 1 GiB more.
  contains(await e.output(['t', 'grow', '16384']), 'grow=err');
});

test('a granted directory symlink stays in the grants', { skip }, async () => {
  const e = setup();
  e.k.install(guest, manifest('docs', 'cli', grants(false, false, false, [rw('/home/user/docs')])));
  e.vfs.writeFile('/tmp/secret', enc.encode('s'));
  // Another app with /home/user rw can point the granted directory elsewhere.
  e.vfs.symlink('/home/user/docs', '../../tmp');
  contains(await e.output(['docs', 'fs', 'r:/home/user/docs/secret', 'w:/home/user/docs/new']),
    'r:/home/user/docs/secret=err w:/home/user/docs/new=err');
  assert.ok(!e.vfs.lookup('/tmp/new'));
});

test('manifests, install and uninstall', { skip }, async () => {
  const e = setup();
  let m = await e.k.inspectPackage(guest);
  assert.ok(m.name.startsWith('app-') && m.commands.length === 1 && m.commands[0] === m.name);
  assert.deepEqual(m.grants, { gfx: true, proc: false, system: false, fs: [rw('/home/user')] });

  const toml = 'name = "embedded"\ntitle = "Embedded"\ncommands = ["emb"]\n'
    + '[grants]\nproc = true\nfs = [{ path = "/etc", mode = "rw" }, { path = "/home/user", mode = "rw" }]\n';
  const wasm = withManifest(guest, toml);
  m = await e.k.inspectPackage(wasm);
  assert.deepEqual([m.name, m.title], ['embedded', 'Embedded']);
  assert.deepEqual(m.grants.fs[0], ro('/etc'), 'rw on /etc is downgraded');

  await assert.rejects(e.k.inspectPackage(Uint8Array.from([0, 0x61, 0x73, 0x6d, 0x0d, 0, 1, 0])), /component/);
  await assert.rejects(e.k.inspectPackage(Uint8Array.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0])), /_start/);
  await assert.rejects(e.k.inspectPackage(enc.encode('not wasm')));
  assert.throws(() => e.k.install(enc.encode('not wasm'), manifest('junk', 'cli', grants(false, false, false, []))));

  e.k.install(wasm, m);
  assert.ok(e.k.apps().some((a) => a.name === 'embedded' && a.grants.fs[0].mode === 'ro'));
  assert.equal(e.vfs.lookup('/bin/emb').target, 'embedded.wasm');
  contains(await e.output(['emb', 'echo', 'hi']), 'hi');

  assert.throws(() => e.k.install(guest, { ...manifest('other', 'cli', grants(false, false, false, [])), commands: ['t'] }), /already belongs/);
  assert.throws(() => e.k.install(guest, manifest('Bad_Name', 'cli', grants(false, false, false, []))));

  // Reinstall with other commands: stale links go.
  e.k.install(wasm, { ...m, commands: ['emb2'] });
  assert.ok(!e.vfs.lookup('/bin/emb') && e.vfs.lookup('/bin/emb2'));

  e.k.uninstall('embedded');
  assert.ok(!e.vfs.lookup('/bin/emb2') && !e.vfs.lookup('/bin/embedded.wasm') && !e.vfs.lookup('/etc/apps/embedded.toml'));
  assert.ok(!e.k.apps().some((a) => a.name === 'embedded'));
  assert.throws(() => e.k.uninstall('embedded'));

  // Command links are recreated at start.
  e.vfs.unlink(e.vfs.lookup('/bin'), 't');
  e.k.linkAllCommands();
  assert.equal(e.vfs.lookup('/bin/t').target, 't.wasm');
  assert.equal(e.k.apps().length, 5);
});

test('a module is compiled once per content', { skip }, async () => {
  const e = setup();
  const node = e.vfs.lookup('/bin/t.wasm');
  const a = await e.k.module(node);
  assert.equal(await e.k.module(node), a);
  e.vfs.write(node, node.size, new Uint8Array(0));
  assert.notEqual(await e.k.module(node), a, 'a changed file is compiled again');
  const bad = e.vfs.writeFile('/home/user/bad.wasm', enc.encode('nope'));
  await assert.rejects(e.k.module(bad), (x) => x === E.NOEXEC);
});

test('gfx calls', { skip }, async () => {
  const e = setup();
  let s = await e.start(['gfx', 'gfx']);
  assert.equal(await e.exit(s.pid), 0);
  contains(s.sink.text(), 'create=0 ev=1 type=8 xy=64x32 present=0 stride=28 fault=21 size=0:64x32 '
    + 'display=0:1080x2400:440:0 title=0 destroy=0 destroy2=8');
  assert.deepEqual(e.win.presents, [[1, 64, 32, 256, [1, 2, 3, 255], 64 * 32 * 4]]);
  assert.ok(e.win.exited.includes(s.pid));
  contains(await e.output(['user', 'gfx']), 'create=63 ev=0 ');

  // Killed while waiting in poll_event.
  s = await e.start(['gfx', 'gfx', 'wait']);
  await s.sink.waitFor('waiting');
  e.k.kill(s.pid, 9);
  assert.equal(await e.exit(s.pid), 137);
});

test('guests are started from bytes when modules cannot be posted', { skip }, async () => {
  const e = setup();
  e.k.cloneModules = false;
  contains(await e.output(['t', 'echo', 'from', 'bytes']), 'from bytes');
});

test('the process table is limited', { skip }, async () => {
  const e = setup();
  // 512 entries (zombies count) without 512 real workers.
  for (let i = 0; i < 512; i++) e.k.procs.set(1000 + i, { pid: 1000 + i, ppid: 0, status: 0, name: 'z' });
  await assert.rejects(e.k.launch('t', ['exit', '0']), (x) => x === E.AGAIN);
  e.k.procs.clear();
  assert.equal(await e.exit(await e.k.launch('t', ['exit', '0'])), 0);
});

test('a polling guest holds one deadline timer', () => {
  const k = new Kernel({ vfs: new Vfs(), display: null, newWorker: nodeWorker });
  const live = new Set();
  const { setTimeout: st, clearTimeout: ct } = globalThis;
  globalThis.setTimeout = (f, ms) => {
    const h = st(f, ms);
    live.add(h);
    return h;
  };
  globalThis.clearTimeout = (h) => {
    live.delete(h);
    ct(h);
  };
  try {
    // poll_oneoff / poll_event with an hour's timeout on a ready fd, in a loop.
    const p = { dead: false, pollTimer: 0, stdio: [], handles: new Map(), fds: new Map(), inTable: false };
    for (let i = 0; i < 1000; i++) k.timer(p, 3_600_000);
    assert.equal(live.size, 1);
    k.finish(p, 0);
    assert.equal(live.size, 0, 'an exited process holds no timer');
  } finally {
    Object.assign(globalThis, { setTimeout: st, clearTimeout: ct });
    live.forEach(ct);
  }
});

test('module bytes are never sent without the limits', () => {
  const vfs = new Vfs();
  const k = new Kernel({ vfs, display: null, newWorker: nodeWorker });
  const big = vfs.writeFile('/bin/big.wasm', tinyModule([0, ...leb(MAX_MEMORY_PAGES + 1)]));
  assert.throws(() => k.moduleBytes(big), (x) => x === E.NOEXEC);
  const ok = vfs.writeFile('/bin/ok.wasm', tinyModule([0, 1]));
  assert.equal(checkModule(k.moduleBytes(ok)).memory.limits.max, MAX_MEMORY_PAGES);
  // A guest asks for bytes ('nobytes') after the file changed: the start fails, the kernel goes on.
  const failed = [];
  const p = { dead: false, inTable: false, startMsg: {}, worker: { postMessage() {}, terminate() {} }, stdio: [], fds: new Map(),
    onFail: (e) => failed.push(e) };
  k.onGuest(p, { t: 'nobytes' }, big);
  assert.deepEqual([failed, p.dead], [[E.NOEXEC], true]);
});
