# Rules for every agent on the wlinux team

1. **Read first:** PLAN.md, docs/ARCHITECTURE.md, `abi/*.h`, `crates/api/src/lib.rs`.
   These are the contracts. Code against them exactly.
2. **Stay in your paths** (ownership table in PLAN.md). If you need a change to a
   contract or to someone else's code, do not make it: put the request in your
   report (what, why, proposed signature) and work around it locally with a
   `// TODO(head): ...` comment.
3. **Builds only through `scripts/build`** (one global lock, low priority, job
   count chosen from free RAM). Never call `cargo`, `gradle`, `gradlew` or
   `rustc` directly, never `cargo clean`, never start the Android emulator,
   never install system packages or new toolchains. `cargo fetch`, `cargo tree`
   and reading sources are fine. Ask the head before adding a dependency over
   ~1 MB of source, or one that needs a C toolchain.
4. **Verify APIs from source, not memory.** Dependencies are under
   `~/.cargo/registry/src/*/<crate>-<version>/` (wasmtime and wasmtime-wasi 51.0.1,
   jni 0.22.4). Android/Gradle: check what is installed under `~/Android/Sdk`.
5. **Simple first.** The minimum code that meets the contract and passes tests.
   No speculative options, no abstractions for single use. Comments say why,
   not what.
6. **Test on the host.** Every crate has host tests that run in seconds to a
   minute; keep them that way. Guest apps are tested by running them through
   wlx-core where possible.
7. **No git commits or pushes.** The head handles version control.
8. **Security is a feature:** guest input (pointers, lengths, paths, manifests,
   package bytes) is hostile. Never panic on it; return an errno.
9. **Final report** (your last message), in this order:
   - Files created/changed.
   - What works, with the exact check commands you ran and their result.
   - What is stubbed or missing.
   - Contract change requests for the head.
   - Known bugs or risks.
