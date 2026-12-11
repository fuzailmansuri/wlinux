# alacritty_terminal 0.26.0, patched for wasm

A copy of `alacritty_terminal` 0.26.0 as published on crates.io (Apache-2.0,
see `LICENSE-APACHE`; upstream commit 94e7c8874e526b1e67b349d9ba30ddf81669119e),
used only by the web build (`web/display/Cargo.toml`, `[patch.crates-io]`).
The Android build uses the crates.io release.

Why: as published it does not build for any wasm target. Its `polling`
dependency hits `compile_error!` there, `home` has no `home_dir` outside
unix and windows, and the `tty` and `event_loop` modules need a pty. wlinux
uses only the VT state (`Term`, `vte`), never those modules.

Changes (nothing else differs from the published crate):

1. `src/lib.rs`: `pub mod event_loop;` and `pub mod tty;` are behind
   `#[cfg(not(target_family = "wasm"))]`.
2. `Cargo.toml`: `polling` and `home` (used only by those two modules) moved
   from `[dependencies]` to `[target.'cfg(not(target_family = "wasm"))'.dependencies]`.
3. `Cargo.toml`: the `[[test]] ref` target removed, because its 46 MB
   `tests/` directory is not copied. `Cargo.lock`, `Cargo.toml.orig` and
   `.cargo_vcs_info.json` are not copied either.

To update: copy the new release's `src/`, `Cargo.toml`, `LICENSE-APACHE`,
`README.md` and `CHANGELOG.md` here, then apply the three changes again.
