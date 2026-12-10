//! Terminal control (`lnx_tty`).

use crate::Errno;
use crate::proc::Pid;
use crate::sys;

/// Terminal size of `fd` in character cells: (cols, rows).
pub fn size(fd: u32) -> Result<(u32, u32), Errno> {
    let (mut cols, mut rows) = (0, 0);
    // SAFETY: out-pointers to locals.
    Errno::check(unsafe { sys::tty::get_size(fd, &mut cols, &mut rows) })?;
    Ok((cols, rows))
}

/// Raw mode (no echo, no line editing, no signal keys) or cooked mode.
/// The mode belongs to the terminal: restore cooked mode before exiting.
pub fn set_raw(fd: u32, raw: bool) -> Result<(), Errno> {
    // SAFETY: plain values.
    Errno::check(unsafe { sys::tty::set_mode(fd, raw as u32) })
}

/// Make `pid` the terminal's foreground process (Ctrl-C target and input
/// reader). 0 = the caller itself.
pub fn set_foreground(pid: Pid) -> Result<(), Errno> {
    // SAFETY: plain value.
    Errno::check(unsafe { sys::tty::set_foreground(pid) })
}
