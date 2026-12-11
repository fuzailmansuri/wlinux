// Guest paths (crates/core/src/fs.rs and manifest.rs: normalize, absolute,
// is_under, rw_allowed).

/** "/a/./b//c/.." → "/a/b". ".." stops at "/". */
export function normalize(path) {
  const out = [];
  for (const c of path.split('/')) {
    if (c === '' || c === '.') continue;
    if (c === '..') out.pop();
    else out.push(c);
  }
  return '/' + out.join('/');
}

/** `path` made absolute against `cwd`, normalized. */
export function absolute(cwd, path) {
  return normalize(path.startsWith('/') ? path : `${cwd}/${path}`);
}

/** Whether the normalized `path` is `dir` or lies below it. */
export function isUnder(path, dir) {
  return dir === '/' || path === dir || (path.startsWith(dir) && path[dir.length] === '/');
}

/** Rule 1: "/", "/bin", "/etc", "/usr" and everything below them are never writable. */
export function rwAllowed(path) {
  return path !== '/' && !['/bin', '/etc', '/usr'].some((d) => isUnder(path, d));
}
