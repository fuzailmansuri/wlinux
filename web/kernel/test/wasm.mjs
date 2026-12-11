// Hand-built wasm modules for the tests (no toolchain needed).
const enc = new TextEncoder();

export const leb = (n) => {
  const out = [];
  do {
    let b = n & 0x7f;
    n >>>= 7;
    if (n) b |= 0x80;
    out.push(b);
  } while (n);
  return out;
};
const section = (id, body) => [id, ...leb(body.length), ...body];
const name = (s) => [...leb(s.length), ...enc.encode(s)];

/**
 * A command module whose `_start` runs `body` (default: returns at once),
 * with memory `limits` ([flags, min, max?] as encoded) and one function
 * import from each module in `imports`.
 */
export function tinyModule(limits = [0, 1], imports = [], body = [0x0b]) {
  const imp = imports.length ? section(2, [...leb(imports.length), ...imports.flatMap((m) => [...name(m), ...name('f'), 0, 0])]) : [];
  return Uint8Array.from([
    0, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
    ...section(1, [1, 0x60, 0, 0]),
    ...imp,
    ...section(3, [1, 0]),
    ...section(5, [1, ...limits]),
    ...section(7, [2, ...name('_start'), 0, imports.length, ...name('memory'), 2, 0]),
    ...section(10, [1, ...leb(body.length + 1), 0, ...body]),
  ]);
}

/** A guest that spins forever without a single syscall: `loop br 0 end`. */
export const spinModule = () => tinyModule([0, 1], [], [0x03, 0x40, 0x0c, 0, 0x0b, 0x0b]);

/** `wasm` with a wlinux.manifest custom section holding `toml`. */
export const withManifest = (wasm, toml) =>
  Uint8Array.from([...wasm, ...section(0, [...name('wlinux.manifest'), ...enc.encode(toml)])]);
