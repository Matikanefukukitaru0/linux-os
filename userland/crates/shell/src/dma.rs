//! Pictures that programs hand over straight from the graphics chip.
//!
//! The desktop puts the screen together with the processor. That works on any
//! PC, and costs no graphics driver of its own. So it asks for pictures laid
//! out in plain rows, which the processor can read too, and copies out of them
//! what has changed, as it does with those in shared memory. A picture that the
//! chip is still working on waits its turn: nobody else is held up by it.

use crate::desk::Desktop;
use crate::shm;
use candor_ui::geom::Rect;
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1::{self as params, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self as feedback, TrancheFlags, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self as dmabuf, ZwpLinuxDmabufV1},
};
use wayland_server::protocol::wl_buffer::WlBuffer;
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

const XRGB: u32 = u32::from_le_bytes(*b"XR24");
const ARGB: u32 = u32::from_le_bytes(*b"AR24");
const ROWS: u64 = 0;
/// The layout is the driver's secret.
const ANY: u64 = 0x00ff_ffff_ffff_ffff;

/// The graphics chip that programs may use.
pub struct Chip {
    dev: u64,
    /// A virtual PC's: its pictures are with the real one until asked for.
    guest: Option<File>,
    layouts: &'static [u64],
    /// Said so once is enough.
    failed: AtomicBool,
}

impl Chip {
    /// The first one whose pictures the processor can read.
    pub fn find() -> Option<Chip> {
        let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri").ok()?.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("/renderD")).collect();
        nodes.sort();
        nodes.into_iter().find_map(|p| {
            let f = File::options().read(true).write(true).open(p).ok()?;
            let dev = f.metadata().ok()?.rdev();
            match driver(&f).as_str() {
                "i915" => Some(Chip { dev, guest: None, layouts: &[ROWS], failed: false.into() }),
                "virtio_gpu" if virtual_3d(&f) => Some(Chip { dev, guest: Some(f), layouts: &[ROWS, ANY], failed: false.into() }),
                _ => None,
            }
        })
    }

    /// Every pair of a pixel format and a layout, 16 bytes each.
    fn table(&self) -> Vec<u8> {
        let mut t = vec![];
        for f in [XRGB, ARGB] {
            for l in self.layouts {
                t.extend(f.to_ne_bytes());
                t.extend([0; 4]);
                t.extend(l.to_ne_bytes());
            }
        }
        t
    }
}

pub struct Buffer {
    fd: OwnedFd,
    /// Where it is in our memory, and how long. Only once it is needed.
    map: Mutex<Option<(usize, usize)>>,
    len: usize,
    plan: shm::Plan,
    chip: Arc<Chip>,
}

impl Buffer {
    pub fn plan(&self) -> &shm::Plan {
        &self.plan
    }

    /// What to wait for, if the chip is not done with it.
    pub fn busy(&self) -> Option<RawFd> {
        let mut p = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        (unsafe { libc::poll(&mut p, 1, 0) } == 0).then_some(p.fd)
    }

    pub fn read(&self, to: &mut [u32], parts: &[Rect]) {
        let mut m = self.map.lock().unwrap();
        if m.is_none() {
            let p = unsafe { libc::mmap(std::ptr::null_mut(), self.len, libc::PROT_READ, libc::MAP_SHARED, self.fd.as_raw_fd(), 0) };
            if p == libc::MAP_FAILED {
                return;
            }
            *m = Some((p as usize, self.len));
        }
        if let Some(f) = &self.chip.guest {
            if !parts.iter().all(|r| fetch(f, &self.fd, &self.plan, *r)) && !self.chip.failed.swap(true, Relaxed) {
                eprintln!("desktop: the graphics card keeps a picture to itself: {}", std::io::Error::last_os_error());
            }
        }
        self.touch(SYNC_READ);
        for r in parts {
            self.plan.copy(m.unwrap(), to, *r);
        }
        self.touch(SYNC_READ | SYNC_END);
    }

