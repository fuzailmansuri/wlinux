//! Raw host imports, exactly as declared in abi/lnx_proc.h, abi/lnx_tty.h,
//! abi/lnx_gfx.h and abi/lnx_net.h. On other targets (host tests) every call is a stub that
//! fails with ENOSYS, so code using this crate still compiles and runs there.

/// `lnx_stdio_t`: 20 bytes, all little-endian u32.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawStdio {
    pub kind: u32,
    pub handle: u32,
    pub path_ptr: u32,
    pub path_len: u32,
    pub flags: u32,
}

/// `lnx_event_t`: 32 bytes, all little-endian.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawEvent {
    pub kind: u32,
    pub window: u32,
    pub x: i32,
    pub y: i32,
    pub key: u32,
    pub mods: u32,
    pub codepoint: u32,
    pub pointer: u32,
}

/// `lnx_display_info_t`: 16 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawDisplayInfo {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub mode: u32,
}

/// `lnx_pollfd_t`: 16 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawPollFd {
    pub kind: u32,
    pub id: u32,
    pub events: u32,
    pub revents: u32,
}

const _: () = assert!(size_of::<RawPollFd>() == 16);
const _: () = assert!(size_of::<RawStdio>() == 20);
const _: () = assert!(size_of::<RawEvent>() == 32);
const _: () = assert!(size_of::<RawDisplayInfo>() == 16);

#[cfg(target_os = "wasi")]
pub mod proc {
    use super::RawStdio;
    #[link(wasm_import_module = "lnx_proc")]
    unsafe extern "C" {
        pub fn spawn(
            path: *const u8, path_len: u32,
            argv_buf: *const u8, argv_buf_len: u32, argc: u32,
            env_buf: *const u8, env_buf_len: u32, envc: u32,
            cwd: *const u8, cwd_len: u32,
            stdio: *const RawStdio,
            ret_pid: *mut i32,
        ) -> u32;
        pub fn wait(pid: i32, flags: u32, ret_pid: *mut i32, ret_status: *mut i32) -> u32;
        pub fn kill(pid: i32, sig: u32) -> u32;
        pub fn getpid() -> i32;
        pub fn pipe(ret_handles: *mut u32) -> u32;
        pub fn handle_read(handle: u32, buf: *mut u8, len: u32, ret_n: *mut u32) -> u32;
        pub fn handle_write(handle: u32, buf: *const u8, len: u32, ret_n: *mut u32) -> u32;
        pub fn handle_close(handle: u32) -> u32;
        pub fn proc_list(buf: *mut u8, buf_len: u32, ret_len: *mut u32) -> u32;
    }
}

#[cfg(target_os = "wasi")]
pub mod tty {
    #[link(wasm_import_module = "lnx_tty")]
    unsafe extern "C" {
        pub fn get_size(fd: u32, ret_cols: *mut u32, ret_rows: *mut u32) -> u32;
        pub fn set_mode(fd: u32, mode: u32) -> u32;
        pub fn set_foreground(pid: i32) -> u32;
    }
}

#[cfg(target_os = "wasi")]
pub mod gfx {
    use super::{RawDisplayInfo, RawEvent};
    #[link(wasm_import_module = "lnx_gfx")]
    unsafe extern "C" {
        pub fn window_create(
            title: *const u8, title_len: u32, width: u32, height: u32, flags: u32, ret_id: *mut u32,
        ) -> u32;
        pub fn window_destroy(id: u32) -> u32;
        pub fn window_set_title(id: u32, title: *const u8, title_len: u32) -> u32;
        pub fn window_size(id: u32, ret_width: *mut u32, ret_height: *mut u32) -> u32;
        pub fn window_present(id: u32, pixels: *const u8, width: u32, height: u32, stride: u32) -> u32;
        /// Returns a count (1 = event written, 0 = timeout), not an errno.
        pub fn poll_event(timeout_ms: i32, ret_event: *mut RawEvent) -> u32;
        pub fn display_info(ret_info: *mut RawDisplayInfo) -> u32;
    }
}

