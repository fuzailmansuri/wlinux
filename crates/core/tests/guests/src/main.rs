//! `t`: one wasm32-wasip1 test guest with many subcommands, driven by
//! crates/core/tests/kernel.rs. Talks to the host through raw lnx_* imports.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::time::Duration;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StdioT {
    kind: u32,
    handle: u32,
    path_ptr: u32,
    path_len: u32,
    flags: u32,
}

#[link(wasm_import_module = "lnx_proc")]
unsafe extern "C" {
    #[link_name = "spawn"]
    fn lnx_spawn(
        path: *const u8,
        path_len: u32,
        argv: *const u8,
        argv_len: u32,
        argc: u32,
        env: *const u8,
        env_len: u32,
        envc: u32,
        cwd: *const u8,
        cwd_len: u32,
        stdio: *const StdioT,
        ret_pid: *mut i32,
    ) -> u32;
    #[link_name = "wait"]
    fn lnx_wait(pid: i32, flags: u32, ret_pid: *mut i32, ret_status: *mut i32) -> u32;
    #[link_name = "kill"]
    fn lnx_kill(pid: i32, sig: u32) -> u32;
    #[link_name = "getpid"]
    fn lnx_getpid() -> i32;
    #[link_name = "pipe"]
    fn lnx_pipe(ret: *mut u32) -> u32;
    #[link_name = "handle_read"]
    fn lnx_handle_read(h: u32, buf: *mut u8, len: u32, ret_n: *mut u32) -> u32;
    #[link_name = "handle_write"]
    fn lnx_handle_write(h: u32, buf: *const u8, len: u32, ret_n: *mut u32) -> u32;
    #[link_name = "handle_close"]
    fn lnx_handle_close(h: u32) -> u32;
    #[link_name = "proc_list"]
    fn lnx_proc_list(buf: *mut u8, len: u32, ret_len: *mut u32) -> u32;
}

#[link(wasm_import_module = "lnx_tty")]
unsafe extern "C" {
    #[link_name = "get_size"]
    fn tty_get_size(fd: u32, cols: *mut u32, rows: *mut u32) -> u32;
    #[link_name = "set_mode"]
    fn tty_set_mode(fd: u32, mode: u32) -> u32;
    #[link_name = "set_foreground"]
    fn tty_set_foreground(pid: i32) -> u32;
}