    /// The processor's and the chip's view of memory may differ until told.
    fn touch(&self, flags: u64) {
        while unsafe { libc::ioctl(self.fd.as_raw_fd(), SYNC as _, &flags) } != 0 {
            let e = std::io::Error::last_os_error().raw_os_error();
            if e != Some(libc::EINTR) && e != Some(libc::EAGAIN) {
                break;
            }
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if let Some((p, len)) = *self.map.lock().unwrap() {
            unsafe { libc::munmap(p as *mut _, len) };
        }
    }
}

// ---- talking to the kernel ----

/// The number of a request that hands `T` in, and gets it back if `back`.
const fn request<T>(group: u8, n: u32, back: bool) -> u32 {
    (if back { 3 } else { 1 }) << 30 | (size_of::<T>() as u32) << 16 | (group as u32) << 8 | n
}

const SYNC: u32 = request::<u64>(b'b', 0, false);
const SYNC_READ: u64 = 1;
const SYNC_END: u64 = 4;

#[repr(C)]
struct Version {
    numbers: [i32; 3],
    name_len: usize,
    name: *mut u8,
    date_len: usize,
    date: *mut u8,
    about_len: usize,
    about: *mut u8,
}

#[repr(C)]
struct Param {
    what: u64,
    to: *mut i32,
}

#[repr(C)]
struct Prime {
    handle: u32,
    flags: u32,
    fd: i32,
}

/// What to bring here from the real PC's memory.
#[repr(C)]
struct Transfer {
    handle: u32,
    /// x, y, z, width, height, depth
    part: [u32; 6],
    level: u32,
    offset: u32,
    stride: u32,
    layer_stride: u32,
}

fn ask<T>(f: &File, n: u32, v: &mut T) -> bool {
    loop {
        if unsafe { libc::ioctl(f.as_raw_fd(), request::<T>(b'd', n, true) as _, &raw mut *v) } == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

fn driver(f: &File) -> String {
    let mut name = [0u8; 32];
    let none = std::ptr::null_mut();
    let mut v = Version { numbers: [0; 3], name_len: name.len(), name: name.as_mut_ptr(), date_len: 0, date: none, about_len: 0, about: none };
    let len = if ask(f, 0, &mut v) { v.name_len.min(name.len()) } else { 0 };
    String::from_utf8_lossy(&name[..len]).into_owned()
}

fn virtual_3d(f: &File) -> bool {
    let mut on = 0i32;
    ask(f, 0x43, &mut Param { what: 1, to: &mut on }) && on != 0
}

/// Bring a part of a picture from the real PC into this one's memory.
fn fetch(f: &File, fd: &OwnedFd, p: &shm::Plan, r: Rect) -> bool {
    let mut a = Prime { handle: 0, flags: 0, fd: fd.as_raw_fd() };
    if r.is_empty() || !ask(f, 0x2e, &mut a) {
        return r.is_empty();
    }
    // handle, number on the real PC, size, and the kind of memory
    let mut about = [a.handle, 0, 0, 0];
    let ok = ask(f, 0x45, &mut about) && {
        // in ordinary memory the rows follow one another, and one must not say so
        let stride = if about[3] == 0 { 0 } else { p.stride as u32 };
        let part = [r.x as u32, r.y as u32, 0, r.w as u32, r.h as u32, 1];
        let offset = (p.offset + r.y as usize * p.stride + r.x as usize * 4) as u32;
        ask(f, 0x46, &mut Transfer { handle: a.handle, part, level: 0, offset, stride, layer_stride: 0 }) && ask(f, 0x48, &mut [a.handle, 0])
    };
    unsafe { libc::ioctl(f.as_raw_fd(), request::<[u32; 2]>(b'd', 0x09, false) as _, &[a.handle, 0]) };
    ok
}

// ---- talking to programs ----

pub fn offer(dh: &DisplayHandle, chip: Chip) {
    dh.create_global::<Desktop, ZwpLinuxDmabufV1, Arc<Chip>>(4, Arc::new(chip));
}

impl GlobalDispatch<ZwpLinuxDmabufV1, Arc<Chip>> for Desktop {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<ZwpLinuxDmabufV1>, chip: &Arc<Chip>, di: &mut DataInit<'_, Self>) {
        let r = di.init(r, chip.clone());
        if r.version() < 4 {
            for f in [XRGB, ARGB] {
                r.format(f);
                if r.version() == 3 {
                    chip.layouts.iter().for_each(|l| r.modifier(f, (l >> 32) as u32, *l as u32));
                }
            }
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, Arc<Chip>> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &ZwpLinuxDmabufV1, req: dmabuf::Request, chip: &Arc<Chip>, _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            dmabuf::Request::CreateParams { params_id } => {
                di.init(params_id, Making { chip: chip.clone(), planes: Mutex::new(Some(vec![])) });
            }
            dmabuf::Request::GetDefaultFeedback { id } | dmabuf::Request::GetSurfaceFeedback { id, .. } => {
                let f = di.init(id, ());
                let table = chip.table();
                let Some(file) = memory(&table) else { return };
                let dev = chip.dev.to_ne_bytes().to_vec();
                let all = (0..table.len() as u16 / 16).flat_map(u16::to_ne_bytes).collect();
                f.format_table(file.as_fd(), table.len() as u32);
                f.main_device(dev.clone());
                f.tranche_target_device(dev);
                f.tranche_flags(TrancheFlags::empty());
                f.tranche_formats(all);
                f.tranche_done();
                f.done();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &ZwpLinuxDmabufFeedbackV1, _: feedback::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

fn memory(b: &[u8]) -> Option<OwnedFd> {
    unsafe {
        let fd = libc::memfd_create(c"formats".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
        if fd < 0 {
            return None;
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let all = libc::write(fd.as_raw_fd(), b.as_ptr().cast(), b.len()) == b.len() as isize;
        libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE);
        all.then_some(fd)
    }
}

struct Plane {
    fd: OwnedFd,
    index: u32,
    offset: u32,
    stride: u32,
    layout: u64,
}

/// A picture being described. Empty once it has been made.
pub struct Making {
    chip: Arc<Chip>,
    planes: Mutex<Option<Vec<Plane>>>,
}

impl Making {
    fn buffer(&self, planes: Vec<Plane>, w: i32, h: i32, format: u32, flags: u32) -> Result<Buffer, (params::Error, &'static str)> {
        let [p] = <[Plane; 1]>::try_from(planes).map_err(|_| (params::Error::Incomplete, "exactly one plane is expected"))?;
        if w <= 0 || h <= 0 || w > 1 << 14 || h > 1 << 14 {
            return Err((params::Error::InvalidDimensions, "impossible size"));
        }
        if ![XRGB, ARGB].contains(&format) || !self.chip.layouts.contains(&p.layout) || flags != 0 {
            return Err((params::Error::InvalidFormat, "this was not on offer"));
        }
        let len = unsafe { libc::lseek(p.fd.as_raw_fd(), 0, libc::SEEK_END) }.max(0) as usize;
        let plan = shm::Plan { offset: p.offset as usize, w, h, stride: p.stride as usize, opaque: format == XRGB };
        if p.stride < w as u32 * 4 || plan.end() > len {
            return Err((params::Error::OutOfBounds, "it does not fit into its memory"));
        }
        Ok(Buffer { fd: p.fd, map: Mutex::new(None), len, plan, chip: self.chip.clone() })
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, Making> for Desktop {
    fn request(_: &mut Self, c: &Client, r: &ZwpLinuxBufferParamsV1, req: params::Request, m: &Making, dh: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        let mut planes = m.planes.lock().unwrap();
        let used = |r: &ZwpLinuxBufferParamsV1| r.post_error(params::Error::AlreadyUsed, "this has been made already");
        match req {
            params::Request::Add { fd, plane_idx: index, offset, stride, modifier_hi, modifier_lo } => {
                let Some(list) = planes.as_mut() else { return used(r) };
                if index > 3 {
                    return r.post_error(params::Error::PlaneIdx, "there are four planes at most");
                }
                if list.iter().any(|p| p.index == index) {
                    return r.post_error(params::Error::PlaneSet, "this plane is there already");
                }
                list.push(Plane { fd, index, offset, stride, layout: (modifier_hi as u64) << 32 | modifier_lo as u64 });
            }
            params::Request::Create { width, height, format, flags } => {
                let Some(list) = planes.take() else { return used(r) };
                let made = m.buffer(list, width, height, format, flags.into()).ok();
                match made.and_then(|b| c.create_resource::<WlBuffer, Buffer, Desktop>(dh, 1, b).ok()) {
                    Some(b) => r.created(&b),
                    None => r.failed(),
                }
            }
            params::Request::CreateImmed { buffer_id, width, height, format, flags } => {
                let Some(list) = planes.take() else { return used(r) };
                match m.buffer(list, width, height, format, flags.into()) {
                    Ok(b) => drop(di.init(buffer_id, b)),
                    Err((e, why)) => r.post_error(e, why),
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, Buffer> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &WlBuffer, _: wayland_server::protocol::wl_buffer::Request, _: &Buffer, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_is_asked_by_the_right_numbers() {
        // as the C compiler makes them from drm.h, virtgpu_drm.h and dma-buf.h
        assert_eq!(request::<Version>(b'd', 0, true), 0xc040_6400);
        assert_eq!(request::<Prime>(b'd', 0x2e, true), 0xc00c_642e);
        assert_eq!(request::<[u32; 2]>(b'd', 0x09, false), 0x4008_6409);
        assert_eq!(request::<Param>(b'd', 0x43, true), 0xc010_6443);
        assert_eq!(request::<[u32; 4]>(b'd', 0x45, true), 0xc010_6445);
        assert_eq!(request::<Transfer>(b'd', 0x46, true), 0xc02c_6446);
        assert_eq!(request::<[u32; 2]>(b'd', 0x48, true), 0xc008_6448);
        assert_eq!(SYNC, 0x4008_6200);
    }
}
