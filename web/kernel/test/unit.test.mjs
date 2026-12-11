// Pure logic: paths, manifests and grants, module checks, VFS containment,
// the line discipline, pipes. Expected values follow the Rust unit tests in
// crates/core/src/{fs,manifest,tty}.rs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { E } from '../abi.js';
import { absolute, isUnder, normalize, rwAllowed } from '../paths.js';
import {
  checkModule, intersect, limitMemory, manifestJson, modeFor, parseManifest, parseToml, toToml, unknownModule,
  defaultManifest, MAX_MEMORY_PAGES,
} from '../manifest.js';
import { Vfs } from '../vfs.js';
import { MAX_INPUT, MAX_LINE, Tty } from '../tty.js';
import { Pipe, PIPE_CAP } from '../pipe.js';
import { leb, tinyModule, withManifest } from './wasm.mjs';

const enc = new TextEncoder();
const rw = (path) => ({ path, mode: 'rw' });
const ro = (path) => ({ path, mode: 'ro' });
const errno = (f) => {
  try {
    f();
  } catch (e) {
    return e;
  }
  return 0;
};

test('paths', () => {
  assert.equal(normalize('/a/./b//c/..'), '/a/b');
  assert.equal(normalize('/../../etc'), '/etc');
  assert.equal(normalize('/'), '/');
  assert.equal(absolute('/home/user', '../../etc/x'), '/etc/x');
  assert.equal(absolute('/home/user', '/tmp/'), '/tmp');
  assert.ok(isUnder('/home/user/x', '/home/user'));
  assert.ok(isUnder('/home/user', '/home/user'));
  assert.ok(!isUnder('/home/username', '/home/user'));
  assert.ok(isUnder('/etc', '/'));
  assert.ok(!rwAllowed('/') && !rwAllowed('/bin/x') && !rwAllowed('/usr') && rwAllowed('/tmp') && rwAllowed('/binx'));
});

test('manifests parse, downgrade and round trip', () => {
  const m = parseManifest(`
    name = "paint"
    title = "Paint"   # a comment
    version = "0.1.0"
    kind = "gui"
    commands = ["paint"]
    launcher = true
    [grants]
    fs = [{ path = "/home/user/", mode = "rw" }, { path = "/etc/apps", mode = "rw" },
          { path = "/", mode = "rw" }, { path = "/bin", mode = "rw" },
          { path = "/usr", mode = "rw" }, { path = "/usr/share/icons", mode = "rw" }]
    gfx = true
  `);
  assert.equal(m.kind, 'gui');
  assert.ok(m.grants.gfx && !m.grants.proc && !m.grants.system);
  assert.deepEqual(m.grants.fs, [rw('/home/user'), ro('/etc/apps'), ro('/'), ro('/bin'), ro('/usr'), ro('/usr/share/icons')]);
  assert.deepEqual(parseManifest(toToml(m)), m);
  const d = parseManifest('name = "x"');
  assert.deepEqual([d.title, d.kind, d.grants.fs.length, d.launcher], ['x', 'cli', 0, false]);
  assert.deepEqual(Object.keys(manifestJson(m)), ['name', 'title', 'version', 'kind', 'commands', 'launcher', 'grants']);
  // Every rootfs-style table form.
  const t = parseToml('a.b = 1\n"q k" = \'lit\'\n[t]\nx = """\nml\\n"""\n[[arr]]\ny = -2.5\n[[arr]]\ny = 0x10\nz = [1, [2, 3], {k = false}]\n');
  assert.deepEqual(t, { a: { b: 1 }, 'q k': 'lit', t: { x: 'ml\n' }, arr: [{ y: -2.5 }, { y: 16, z: [1, [2, 3], { k: false }] }] });
});

