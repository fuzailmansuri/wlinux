# sunset 0.6.0, patched for the ssh command

A copy of `sunset` 0.6.0 as published on crates.io (0BSD, see `LICENSE`;
upstream commit cb7fbe2c7ba0258a2e9c853668495cc6fc93d502), used by
`userland/ssh` through `[patch.crates-io]` in `userland/Cargo.toml`.

Why: as published, a client cannot say that its input has ended, so
`echo x | ssh host cat` never finishes, and the fixed 1000-byte receive window
limits a session to about 20 kB/s at 50 ms round trip.

Changes (each marked "wlinux patch"; nothing else differs):

1. `src/runner.rs`, `src/channel.rs`: new `Runner::send_channel_eof`.
2. `src/config.rs`: with the `larger` feature, a 1 MiB window and 32 KiB packets.
3. `src/cliauth.rs`: after the last key is refused, a password is asked for
   only if the server accepts passwords.
4. `Cargo.toml`: the dev-dependencies removed (tests are not run here).
   `docs/`, `testing/`, `Cargo.lock`, `Cargo.toml.orig` and
   `.cargo_vcs_info.json` are not copied.

To update: copy the new release's `src/`, `Cargo.toml`, `build.rs`, `LICENSE`,
`README.md` and `changelog.md` here, then apply the changes again.
