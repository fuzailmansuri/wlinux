//! Small tools uutils lacks, linked into coreutils.wasm. Each takes the full
//! argv (argv[0] = tool name) and returns the exit status.

pub mod du;
pub mod find;
pub mod grep;
pub mod misc;

/// Tool name and entry point.
pub type Tool = (&'static str, fn(&[String]) -> i32);

pub const TOOLS: &[Tool] = &[
    ("clear", misc::clear),
    ("du", du::main),
    ("env", misc::env),
    ("find", find::main),
    ("grep", grep::main),
    ("hostname", misc::hostname),
    ("kill", misc::kill),
    ("ps", misc::ps),
    ("which", misc::which),
    ("whoami", misc::whoami),
];