test('bad manifests are rejected', () => {
  for (const bad of [
    'name = "Paint"',
    'name = "a/b"',
    'name = ""',
    'title = "no name"',
    'name = "x"\ncommands = ["../evil"]',
    'name = "x"\ncommands = ["x.wasm"]',
    'name = "x"\n[grants]\nfs = [{ path = "home", mode = "rw" }]',
    'name = "x"\n[grants]\nfs = [{ path = "/home/../etc", mode = "ro" }]',
    'name = "x"\n[grants]\nfs = [{ path = "/tmp", mode = "rwx" }]',
    'name = "x"\nname = "y"',
    'name = "x"\nkind = "daemon"',
    'name = "x"\n[grants]\nproc = "yes"',
    'name = "x"\ncommands = "x"',
    'name = "x',
    'name = "x"\nicon = "../a.png"',
  ]) {
    assert.throws(() => parseManifest(bad), /^Error: (bad manifest|invalid|grant path)/, `accepted ${JSON.stringify(bad)}`);
  }
  assert.throws(() => parseManifest('name = "x"\n\nfoo = '), /TOML line 3/);
});

test('a child never exceeds its parent', () => {
  const parent = { gfx: false, proc: true, system: false, fs: [ro('/home/user'), rw('/home/user/docs')] };
  const child = { gfx: true, proc: true, system: true, fs: [rw('/home/user'), rw('/tmp')] };
  const g = intersect(child, parent);
  assert.ok(g.proc && !g.gfx && !g.system);
  assert.equal(modeFor(g, '/home/user/a'), 'ro');
  assert.equal(modeFor(g, '/home/user/docs/a'), 'rw');
  assert.equal(modeFor(g, '/tmp'), null);
  assert.equal(modeFor(g, '/etc'), null);

  const sys = { gfx: false, proc: true, system: true, fs: [rw('/home/user')] };
  assert.deepEqual(intersect(unknownModule(), sys).fs, [rw('/home/user')]);
  const s2 = intersect({ gfx: false, proc: false, system: true, fs: [] }, sys);
  assert.ok(s2.system && s2.fs.every((f) => f.mode === 'ro'));
  assert.equal(modeFor(s2, '/home/user'), 'ro');
  assert.equal(modeFor(sys, '/home/user/x'), 'rw');
  assert.equal(modeFor(sys, '/bin/x'), 'ro');
});

// ------------------------------------------------------------ modules

test('module checks', async () => {
  assert.throws(() => checkModule(Uint8Array.from([0, 0x61, 0x73, 0x6d, 0x0d, 0, 1, 0])), /component/);
  assert.throws(() => checkModule(Uint8Array.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0])), /_start/);
  assert.throws(() => checkModule(enc.encode('not wasm')), /not a WebAssembly module/);
  assert.throws(() => checkModule(tinyModule().subarray(0, 30)), /invalid WebAssembly module/);
  assert.throws(() => checkModule(tinyModule([0, 1], ['env'])), /unknown module "env"/);
  const ok = checkModule(tinyModule([0, 1], ['lnx_gfx', 'wasi_snapshot_preview1']));
  assert.ok(ok.importsGfx && ok.manifest === undefined);

  const emb = checkModule(withManifest(tinyModule([0, 1]), 'name = "emb"\n[grants]\nfs = [{ path = "/etc", mode = "rw" }]'));
  assert.deepEqual(emb.manifest.ok.grants.fs, [ro('/etc')]);
  assert.match(checkModule(withManifest(tinyModule([0, 1]), 'name = "B"')).manifest.err, /invalid app name/);

  const d = await defaultManifest(tinyModule([0, 1]), false);
  assert.match(d.name, /^app-[0-9a-f]{8}$/);
  assert.deepEqual([d.commands, d.kind, d.launcher, d.grants], [[d.name], 'cli', false, unknownModule()]);
});

