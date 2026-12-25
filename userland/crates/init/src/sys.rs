//! Thin wrappers around what the kernel offers.

use std::ffi::CString;
use std::io;

fn c(s: &str) -> CString {
    CString::new(s).expect("no NUL")
}

fn check(r: libc::c_int) -> io::Result<()> {
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn mount(what: &str, at: &str, kind: &str, flags: libc::c_ulong, opts: &str) -> io::Result<()> {
    let _ = std::fs::create_dir_all(at);
    unsafe { check(libc::mount(c(what).as_ptr(), c(at).as_ptr(), c(kind).as_ptr(), flags, c(opts).as_ptr().cast())) }
}

pub fn unmount(at: &str, lazily: bool) -> io::Result<()> {
    unsafe { check(libc::umount2(c(at).as_ptr(), if lazily { libc::MNT_DETACH } else { 0 })) }
}

pub fn chown(path: &str, id: u32) {
    unsafe { libc::chown(c(path).as_ptr(), id, id) };
}

/// Write to one of the kernel's control files. Missing ones are ignored:
/// not every PC has every knob.
pub fn set(path: &str, value: &str) -> bool {
    std::fs::write(path, value).is_ok()
}

pub fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

/// Say something on the serial line and in the kernel's log, for debugging.
pub fn log(s: &str) {
    let _ = std::fs::write("/dev/kmsg", format!("<5>candor: {s}\n"));
}

/// Put a swap signature on a device and use it.
pub fn swap_on(dev: &str, bytes: u64, priority: i32) -> io::Result<()> {
    use std::io::Write;
    let mut page = vec![0u8; 4096];
    page[1024..1028].copy_from_slice(&1u32.to_ne_bytes());
    page[1028..1032].copy_from_slice(&((bytes / 4096 - 1) as u32).to_ne_bytes());
    page[4086..4096].copy_from_slice(b"SWAPSPACE2");
    let mut f = std::fs::File::options().write(true).open(dev)?;
    f.write_all(&page)?;
    f.sync_all()?;
    drop(f);
    unsafe { check(libc::swapon(c(dev).as_ptr(), 0x8000 | priority)) }
}
