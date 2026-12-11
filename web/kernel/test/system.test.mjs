// The whole kernel worker's System under Node: the rootfs from web/rootfs and
// the real display.wasm (both from `scripts/web build`), guests on
// worker_threads, the main-thread ops of docs/WEB.md. No IndexedDB here: the
// reload test is the browser one (web/tests/kernel-e2e.spec.mjs).
import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { boot, haveRootfs } from './helpers.mjs';
import { spinModule } from './wasm.mjs';

const skip = haveRootfs() ? false : 'no web/rootfs or display.wasm: run `scripts/web build`';
let b;

before(async () => {
  if (!skip) b = await boot();
});
after(async () => {
  await b?.stop();
});

async function shell() {
  const id = await b.sys.op('openTerminal');
  assert.ok(id > 0, `openTerminal: ${id}`);
  await b.waitFor(id, '$ ');
  return id;
}

test('the shell runs pipelines and files', { skip }, async () => {
  const id = await shell();
  assert.equal(await b.run(id, 'ls /bin | wc -l'), '100\n');
  assert.equal(await b.run(id, 'echo hi > f.txt; cat f.txt'), 'hi\n');
  assert.equal(await b.run(id, 'seq 1 5 | sort -r | head -n 2'), '5\n4\n');
  assert.equal(await b.run(id, 'pwd; echo $HOME'), '/home/user\n/home/user\n');
  assert.equal(await b.run(id, 'echo x > /etc/x; echo y > /tmp/y && cat /tmp/y'), 'sh: /etc/x: Operation not permitted\ny\n');
  assert.equal(await b.run(id, 'cat /nope; echo $?'), 'cat: /nope: No such file or directory\n1\n');
  assert.equal(await b.run(id, 'mkdir -p d/e && cd d && pwd && cd .. && ls'), '/home/user/d\nd  f.txt\n');
  assert.equal(await b.run(id, 'yes | head -c 200000 | wc -c'), '200000\n');
});

test('ops: apps, files under /home/user, flush', { skip }, async () => {
  const op = (o, a) => b.sys.op(o, a);
  const apps = await op('listApps');
  assert.deepEqual(apps.map((a) => a.name), ['brookbend', 'coreutils', 'huekeeper', 'imgview', 'paint', 'sh']);
  assert.deepEqual(Object.keys(apps[0]), ['name', 'title', 'version', 'kind', 'commands', 'icon', 'launcher', 'grants']);
  assert.equal(await op('launch', { app: 'nope' }), -44);

  assert.equal(await op('fsMkdir', { path: '/home/user/docs' }), null);
  assert.equal(await op('fsWrite', { path: '/home/user/docs/a.txt', bytes: new TextEncoder().encode('abc') }), null);
  const list = await op('fsList', { path: '/home/user/docs' });
  assert.deepEqual(list.map(({ name, dir, link, size }) => ({ name, dir, link, size })), [{ name: 'a.txt', dir: false, link: false, size: 3 }]);
  assert.ok(Math.abs(list[0].mtime - Date.now()) < 60_000, 'mtime is in ms');
  assert.equal(await op('fsRename', { from: '/home/user/docs/a.txt', to: '/home/user/docs/b.txt' }), null);
  const read = await op('fsRead', { path: '/home/user/docs/b.txt' });
  assert.equal(new TextDecoder().decode(read), 'abc');
  await assert.rejects(op('fsRead', { path: '/etc/profile' }));
  await assert.rejects(op('fsWrite', { path: '/home/user/../../etc/x', bytes: new Uint8Array(1) }));
  await assert.rejects(op('fsList', { path: 'relative' }));
  assert.equal(await op('fsDelete', { path: '/home/user/docs' }), null);
  await assert.rejects(op('fsList', { path: '/home/user/docs' }));
  assert.equal(await op('flush'), null);
  assert.match((await op('inspectPackage', { bytes: new Uint8Array(4) })).error, /not a WebAssembly module/);
  await assert.rejects(op('nope'), /unknown op/);
});

test('a guest that spins forever is killed', { skip }, async () => {
  const wasm = spinModule();
  const { manifest } = await b.sys.op('inspectPackage', { bytes: wasm });
  manifest.commands = ['spin'];
  assert.deepEqual(await b.sys.op('installPackage', { bytes: wasm, manifestJson: JSON.stringify(manifest) }), { ok: true });

  // ^C in the terminal: the foreground child never makes a syscall again.
  const id = await shell();
  const from = b.text(id).length;
  await b.sys.op('text', { text: 'spin\n' });
  await new Promise((r) => setTimeout(r, 300));
  assert.ok(b.sys.kernel.processes().some((p) => p.name === 'spin'));
  const t0 = Date.now();
  await b.sys.op('text', { text: '\x03' });
  await b.waitFor(id, /\^C[^]*\$ /, from, 5000);
  assert.ok(Date.now() - t0 < 3000);
  assert.ok(!b.sys.kernel.processes().some((p) => p.name === 'spin'));
  assert.equal(await b.run(id, 'echo $?'), '130\n');

  // The kill op on a launched spinner (a terminal of its own).
  const pid = await b.sys.op('launch', { app: manifest.name });
  assert.ok(pid > 0);
  await new Promise((r) => setTimeout(r, 200));
  await b.sys.op('kill', { pid });
  assert.equal(await b.sys.kernel.waitExit(pid), 137);
  assert.equal(await b.sys.op('uninstall', { app: manifest.name }), true);
});