test('guest memory is capped at 512 MiB', async () => {
  // No maximum: one is added, and growing past it fails.
  const w = tinyModule([0, 1]);
  const limited = limitMemory(w, checkModule(w).memory);
  const inst = await WebAssembly.instantiate(await WebAssembly.compile(limited));
  const mem = inst.exports.memory;
  assert.throws(() => mem.grow(MAX_MEMORY_PAGES));
  assert.equal(mem.grow(15), 1);
  // A smaller maximum is kept; a minimum past the cap cannot run.
  const small = tinyModule([1, 1, 2]);
  assert.equal(limitMemory(small, checkModule(small).memory), small);
  const big = tinyModule([0, ...leb(MAX_MEMORY_PAGES + 1)]);
  assert.equal(limitMemory(big, checkModule(big).memory), null);
});

// ------------------------------------------------------------ VFS

test('walkAt stays inside its directory', () => {
  const v = new Vfs();
  const home = v.mkdirp('/home/user');
  v.mkdirp('/home/user/d/e');
  v.writeFile('/etc/apps/t.toml', enc.encode('x'));
  v.writeFile('/home/user/f', enc.encode('data'));
  v.symlink('/home/user/esc1', '/etc/apps/t.toml');
  v.symlink('/home/user/esc2', '../../etc/apps/t.toml');
  v.symlink('/home/user/in', 'd/../f');
  v.symlink('/home/user/d/up', '../f');
  v.symlink('/home/user/loop', 'loop');
  v.symlink('/home/user/dl', 'd');

  assert.equal(errno(() => v.walkAt(home, '/etc', true)), E.PERM);
  assert.equal(errno(() => v.walkAt(home, '../../etc', true)), E.PERM);
  assert.equal(errno(() => v.walkAt(home, 'd/../../user/f', true)), E.PERM);
  assert.equal(errno(() => v.walkAt(home, 'esc1', true)), E.PERM);
  assert.equal(errno(() => v.walkAt(home, 'esc2', true)), E.PERM);
  assert.equal(errno(() => v.walkAt(home, 'loop', true)), E.LOOP);
  assert.equal(errno(() => v.walkAt(home, '', true)), E.NOENT);
  assert.equal(errno(() => v.walkAt(home, 'a\0b', true)), E.INVAL);
  assert.equal(errno(() => v.walkAt(home, 'f/x', true)), E.NOTDIR);
  assert.equal(errno(() => v.walkAt(home, 'f/', true)), E.NOTDIR);
  assert.equal(errno(() => v.walkAt(home, 'nope/x', true)), E.NOENT);

  assert.equal(v.walkAt(home, 'in', true).path, '/home/user/f');
  assert.equal(v.walkAt(home, 'd/up', true).path, '/home/user/f');
  assert.equal(v.walkAt(home, 'dl/e', true).path, '/home/user/d/e');
  // Not following the last symlink: the link itself; a missing leaf is named.
  assert.equal(v.walkAt(home, 'esc1', false).node.type, 'symlink');
  const miss = v.walkAt(home, 'd/new', true);
  assert.deepEqual([miss.name, miss.node, miss.parent === v.lookup('/home/user/d')], ['new', undefined, true]);
  assert.deepEqual([v.walkAt(home, '.', true).name, v.walkAt(home, 'd/..', true).path], [null, '/home/user']);
});

test('resolve follows symlinks inside the VFS', () => {
  const v = new Vfs();
  v.mkdirp('/bin');
  v.writeFile('/bin/sh.wasm', new Uint8Array(1));
  v.symlink('/bin/sh', 'sh.wasm');
  v.symlink('/bin/abs', '/bin/sh');
  v.symlink('/bin/loop', 'loop');
  assert.equal(v.resolve('/bin/abs'), '/bin/sh.wasm');
  assert.equal(v.resolve('/../../bin/./sh'), '/bin/sh.wasm');
  assert.equal(errno(() => v.resolve('/bin/loop')), E.INVAL);
  assert.equal(errno(() => v.resolve('/bin/x')), E.NOENT);
  assert.equal(v.resolve('/bin/x', true), '/bin/x');
});

