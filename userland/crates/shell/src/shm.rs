//! Pictures that apps hand over through shared memory.
//!
//! What an app draws is copied when it says it is finished, and its buffer is
//! given straight back. So an app that is paused, stuck or gone still has its
//! last picture on screen, and needs only one buffer of its own.

use candor_ui::geom::Rect;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

pub struct Pool {
    fd: OwnedFd,
    map: Mutex<(usize, usize)>,
}

/// How a picture lies in memory.
pub struct Plan {
    pub offset: usize,
    pub w: i32,
    pub h: i32,
    pub stride: usize,
    pub opaque: bool,
}

pub struct Buffer {
    pub pool: std::sync::Arc<Pool>,
    pub plan: Plan,
}

static READING: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// An app may shrink its memory while we read it, which the kernel reports as
/// SIGBUS. That is the app's problem, not the desktop's: put blank memory
/// there and carry on.
extern "C" fn on_sigbus(_: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    unsafe {
        let at = (*info).si_addr() as usize;
        let (from, to) = (READING[0].load(SeqCst), READING[1].load(SeqCst));
        if at >= from && at < to {
            let page = at & !4095;
            let p = libc::mmap(
                page as *mut _,
                to - page,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
                -1,
                0,
            );
            if p != libc::MAP_FAILED {
                return;
            }
        }
        libc::signal(libc::SIGBUS, libc::SIG_DFL);
        libc::raise(libc::SIGBUS);
    }
}

pub fn guard() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_sigbus as extern "C" fn(_, _, _) as usize;
        sa.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGBUS, &sa, std::ptr::null_mut());
    }
}

fn map(fd: &OwnedFd, len: usize) -> Option<usize> {
    let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
    (p != libc::MAP_FAILED).then_some(p as usize)
}

impl Pool {
    pub fn new(fd: OwnedFd, len: i32) -> Option<Pool> {
        let len = usize::try_from(len).ok().filter(|l| *l > 0)?;
        let p = map(&fd, len)?;
        Some(Pool { fd, map: Mutex::new((p, len)) })
    }

    pub fn resize(&self, len: i32) {
        let mut m = self.map.lock().unwrap();
        let len = len.max(0) as usize;
        if len > m.1 {
            if let Some(p) = map(&self.fd, len) {
                unsafe { libc::munmap(m.0 as *mut _, m.1) };
                *m = (p, len);
            }
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let m = self.map.lock().unwrap();
        unsafe { libc::munmap(m.0 as *mut _, m.1) };
    }
}

impl Buffer {
    pub fn read(&self, to: &mut [u32], parts: &[Rect]) {
        let m = self.pool.map.lock().unwrap();
        for r in parts {
            self.plan.copy(*m, to, *r);
        }
    }
}

impl Plan {
    /// Where its last pixel ends.
    pub fn end(&self) -> usize {
        self.offset + self.stride * (self.h.max(1) as usize - 1) + self.w as usize * 4
    }

    /// Copy part of the picture out of a piece of memory, given by its start and
    /// length, into `to`, which is `w` by `h` like the picture.
    pub fn copy(&self, (start, len): (usize, usize), to: &mut [u32], part: Rect) {
        if self.end() > len || part.is_empty() {
            return;
        }
        READING[0].store(start, SeqCst);
        READING[1].store(start + len, SeqCst);
        for y in part.y..part.bottom() {
            let src = start + self.offset + y as usize * self.stride + part.x as usize * 4;
            let at = (y * self.w + part.x) as usize;
            let row = &mut to[at..at + part.w as usize];
            unsafe { std::ptr::copy_nonoverlapping(src as *const u8, row.as_mut_ptr().cast(), row.len() * 4) };
            if self.opaque {
                for p in row {
                    *p |= 0xff00_0000;
                }
            }
        }
        READING[0].store(0, SeqCst);
        READING[1].store(0, SeqCst);
    }
}
