//! coreutils.wasm: one multicall binary for the uutils tools plus a few small
//! tools uutils lacks (grep, ps, kill, clear, find, du, which, env, whoami,
//! hostname). Dispatches on the basename of argv[0] (/bin/<tool> is a symlink
//! to coreutils.wasm), or on argv[1] when called as `coreutils <tool> ...`.

use std::ffi::OsString;

macro_rules! uutils {
    ($($name:literal => $krate:ident),* $(,)?) => {
        const UUTILS: &[&str] = &[$($name),*];

        fn run_uutil(name: &str, args: Vec<OsString>) -> Option<i32> {
            Some(match name {
                $($name => $krate::uumain(args.into_iter()),)*
                _ => return None,
            })
        }
    };
}

uutils! {
    "[" => uu_test, "arch" => uu_arch, "b2sum" => uu_b2sum, "base32" => uu_base32,
    "base64" => uu_base64, "basename" => uu_basename, "basenc" => uu_basenc, "cat" => uu_cat,
    "cksum" => uu_cksum, "comm" => uu_comm, "cp" => uu_cp, "csplit" => uu_csplit,
    "cut" => uu_cut, "date" => uu_date, "dd" => uu_dd, "dir" => uu_dir,
    "dircolors" => uu_dircolors, "dirname" => uu_dirname, "echo" => uu_echo, "expand" => uu_expand,
    "expr" => uu_expr, "factor" => uu_factor, "false" => uu_false, "fmt" => uu_fmt,
    "fold" => uu_fold, "head" => uu_head, "hostid" => uu_hostid, "join" => uu_join,
    "link" => uu_link, "ln" => uu_ln, "ls" => uu_ls, "md5sum" => uu_md5sum,
    "mkdir" => uu_mkdir, "mktemp" => uu_mktemp, "mv" => uu_mv, "nl" => uu_nl,
    "nproc" => uu_nproc, "numfmt" => uu_numfmt, "od" => uu_od, "paste" => uu_paste,
    "pathchk" => uu_pathchk, "pr" => uu_pr, "printenv" => uu_printenv, "printf" => uu_printf,
    "ptx" => uu_ptx, "pwd" => uu_pwd, "readlink" => uu_readlink, "realpath" => uu_realpath,
    "rm" => uu_rm, "rmdir" => uu_rmdir, "seq" => uu_seq, "sha1sum" => uu_sha1sum,
    "sha224sum" => uu_sha224sum, "sha256sum" => uu_sha256sum, "sha384sum" => uu_sha384sum,
    "sha512sum" => uu_sha512sum, "shred" => uu_shred, "shuf" => uu_shuf, "sleep" => uu_sleep,
    "sort" => uu_sort, "split" => uu_split, "sum" => uu_sum, "tac" => uu_tac,
    "tail" => uu_tail, "tee" => uu_tee, "test" => uu_test, "touch" => uu_touch,
    "tr" => uu_tr, "true" => uu_true, "truncate" => uu_truncate, "tsort" => uu_tsort,
    "tty" => uu_tty, "uname" => uu_uname, "unexpand" => uu_unexpand, "uniq" => uu_uniq,
    "unlink" => uu_unlink, "vdir" => uu_vdir, "wc" => uu_wc, "yes" => uu_yes,
}

use extras::TOOLS as EXTRAS;

/// "/bin/ls" -> "ls", "coreutils.wasm" -> "coreutils".
fn tool_name(arg: &OsString) -> String {
    let s = arg.to_string_lossy();
    let base = s.rsplit('/').next().unwrap_or("");
    base.strip_suffix(".wasm").unwrap_or(base).to_string()
}

/// Every command this binary provides, sorted.
fn commands() -> Vec<&'static str> {
    let mut all: Vec<&str> = UUTILS.iter().copied().chain(EXTRAS.iter().map(|e| e.0)).collect();
    all.sort_unstable();
    all
}

fn run(name: &str, args: Vec<OsString>) -> Option<i32> {
    if let Some((_, f)) = EXTRAS.iter().find(|e| e.0 == name) {
        let args: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        return Some(f(&args));
    }
    if !UUTILS.contains(&name) {
        return None;
    }
    let canonical = match name {
        "[" => "test",
        "dir" | "vdir" => "ls",
        n => n,
    };
    if let Err(e) = uucore::locale::setup_localization(canonical) {
        eprintln!("{name}: localization unavailable: {e}");
    }
    run_uutil(name, args)
}

fn main() {
    // WASI has no inherited working directory: the shell passes it in $PWD.
    if let Ok(pwd) = std::env::var("PWD") {
        let _ = std::env::set_current_dir(pwd);
    }
    let mut args: Vec<OsString> = std::env::args_os().collect();
    let mut name = args.first().map(tool_name).unwrap_or_default();
    if name == "coreutils" {
        let sub = args.get(1).map(|a| a.to_string_lossy().into_owned());
        match sub.as_deref() {
            None | Some("--help" | "-h") => {
                println!("Usage: coreutils <command> [args...]   (or call it through /bin/<command>)");
                println!("Commands: {}", commands().join(" "));
                std::process::exit(0);
            }
            Some("--list") => {
                for c in commands() {
                    println!("{c}");
                }
                std::process::exit(0);
            }
            Some(_) => {
                args.remove(0);
                name = tool_name(&args[0]);
                uucore::set_utility_is_second_arg();
            }
        }
    }
    match run(&name, args) {
        Some(code) => std::process::exit(code),
        None => {
            eprintln!("coreutils: unknown command '{name}' (try: coreutils --list)");
            std::process::exit(127);
        }
    }
}