test('vfs changes are reported by path', () => {
  const v = new Vfs();
  const seen = [];
  v.onChange = (p) => seen.push(p);
  const n = v.writeFile('/home/user/a', enc.encode('1'));
  v.write(n, 4, enc.encode('x'));
  assert.deepEqual([...v.read(n, 0, 10)], [0x31, 0, 0, 0, 0x78]);
  v.unlink(v.lookup('/home/user'), 'a');
  assert.deepEqual(seen, ['/home', '/home/user', '/home/user/a', '/home/user/a', '/home/user/a']);
  assert.equal(errno(() => v.truncate(n, 2 ** 31)), E.FBIG);
});

// ------------------------------------------------------------ tty

const sink = () => {
  const s = { out: [], hung: false, output: (b) => s.out.push(...b), hangup: () => (s.hung = true) };
  return s;
};
const str = (b) => new TextDecoder().decode(b instanceof Uint8Array ? b : Uint8Array.from(b));

test('cooked editing', () => {
  const s = sink();
  const t = new Tty(s, 80, 24);
  t.type(enc.encode('héX\x7f\x7fe\r'));
  assert.equal(str(t.read(100)), 'he\n');
  t.type(enc.encode('junk\x15ok\x04\x04'));
  assert.equal(str(t.read(100)), 'ok');
  assert.equal(t.read(100).length, 0);
  assert.equal(t.read(100), null, 'nothing more queued: blocks');
  // Echo: erasing a control character takes two columns.
  s.out = [];
  t.type(Uint8Array.from([1, 0x7f, 0x61, 0x03]));
  assert.equal(str(s.out), '^A\b \b\b \ba^C\r\n');
  assert.equal(t.pollRead(), null);
});

test('^C signals a foreground child, not the leader', () => {
  const t = new Tty(sink(), 80, 24);
  t.leader = t.fg = 1;
  assert.equal(t.type(Uint8Array.of(3)), 0);
  t.fg = 2;
  assert.equal(t.type(Uint8Array.of(3)), 2);
});

test('terminal input is bounded', () => {
  const t = new Tty(sink(), 80, 24);
  t.type(new Uint8Array(MAX_LINE * 2).fill(0x61));
  t.type(enc.encode('\r'));
  assert.equal(t.read(1 << 20).length, MAX_LINE + 1);
  t.setRaw(true);
  for (let i = 0; i < 100_000; i++) t.type(enc.encode('\x1b[24;80R'));
  const queued = t.input.reduce((n, c) => n + c.length, 0);
  assert.ok(queued <= MAX_INPUT + 64, String(queued));
});

test('raw mode passes bytes; ONLCR in cooked mode only', () => {
  const s = sink();
  const t = new Tty(s, 80, 24);
  t.write(enc.encode('a\nb'));
  t.setRaw(true);
  t.write(enc.encode('c\n'));
  assert.equal(str(s.out), 'a\r\nbc\n');
  t.type(Uint8Array.of(0x61, 3, 0x62));
  assert.deepEqual([...t.read(10)], [0x61, 3, 0x62]);
  t.closed = true;
  assert.equal(t.read(10).length, 0);
  assert.deepEqual(t.pollRead(), [0, 1]);
});

test('pipes', () => {
  const p = new Pipe();
  assert.equal(p.read(10), null);
  assert.equal(p.write(new Uint8Array(PIPE_CAP + 10)), PIPE_CAP);
  assert.equal(p.write(Uint8Array.of(1)), 0);
  assert.equal(p.read(PIPE_CAP - 1).length, PIPE_CAP - 1);
  assert.equal(p.read(10).length, 1);
  p.writers = 0;
  assert.equal(p.read(10).length, 0, 'EOF');
  p.readers = 0;
  assert.equal(p.write(Uint8Array.of(1)), -1, 'EPIPE');
});
