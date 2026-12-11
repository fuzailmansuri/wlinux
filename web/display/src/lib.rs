//! wlx-display-web: the wlinux display server (crates/display) as a WASI
//! reactor for the web. `display.js` is its only caller; it exposes the
//! `Display` of docs/WEB.md ("Kernel worker <-> display").

pub mod keymap;

#[cfg(target_family = "wasm")]
mod abi;
