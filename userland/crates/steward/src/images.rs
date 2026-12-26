//! AppImages: a program and everything it needs, as a filesystem inside one
//! file. It is mounted while the program runs, so nothing has to be unpacked,
//! and only the parts that are used are ever read.

use crate::sys::{names, unmount};
use candor_core::program::image_at;
use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const WHERE: &str = "/run/images";

/// From the kernel's <linux/loop.h>.
#[repr(C)]
struct LoopConfig {
    fd: u32,
    block_size: u32,
    device: u64,
    inode: u64,
    rdevice: u64,
    offset: u64,
    size_limit: u64,
    number: u32,
    encrypt_type: u32,
    encrypt_key_size: u32,
    flags: u32,
    file_name: [u8; 64],
    crypt_name: [u8; 64],
    encrypt_key: [u8; 32],
    init: [u64; 2],
    reserved: [u64; 8],
}
const GET_FREE: u64 = 0x4C82;
const CONFIGURE: u64 = 0x4C0A;
const READ_ONLY: u32 = 1;
const GOES_WITH_ITS_MOUNT: u32 = 4;

fn done(n: libc::c_long) -> Result<i32> {
    if n < 0 { Err(Error::last_os_error()) } else { Ok(n as i32) }
}

/// Open the image that process `pid` has open as `fd`, for the running copy
/// `id`. That it has it open shows that it may read it.
pub fn open(pid: i32, fd: i32, id: &str) -> std::result::Result<String, String> {
    let at = format!("{WHERE}/{id}");
    match mount(pid, fd, &at) {
        Ok(()) => Ok(at),
        Err(e) => {
            // does nothing if something is mounted there
            let _ = std::fs::remove_dir(&at);
            Err(match e.raw_os_error() {
                Some(libc::EINVAL) => "Its contents are damaged, or packed in a way that Candor does not know.".into(),
                Some(libc::EIO) => "It cannot be read. It is damaged, or the disk that it is on is.".into(),
                _ => format!("The system refused: {e}"),
            })
        }
    }
}

fn mount(pid: i32, fd: i32, target: &str) -> Result<()> {
    let mut file = unsafe {
        let p = OwnedFd::from_raw_fd(done(libc::syscall(libc::SYS_pidfd_open, pid, 0))?);
        File::from_raw_fd(done(libc::syscall(libc::SYS_pidfd_getfd, p.as_raw_fd(), fd, 0))?)
    };
    // the size of a pipe or a device means nothing
    if !file.metadata()?.is_file() {
        return Err(Error::from_raw_os_error(libc::EINVAL));
    }
    let offset = image_at(&mut file).ok_or(Error::from_raw_os_error(libc::EINVAL))?;
    std::fs::create_dir_all(WHERE)?;
    // one image for each running copy, and no more
    std::fs::create_dir(target)?;
    let control = File::options().read(true).write(true).open("/dev/loop-control")?;
    for attempt in 0.. {
        let n = done(unsafe { libc::ioctl(control.as_raw_fd(), GET_FREE as _) } as _)?;
        let dev = format!("/dev/loop{n}");
        let l = File::options().read(true).open(&dev)?;
        let c = LoopConfig {
            fd: file.as_raw_fd() as u32,
            block_size: 0,
            device: 0,
            inode: 0,
            rdevice: 0,
            offset,
            size_limit: 0,
            number: 0,
            encrypt_type: 0,
            encrypt_key_size: 0,
            flags: READ_ONLY | GOES_WITH_ITS_MOUNT,
            file_name: [0; 64],
            crypt_name: [0; 64],
            encrypt_key: [0; 32],
            init: [0; 2],
            reserved: [0; 8],
        };
        match done(unsafe { libc::ioctl(l.as_raw_fd(), CONFIGURE as _, &c) } as _) {
            // someone else was quicker
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) && attempt < 20 => continue,
            r => r?,
        };
        return crate::sys::mount(&dev, target, "squashfs", libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV, "");
    }
    unreachable!()
}

/// Close the images of all copies that do not run any more.
pub fn tidy(runs: impl Fn(&str) -> bool) {
    for id in names(WHERE).into_iter().filter(|id| !runs(id)) {
        let at = format!("{WHERE}/{id}");
        unmount(&at, true);
        let _ = std::fs::remove_dir(at);
    }
}