#[link(wasm_import_module = "lnx_gfx")]
unsafe extern "C" {
    #[link_name = "window_create"]
    fn gfx_create(title: *const u8, len: u32, w: u32, h: u32, flags: u32, ret: *mut u32) -> u32;
    #[link_name = "window_destroy"]
    fn gfx_destroy(id: u32) -> u32;
    #[link_name = "window_set_title"]
    fn gfx_title(id: u32, title: *const u8, len: u32) -> u32;
    #[link_name = "window_size"]
    fn gfx_size(id: u32, w: *mut u32, h: *mut u32) -> u32;
    #[link_name = "window_present"]
    fn gfx_present(id: u32, px: *const u8, w: u32, h: u32, stride: u32) -> u32;
    #[link_name = "poll_event"]
    fn gfx_poll(timeout_ms: i32, ev: *mut u8) -> u32;
    #[link_name = "display_info"]
    fn gfx_info(ret: *mut u32) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PollT {
    kind: u32,
    id: u32,
    events: u32,
    revents: u32,
}

#[link(wasm_import_module = "lnx_net")]
unsafe extern "C" {
    #[link_name = "connect"]
    fn net_connect(host: *const u8, len: u32, port: u32, timeout_ms: u32, ret: *mut u32) -> u32;
    #[link_name = "recv"]
    fn net_recv(h: u32, buf: *mut u8, len: u32, ret_n: *mut u32) -> u32;
    #[link_name = "send"]
    fn net_send(h: u32, buf: *const u8, len: u32, ret_n: *mut u32) -> u32;
    #[link_name = "poll"]
    fn net_poll(fds: *mut PollT, count: u32, timeout_ms: i32, ret_n: *mut u32) -> u32;
}

const BAD: usize = 0xFFFF_FFF0;

enum Io {
    Inherit,
    Handle(u32),
    File(String, u32),
}

fn spawn(path: &str, argv: &[String], cwd: &str, io: [Io; 3]) -> Result<i32, u32> {
    let mut a = Vec::new();
    for s in argv {
        a.extend_from_slice(s.as_bytes());
        a.push(0);
    }
    let env = b"A=1\0PWD=/bogus\0";
    let mut st = [StdioT::default(); 3];
    for (i, x) in io.iter().enumerate() {
        st[i] = match x {
            Io::Inherit => StdioT::default(),
            Io::Handle(h) => StdioT { kind: 1, handle: *h, ..Default::default() },
            Io::File(p, f) => StdioT { kind: 3, path_ptr: p.as_ptr() as u32, path_len: p.len() as u32, flags: *f, handle: 0 },
        };
    }
    let mut pid = 0;
    let e = unsafe {
        lnx_spawn(
            path.as_ptr(),
            path.len() as u32,
            a.as_ptr(),
            a.len() as u32,
            argv.len() as u32,
            env.as_ptr(),
            env.len() as u32,
            2,
            cwd.as_ptr(),
            cwd.len() as u32,
            st.as_ptr(),
            &mut pid,
        )
    };
    if e == 0 { Ok(pid) } else { Err(e) }
}

fn spawn_simple(argv: &[&str], io: [Io; 3]) -> i32 {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    spawn(&argv[0], &argv, "", io).expect("spawn")
}

fn wait(pid: i32, flags: u32) -> (u32, i32, i32) {
    let (mut p, mut s) = (0, 0);
    let e = unsafe { lnx_wait(pid, flags, &mut p, &mut s) };
    (e, p, s)
}

fn pipe() -> (u32, u32) {
    let mut h = [0u32; 2];
    assert_eq!(unsafe { lnx_pipe(h.as_mut_ptr()) }, 0);
    (h[0], h[1])
}

fn hread(h: u32, buf: &mut [u8]) -> Result<usize, u32> {
    let mut n = 0;
    match unsafe { lnx_handle_read(h, buf.as_mut_ptr(), buf.len() as u32, &mut n) } {
        0 => Ok(n as usize),
        e => Err(e),
    }
}

fn hwrite(h: u32, buf: &[u8]) -> u32 {
    let mut n = 0;
    unsafe { lnx_handle_write(h, buf.as_ptr(), buf.len() as u32, &mut n) }
}

fn close(h: u32) -> u32 {
    unsafe { lnx_handle_close(h) }
}

fn proc_list() -> String {
    let mut buf = vec![0u8; 8192];
    let mut n = 0;
    assert_eq!(unsafe { lnx_proc_list(buf.as_mut_ptr(), buf.len() as u32, &mut n) }, 0);
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn out(s: &str) {
    let mut o = std::io::stdout();
    let _ = o.write_all(s.as_bytes());
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

fn read_line() -> Option<String> {
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches('\n').to_string()),
    }
}

const T: &str = "/bin/t";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    let rest = |i: usize| args.get(i..).unwrap_or(&[]).to_vec();
    let inherit = || [Io::Inherit, Io::Inherit, Io::Inherit];
    match arg(1) {
        "exit" => std::process::exit(arg(2).parse().unwrap_or(0)),
        "echo" => out(&rest(2).join(" ")),
        "env" => out(&format!(
            "PWD={} A={}",
            std::env::var("PWD").unwrap_or_default(),
            std::env::var("A").unwrap_or_default()
        )),
        "cat" => {
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
            let _ = std::io::stdout().write_all(&buf);
        }
        "count" => {
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
            out(&format!("count={}", buf.len()));
        }
        "spin" => {
            let mut x = 0u64;
            loop {
                x = std::hint::black_box(x.wrapping_add(1));
            }
        }
        "sleep" => sleep_ms(arg(2).parse().unwrap_or(0)),
        "tty" => {
            let (mut c, mut r) = (0, 0);
            let e = unsafe { tty_get_size(0, &mut c, &mut r) };
            out(&format!(
                "isatty={} {} size={e}:{c}x{r}",
                std::io::stdin().is_terminal(),
                std::io::stdout().is_terminal()
            ));
        }
        "readline" => {
            while let Some(l) = read_line() {
                out(&format!("got:{l}"));
            }
            out("eof");
        }
        "rawecho" => {
            unsafe { tty_set_mode(0, 1) };
            out("raw on");
            let mut got = Vec::new();
            let mut b = [0u8; 64];
            'outer: loop {
                match std::io::stdin().read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for &x in &b[..n] {
                            if x == b'q' {
                                break 'outer;
                            }
                            got.push(x);
                        }
                    }
                }
            }
            unsafe { tty_set_mode(0, 0) };
            let hex: String = got.iter().map(|x| format!("{x:02x}")).collect();
            out(&format!("raw:{hex}"));
        }
        "setraw" => {
            unsafe { tty_set_mode(0, 1) };
        }
        "fs" => {
            let mut res = Vec::new();
            for a in rest(2) {
                let (op, path) = a.split_once(':').unwrap_or(("?", ""));
                let ok = match op {
                    "r" => std::fs::read(path).is_ok(),
                    "w" => std::fs::write(path, b"x").is_ok(),
                    "l" => std::fs::read_dir(path).is_ok(),
                    _ => false,
                };
                res.push(format!("{a}={}", if ok { "ok" } else { "err" }));
            }
            out(&res.join(" "));
        }
        // spawnx PATH [out=FILE] [cwd=DIR] -- ARGV...
        "spawnx" => {
            let path = arg(2).to_string();
            let mut cwd = String::new();
            let mut io = inherit();
            let mut i = 3;
            while i < args.len() && args[i] != "--" {
                if let Some(f) = args[i].strip_prefix("out=") {
                    io[1] = Io::File(f.to_string(), 2 | 4 | 8);
                } else if let Some(d) = args[i].strip_prefix("cwd=") {
                    cwd = d.to_string();
                }
                i += 1;
            }
            match spawn(&path, &rest(i + 1), &cwd, io) {
                Ok(pid) => {
                    let (e, _, s) = wait(pid, 0);
                    out(&format!("spawn=0 wait={e} status={s}"));
                }
                Err(e) => out(&format!("spawn={e}")),
            }
        }
        "pipeline" => {
            let (r, w) = pipe();
            let a = spawn_simple(&[T, "echo", "hello", "world"], [Io::Inherit, Io::Handle(w), Io::Inherit]);
            let b = spawn_simple(&[T, "count"], [Io::Handle(r), Io::Inherit, Io::Inherit]);
            close(r);
            close(w);
            let (_, _, sa) = wait(a, 0);
            let (_, _, sb) = wait(b, 0);
            out(&format!("pipeline {sa} {sb}"));
        }
        "handles" => {
            let (r, w) = pipe();
            let c = spawn_simple(&[T, "echo", "abc"], [Io::Inherit, Io::Handle(w), Io::Inherit]);
            close(w);
            let mut got = Vec::new();
            let mut b = [0u8; 3];
            while let Ok(n) = hread(r, &mut b) {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&b[..n]);
            }
            wait(c, 0);
            let wr_on_r = hwrite(r, b"x");
            let (r2, w2) = pipe();
            let rd_on_w = hread(w2, &mut b).err().unwrap_or(0);
            let argv = vec![T.to_string(), "cat".to_string()];
            let wrongdir = spawn(T, &argv, "", [Io::Handle(w2), Io::Inherit, Io::Inherit]).err().unwrap_or(0);
            let unknown = spawn(T, &argv, "", [Io::Handle(777), Io::Inherit, Io::Inherit]).err().unwrap_or(0);
            let c1 = close(r);
            let c2 = close(r);
            close(r2);
            out(&format!(
                "read={} wr_on_r={wr_on_r} rd_on_w={rd_on_w} wrongdir={wrongdir} unknown={unknown} close={c1} close2={c2}",
                String::from_utf8_lossy(&got).trim_end()
            ));
            close(w2);
        }
        "epipe" => {
            let (r, w) = pipe();
            close(r);
            out(&format!("epipe={}", hwrite(w, b"x")));
        }
        "readpipe" => {
            let (r, _w) = pipe();
            out("reading");
            let mut b = [0u8; 8];
            let res = hread(r, &mut b);
            out(&format!("returned {res:?}"));
        }
        "wnohang" => {
            let c = spawn_simple(&[T, "sleep", "100000"], inherit());
            let (e1, _, _) = wait(c, 1);
            let k = unsafe { lnx_kill(c, 15) };
            let (_, p, s) = wait(c, 0);
            let (e3, _, _) = wait(-1, 1);
            out(&format!("nohang={e1} kill={k} pid_ok={} status={s} echild={e3}", p == c));
        }
        // kill_child [pipe] ARGV...: start it, kill it after 300 ms, report.
        "kill_child" => {
            let (argv, io, keep) = if arg(2) == "pipe" {
                let (r, w) = pipe();
                (rest(3), [Io::Handle(r), Io::Inherit, Io::Inherit], Some((r, w)))
            } else {
                (rest(2), inherit(), None)
            };
            let c = spawn(&argv[0], &argv, "", io).expect("spawn");
            if let Some((r, _)) = keep {
                close(r);
            }
            sleep_ms(300);
            let k = unsafe { lnx_kill(c, 9) };
            let (_, _, s) = wait(c, 0);
            out(&format!("kill={k} status={s}"));
        }
        "kill_other" => {
            let pid: i32 = arg(2).parse().unwrap_or(0);
            out(&format!("kill={}", unsafe { lnx_kill(pid, 9) }));
        }
        "ps" => {
            let c = spawn_simple(&[T, "sleep", "100000"], inherit());
            let list = proc_list();
            let mut n = 0;
            let small = unsafe { lnx_proc_list(std::ptr::null_mut(), 0, &mut n) };
            unsafe { lnx_kill(c, 9) };
            wait(c, 0);
            out(&format!("{list}small={small} need_ok={} me={}", n as usize == list.len(), unsafe { lnx_getpid() }));
        }
        "zombie" => {
            let c = spawn_simple(&[T, "exit", "4"], inherit());
            sleep_ms(500);
            let list = proc_list();
            let (_, _, s) = wait(c, 0);
            out(&format!("{list}status={s}"));
        }
        "orphan" => {
            let c = spawn_simple(&[T, "sleep", "100000"], inherit());
            out(&format!("child={c}"));
        }
        // fg ARGV...: run it in the foreground, then read one line ourselves.
        "fg" => {
            let argv = rest(2);
            let c = spawn(&argv[0], &argv, "", inherit()).expect("spawn");
            let e = unsafe { tty_set_foreground(c) };
            out(&format!("fg set {e}"));
            let (_, _, s) = wait(c, 0);
            out(&format!("child={s}"));
            unsafe { tty_set_foreground(0) };
            out("back");
            let l = read_line().unwrap_or_default();
            out(&format!("got:{l}"));
        }
        "fg_bad" => {
            let pid: i32 = arg(2).parse().unwrap_or(0);
            out(&format!("fg={}", unsafe { tty_set_foreground(pid) }));
        }
        "grow" => {
            let pages: usize = arg(2).parse().unwrap_or(0);
            let r = core::arch::wasm32::memory_grow(0, pages);
            out(if r == usize::MAX { "grow=err" } else { "grow=ok" });
        }
        "notty" => {
            let (mut c, mut r) = (0, 0);
            let size = unsafe { tty_get_size(0, &mut c, &mut r) };
            let mode = unsafe { tty_set_mode(1, 1) };
            let fg = unsafe { tty_set_foreground(0) };
            std::process::exit(if size == 59 && mode == 59 { fg as i32 } else { 1 });
        }
        "badptr" => unsafe {
            let bad = BAD as *mut u32;
            let pipe = lnx_pipe(bad);
            let wait = lnx_wait(-1, 0, bad as *mut i32, bad as *mut i32);
            let mut n = 0;
            let list = lnx_proc_list(bad as *mut u8, 0x1000_0000, &mut n);
            let mut b = [0u8; 4];
            let read = lnx_handle_read(12345, b.as_mut_ptr(), 4, &mut n);
            let mut pid = 0;
            let st = [StdioT::default(); 3];
            let spawn = lnx_spawn(BAD as *const u8, 100, b.as_ptr(), 0, 0, b.as_ptr(), 0, 0, b.as_ptr(), 0, st.as_ptr(), &mut pid);
            let argc = lnx_spawn(T.as_ptr(), 6, b.as_ptr(), 0, 5, b.as_ptr(), 0, 0, b.as_ptr(), 0, st.as_ptr(), &mut pid);
            let close = lnx_handle_close(999);
            let sig = lnx_kill(1, 99);
            let size = tty_get_size(0, bad, bad);
            let mode = tty_set_mode(0, 7);
            out(&format!(
                "pipe={pipe} wait={wait} list={list} read={read} spawn={spawn} argc={argc} close={close} sig={sig} size={size} mode={mode}"
            ));
        },
        "gfx" => unsafe {
            let mut id = 0;
            let create = gfx_create(b"hello".as_ptr(), 5, 64, 32, 1, &mut id);
            let mut ev = [0u8; 32];
            let n = gfx_poll(1000, ev.as_mut_ptr());
            let le = |i: usize| u32::from_le_bytes([ev[i], ev[i + 1], ev[i + 2], ev[i + 3]]);
            let mut px = vec![0u8; 64 * 32 * 4];
            px[..4].copy_from_slice(&[1, 2, 3, 255]);
            let present = gfx_present(id, px.as_ptr(), 64, 32, 256);
            let stride = gfx_present(id, px.as_ptr(), 64, 32, 100);
            let fault = gfx_present(id, BAD as *const u8, 64, 32, 256);
            let (mut w, mut h) = (0, 0);
            let size = gfx_size(id, &mut w, &mut h);
            let mut info = [0u32; 4];
            let display = gfx_info(info.as_mut_ptr());
            let title = gfx_title(id, b"t2".as_ptr(), 2);
            let destroy = gfx_destroy(id);
            let destroy2 = gfx_destroy(id);
            out(&format!(
                "create={create} ev={n} type={} xy={}x{} present={present} stride={stride} fault={fault} size={size}:{w}x{h} display={display}:{}x{}:{}:{} title={title} destroy={destroy} destroy2={destroy2}",
                le(0), le(8), le(12), info[0], info[1], info[2], info[3]
            ));
            if arg(2) == "wait" {
                gfx_create(b"w".as_ptr(), 1, 10, 10, 1, &mut id);
                gfx_poll(0, ev.as_mut_ptr());
                out("waiting");
                loop {
                    gfx_poll(-1, ev.as_mut_ptr());
                }
            }
        },
        // net HOST PORT TIMEOUT: sends typed lines, prints what arrives, until
        // the peer closes.
        "net" => unsafe {
            let (host, mut h, mut n) = (arg(2), 0, 0);
            let port = arg(3).parse().unwrap_or(0);
            let e = net_connect(host.as_ptr(), host.len() as u32, port, arg(4).parse().unwrap_or(0), &mut h);
            out(&format!("connect={e}"));
            if e != 0 {
                return;
            }
            let mut b = [0u8; 256];
            let again = net_recv(h, b.as_mut_ptr(), 256, &mut n);
            let mut p = [PollT { kind: 0, id: 0, events: 1, revents: 9 }, PollT { kind: 1, id: h, events: 1, revents: 9 }];
            // Often enough that a waker or fd left behind by each would show.
            let mut idle = true;
            for _ in 0..3000 {
                idle &= net_poll(p.as_mut_ptr(), 2, 0, &mut n) == 0 && n == 0 && p[0].revents == 0 && p[1].revents == 0;
            }
            let timeout = net_poll(p.as_mut_ptr(), 2, 50, &mut n);
            let mut w = PollT { kind: 1, id: h, events: 2, revents: 0 };
            let writable = net_poll(&mut w, 1, -1, &mut n);
            out(&format!("again={again} idle={idle} timeout={timeout} writable={writable}:{n}:{}", w.revents));
            loop {
                let e = net_poll(p.as_mut_ptr(), 2, -1, &mut n);
                if e != 0 {
                    out(&format!("poll={e}"));
                    return;
                }
                if p[0].revents & 1 != 0 {
                    let l = read_line().unwrap_or_default();
                    net_send(h, l.as_ptr(), l.len() as u32, &mut n);
                }
                if p[1].revents & 1 != 0 {
                    let e = net_recv(h, b.as_mut_ptr(), 256, &mut n);
                    if e != 0 || n == 0 {
                        out(&format!("end={e}"));
                        break;
                    }
                    out(&format!("sock:{}", String::from_utf8_lossy(&b[..n as usize])));
                }
            }
            // A connection is not a pipe, and closing it ends it.
            let read = hread(h, &mut b).err().unwrap_or(0);
            let argv = vec![T.to_string(), "cat".to_string()];
            let stdio = spawn(T, &argv, "", [Io::Handle(h), Io::Inherit, Io::Inherit]).err().unwrap_or(0);
            let closed = close(h);
            let after = net_send(h, b.as_ptr(), 1, &mut n);
            let poll_after = net_poll(p.as_mut_ptr(), 2, 0, &mut n);
            out(&format!("read={read} stdio={stdio} close={closed} send={after} poll={poll_after}"));
        },
        // netbad PORT: hostile arguments, with a live connection to PORT.
        "netbad" => unsafe {
            let (mut h, mut n) = (0, 0);
            let port: u32 = arg(2).parse().unwrap_or(0);
            let ok = net_connect(b"127.0.0.1".as_ptr(), 9, port, 5000, &mut h);
            let badp = BAD as *mut u32;
            let host = net_connect(BAD as *const u8, 100, port, 1000, &mut n);
            let ret = net_connect(b"127.0.0.1".as_ptr(), 9, port, 1000, badp);
            let port0 = net_connect(b"127.0.0.1".as_ptr(), 9, 0, 1000, &mut n);
            let port_big = net_connect(b"127.0.0.1".as_ptr(), 9, 65536 + port, 1000, &mut n);
            let forever = net_connect(b"127.0.0.1".as_ptr(), 9, port, u32::MAX, &mut n);
            let empty = net_connect(b"".as_ptr(), 0, port, 1000, &mut n);
            let recv = net_recv(h, BAD as *mut u8, 100, &mut n);
            let send = net_send(h, BAD as *const u8, 100, &mut n);
            let mut p = [PollT { kind: 1, id: h, events: 1, revents: 0 }; 65];
            let many = net_poll(p.as_mut_ptr(), 65, 0, &mut n);
            let none = net_poll(p.as_mut_ptr(), 0, 0, &mut n);
            let ptr = net_poll(BAD as *mut PollT, 2, 0, &mut n);
            p[0].id = 999;
            let id = net_poll(p.as_mut_ptr(), 1, 0, &mut n);
            p[0] = PollT { kind: 0, id: 3, events: 1, revents: 0 };
            let fd = net_poll(p.as_mut_ptr(), 1, 0, &mut n);
            p[0] = PollT { kind: 2, id: 0, events: 1, revents: 0 };
            let kind = net_poll(p.as_mut_ptr(), 1, 0, &mut n);
            p[0] = PollT { kind: 0, id: 0, events: 8, revents: 0 };
            let events = net_poll(p.as_mut_ptr(), 1, 0, &mut n);
            out(&format!(
                "ok={ok} host={host} ret={ret} port0={port0} port_big={port_big} forever={forever} empty={empty} recv={recv} send={send}"
            ));
            out(&format!("many={many} none={none} ptr={ptr} id={id} fd={fd} kind={kind} events={events}"));
        },
        // Without the grant every call must fail the same way.
        "netdenied" => unsafe {
            let (mut h, mut n) = (0, 0);
            let connect = net_connect(b"127.0.0.1".as_ptr(), 9, 1, 1000, &mut h);
            let mut b = [0u8; 4];
            let recv = net_recv(1, b.as_mut_ptr(), 4, &mut n);
            let send = net_send(1, b.as_ptr(), 4, &mut n);
            let mut p = PollT { kind: 0, id: 1, events: 2, revents: 0 };
            let poll = net_poll(&mut p, 1, 0, &mut n);
            out(&format!("denied={connect},{recv},{send},{poll}"));
        },
        other => {
            out(&format!("unknown command {other:?}"));
            std::process::exit(2);
        }
    }
}