#[cfg(target_os = "wasi")]
pub mod net {
    use super::RawPollFd;
    #[link(wasm_import_module = "lnx_net")]
    unsafe extern "C" {
        pub fn connect(host: *const u8, host_len: u32, port: u32, timeout_ms: u32, ret_handle: *mut u32) -> u32;
        pub fn recv(handle: u32, buf: *mut u8, len: u32, ret_n: *mut u32) -> u32;
        pub fn send(handle: u32, buf: *const u8, len: u32, ret_n: *mut u32) -> u32;
        pub fn poll(fds: *mut RawPollFd, count: u32, timeout_ms: i32, ret_n: *mut u32) -> u32;
    }
}

// Host stubs: same signatures, every call fails with ENOSYS (52).
#[cfg(not(target_os = "wasi"))]
#[allow(clippy::missing_safety_doc, clippy::too_many_arguments)]
pub mod proc {
    use super::RawStdio;
    const ENOSYS: u32 = 52;
    pub unsafe fn spawn(
        _: *const u8, _: u32, _: *const u8, _: u32, _: u32, _: *const u8, _: u32, _: u32,
        _: *const u8, _: u32, _: *const RawStdio, _: *mut i32,
    ) -> u32 { ENOSYS }
    pub unsafe fn wait(_: i32, _: u32, _: *mut i32, _: *mut i32) -> u32 { 12 } // ECHILD
    pub unsafe fn kill(_: i32, _: u32) -> u32 { ENOSYS }
    pub unsafe fn getpid() -> i32 { 1 }
    pub unsafe fn pipe(_: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn handle_read(_: u32, _: *mut u8, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn handle_write(_: u32, _: *const u8, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn handle_close(_: u32) -> u32 { ENOSYS }
    pub unsafe fn proc_list(_: *mut u8, _: u32, _: *mut u32) -> u32 { ENOSYS }
}

#[cfg(not(target_os = "wasi"))]
#[allow(clippy::missing_safety_doc)]
pub mod tty {
    const ENOTTY: u32 = 59;
    pub unsafe fn get_size(_: u32, _: *mut u32, _: *mut u32) -> u32 { ENOTTY }
    pub unsafe fn set_mode(_: u32, _: u32) -> u32 { ENOTTY }
    pub unsafe fn set_foreground(_: i32) -> u32 { ENOTTY }
}

#[cfg(not(target_os = "wasi"))]
#[allow(clippy::missing_safety_doc)]
pub mod gfx {
    use super::{RawDisplayInfo, RawEvent};
    const ENOSYS: u32 = 52;
    pub unsafe fn window_create(_: *const u8, _: u32, _: u32, _: u32, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn window_destroy(_: u32) -> u32 { ENOSYS }
    pub unsafe fn window_set_title(_: u32, _: *const u8, _: u32) -> u32 { ENOSYS }
    pub unsafe fn window_size(_: u32, _: *mut u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn window_present(_: u32, _: *const u8, _: u32, _: u32, _: u32) -> u32 { ENOSYS }
    pub unsafe fn poll_event(_: i32, _: *mut RawEvent) -> u32 { 0 }
    pub unsafe fn display_info(_: *mut RawDisplayInfo) -> u32 { ENOSYS }
}

#[cfg(not(target_os = "wasi"))]
#[allow(clippy::missing_safety_doc)]
pub mod net {
    use super::RawPollFd;
    const ENOSYS: u32 = 52;
    pub unsafe fn connect(_: *const u8, _: u32, _: u32, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn recv(_: u32, _: *mut u8, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn send(_: u32, _: *const u8, _: u32, _: *mut u32) -> u32 { ENOSYS }
    pub unsafe fn poll(_: *mut RawPollFd, _: u32, _: i32, _: *mut u32) -> u32 { ENOSYS }
}
