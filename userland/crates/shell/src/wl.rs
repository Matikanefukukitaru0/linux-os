//! The Wayland protocol, server side: what lets any Wayland program, not only
//! Candor's own, open a window here.

use crate::desk::{run_id, Desktop, Kind, Popup, Role, Surf, Win};
use crate::screens::Spot;
use crate::shm::{Buffer, Plan, Pool};
use crate::xwm::ToX;
use candor_ui::geom::{rect, Rect};
use candor_ui::ui::Cursor;
use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use wayland_protocols::wp::cursor_shape::v1::server::{wp_cursor_shape_device_v1 as shape_dev, wp_cursor_shape_manager_v1 as shape_mgr};
use wayland_protocols::xdg::decoration::zv1::server::{zxdg_decoration_manager_v1 as deco_mgr, zxdg_toplevel_decoration_v1 as deco};
use wayland_protocols::xdg::shell::server::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason, GlobalId, ObjectId};
use wayland_server::protocol::*;
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum};

pub struct Guest;
impl ClientData for Guest {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

pub fn globals(dh: &DisplayHandle) {
    dh.create_global::<Desktop, wl_compositor::WlCompositor, ()>(5, ());
    dh.create_global::<Desktop, wl_subcompositor::WlSubcompositor, ()>(1, ());
    dh.create_global::<Desktop, wl_shm::WlShm, ()>(1, ());
    dh.create_global::<Desktop, wl_seat::WlSeat, ()>(5, ());
    dh.create_global::<Desktop, xdg_wm_base::XdgWmBase, ()>(3, ());
    dh.create_global::<Desktop, wl_data_device_manager::WlDataDeviceManager, ()>(3, ());
    dh.create_global::<Desktop, deco_mgr::ZxdgDecorationManagerV1, ()>(1, ());
    dh.create_global::<Desktop, shape_mgr::WpCursorShapeManagerV1, ()>(1, ());
    dh.create_global::<Desktop, wayland_protocols::xwayland::shell::v1::server::xwayland_shell_v1::XwaylandShellV1, ()>(1, ());
}

macro_rules! simple_globals {
    ($($t:ty),*) => {$(
        impl GlobalDispatch<$t, ()> for Desktop {
            fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<$t>, _: &(), di: &mut DataInit<'_, Self>) {
                di.init(r, ());
            }
        }
    )*};
}
simple_globals!(
    wl_compositor::WlCompositor,
    wl_subcompositor::WlSubcompositor,
    wl_data_device_manager::WlDataDeviceManager,
    deco_mgr::ZxdgDecorationManagerV1,
    shape_mgr::WpCursorShapeManagerV1
);

// ---- surfaces ----

type Region = Mutex<Vec<(bool, Rect)>>;

impl Dispatch<wl_compositor::WlCompositor, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_compositor::WlCompositor, req: wl_compositor::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            wl_compositor::Request::CreateSurface { id } => {
                let r = di.init(id, ());
                s.surfs.insert(r.id(), Surf::new(r));
            }
            wl_compositor::Request::CreateRegion { id } => {
                di.init(id, Region::default());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_region::WlRegion, Region> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_region::WlRegion, req: wl_region::Request, d: &Region, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        match req {
            wl_region::Request::Add { x, y, width, height } => d.lock().unwrap().push((true, rect(x, y, width, height))),
            wl_region::Request::Subtract { x, y, width, height } => d.lock().unwrap().push((false, rect(x, y, width, height))),
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, r: &wl_surface::WlSurface, req: wl_surface::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        use wl_surface::Request as R;
        let id = r.id();
        let Some(sf) = s.surfs.get_mut(&id) else { return };
        match req {
            R::Attach { buffer, x, y } => {
                sf.next.buffer = Some(buffer);
                sf.next.shift = (x, y);
            }
            R::Damage { x, y, width, height } | R::DamageBuffer { x, y, width, height } => {
                sf.next.damage.push(rect(x, y, width.clamp(0, 1 << 16), height.clamp(0, 1 << 16)));
            }
            R::Frame { callback } => sf.next.frames.push(di.init(callback, ())),
            R::SetInputRegion { region } => {
                sf.input = region.and_then(|g| g.data::<Region>().map(|d| d.lock().unwrap().clone()));
            }
            R::Commit => s.commit(&id),
            _ => {}
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, r: &wl_surface::WlSurface, _: &()) {
        s.surface_gone(&r.id());
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_callback::WlCallback, _: wl_callback::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, c: &wl_subcompositor::WlSubcompositor, req: wl_subcompositor::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let wl_subcompositor::Request::GetSubsurface { id, surface, parent } = req {
            let mut above = Some(parent.id());
            while let Some(a) = above {
                if a == surface.id() {
                    return c.post_error(wl_subcompositor::Error::BadParent, "a surface cannot be a part of itself");
                }
                above = s.surfs.get(&a).and_then(|f| if let Role::Sub { parent, .. } = &f.role { Some(parent.clone()) } else { None });
            }
            if let Some(sf) = s.surfs.get_mut(&surface.id()) {
                sf.role = Role::Sub { parent: parent.id(), x: 0, y: 0 };
            }
            if let Some(p) = s.surfs.get_mut(&parent.id()) {
                p.subs.push(surface.id());
            }
            di.init(id, surface.id());
        }
    }
}

impl Dispatch<wl_subsurface::WlSubsurface, ObjectId> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_subsurface::WlSubsurface, req: wl_subsurface::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        match req {
            wl_subsurface::Request::SetPosition { x: nx, y: ny } => {
                s.damage_surface(d);
                if let Some(Surf { role: Role::Sub { x, y, .. }, .. }) = s.surfs.get_mut(d) {
                    (*x, *y) = (nx, ny);
                }
                s.damage_surface(d);
            }
            wl_subsurface::Request::PlaceAbove { sibling } | wl_subsurface::Request::PlaceBelow { sibling } => {
                let above = true;
                let Some(Role::Sub { parent, .. }) = s.surfs.get(d).map(|f| f.role.clone()) else { return };
                if let Some(p) = s.surfs.get_mut(&parent) {
                    p.subs.retain(|i| i != d);
                    let at = p.subs.iter().position(|i| *i == sibling.id()).map_or(p.subs.len(), |i| i + above as usize);
                    p.subs.insert(at.min(p.subs.len()), d.clone());
                }
            }
            _ => {}
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, _: &wl_subsurface::WlSubsurface, d: &ObjectId) {
        s.damage_surface(d);
        for f in s.surfs.values_mut() {
            f.subs.retain(|i| i != d);
        }
    }
}

// ---- shared memory ----

impl GlobalDispatch<wl_shm::WlShm, ()> for Desktop {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<wl_shm::WlShm>, _: &(), di: &mut DataInit<'_, Self>) {
        let shm = di.init(r, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}

impl Dispatch<wl_shm::WlShm, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, shm: &wl_shm::WlShm, req: wl_shm::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let wl_shm::Request::CreatePool { id, fd, size } = req {
            match Pool::new(fd, size) {
                Some(p) => drop(di.init(id, Arc::new(p))),
                None => shm.post_error(wl_shm::Error::InvalidFd, "this memory cannot be mapped"),
            }
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, Arc<Pool>> for Desktop {
    fn request(_: &mut Self, _: &Client, r: &wl_shm_pool::WlShmPool, req: wl_shm_pool::Request, d: &Arc<Pool>, _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, format } => {
                let ok = offset >= 0 && width > 0 && height > 0 && width <= 1 << 14 && height <= 1 << 14 && stride >= width * 4;
                if !ok {
                    return r.post_error(wl_shm::Error::InvalidStride, "impossible buffer");
                }
                let plan = Plan { offset: offset as usize, w: width, h: height, stride: stride as usize, opaque: format == WEnum::Value(wl_shm::Format::Xrgb8888) };
                di.init(id, Buffer { pool: d.clone(), plan });
            }
            wl_shm_pool::Request::Resize { size } => d.resize(size),
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, Buffer> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_buffer::WlBuffer, _: wl_buffer::Request, _: &Buffer, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

// ---- screen ----

/// A screen that programs know of.
pub struct Shown {
    spot: Spot,
    global: GlobalId,
    to: Vec<wl_output::WlOutput>,
}

/// What it is like. The size in millimetres is the one at which letters are
/// as large as everywhere in Candor.
fn describe(o: &wl_output::WlOutput, s: &Spot) {
    let r = s.r;
    o.geometry(r.x, r.y, r.w * 254 / 960, r.h * 254 / 960, wl_output::Subpixel::Unknown, "Candor".into(), "Screen".into(), wl_output::Transform::Normal);
    o.mode(wl_output::Mode::Current | wl_output::Mode::Preferred, r.w, r.h, s.mhz as i32);
    if o.version() >= 4 {
        o.name(s.id.clone());
    }
    if o.version() >= 2 {
        o.scale(1);
        o.done();
    }
}

impl GlobalDispatch<wl_output::WlOutput, String> for Desktop {
    fn bind(s: &mut Self, _: &DisplayHandle, _: &Client, r: New<wl_output::WlOutput>, id: &String, di: &mut DataInit<'_, Self>) {
        let o = di.init(r, id.clone());
        let Some(shown) = s.outputs.iter_mut().find(|s| s.spot.id == *id) else { return };
        describe(&o, &shown.spot);
        shown.to.push(o.clone());
        // its windows may be there already
        for w in s.wins.iter().filter(|w| w.seen_on.contains(id) && w.surf.same_client_as(&o.id())) {
            if let Some(f) = s.surfs.get(&w.surf) {
                f.res.enter(&o);
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, String> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_output::WlOutput, _: wl_output::Request, _: &String, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    fn destroyed(s: &mut Self, _: ClientId, r: &wl_output::WlOutput, _: &String) {
        for o in &mut s.outputs {
            o.to.retain(|k| k != r);
        }
    }
}

impl Desktop {
    /// Tell all programs which screens there are.
    pub fn tell_outputs(&mut self) {
        for s in self.screens.clone() {
            match self.outputs.iter_mut().find(|o| o.spot.id == s.id) {
                Some(o) if o.spot != s => {
                    o.spot = s;
                    o.to.iter().for_each(|t| describe(t, &o.spot));
                }
                Some(_) => {}
                None => {
                    let global = self.dh.create_global::<Desktop, wl_output::WlOutput, String>(4, s.id.clone());
                    self.outputs.push(Shown { spot: s, global, to: vec![] });
                }
            }
        }
        // these last, as some programs do not survive a moment without any
        let (screens, dh) = (&self.screens, &self.dh);
        self.outputs.retain(|o| {
            let stays = screens.iter().any(|s| s.id == o.spot.id);
            if !stays {
                dh.disable_global::<Desktop>(o.global.clone());
            }
            stays
        });
        self.xs.room(self.w, self.h, self.room_of(0));
    }

    /// Tell each program on which screens its windows are.
    pub fn tell_where_shown(&mut self) {
        for w in self.wins.iter_mut().filter(|w| w.mapped) {
            let on = |s: &&Spot| !w.minimized && !s.r.intersect(&w.r).is_empty();
            let now: Vec<&str> = self.screens.iter().filter(on).map(|s| s.id.as_str()).collect();
            if now == w.seen_on || w.minimized {
                continue;
            }
            let Some(f) = self.surfs.get(&w.surf) else { continue };
            for o in &self.outputs {
                let (is, was) = (now.contains(&o.spot.id.as_str()), w.seen_on.contains(&o.spot.id));
                for t in o.to.iter().filter(|t| is != was && t.id().same_client_as(&w.surf)) {
                    if is { f.res.enter(t) } else { f.res.leave(t) }
                }
            }
            w.seen_on = now.into_iter().map(String::from).collect();
        }
    }
}

// ---- seat ----

impl GlobalDispatch<wl_seat::WlSeat, ()> for Desktop {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<wl_seat::WlSeat>, _: &(), di: &mut DataInit<'_, Self>) {
        let seat = di.init(r, ());
        seat.capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard);
        if seat.version() >= 2 {
            seat.name("seat0".into());
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_seat::WlSeat, req: wl_seat::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            wl_seat::Request::GetPointer { id } => {
                let p = di.init(id, ());
                s.pointers.push(p.clone());
                s.greet_pointer(&p);
            }
            wl_seat::Request::GetKeyboard { id } => {
                let k = di.init(id, ());
                s.keyboards.push(k.clone());
                s.greet_keyboard(&k);
            }
            wl_seat::Request::GetTouch { id } => drop(di.init(id, ())),
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_touch::WlTouch, _: wl_touch::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_keyboard::WlKeyboard, _: wl_keyboard::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    fn destroyed(s: &mut Self, _: ClientId, r: &wl_keyboard::WlKeyboard, _: &()) {
        s.keyboards.retain(|k| k != r);
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, r: &wl_pointer::WlPointer, req: wl_pointer::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_pointer::Request::SetCursor { surface, hotspot_x, hotspot_y, .. } = req {
            if !s.pointer_is_on(&r.id()) {
                return;
            }
            s.damage_cursor();
            s.guest_cursor = surface.map(|f| {
                if let Some(sf) = s.surfs.get_mut(&f.id()) {
                    sf.role = Role::Cursor;
                }
                (f.id(), hotspot_x, hotspot_y)
            });
            s.cursor_hidden = s.guest_cursor.is_none();
            s.damage_cursor();
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, r: &wl_pointer::WlPointer, _: &()) {
        s.pointers.retain(|k| k != r);
    }
}

impl Dispatch<shape_mgr::WpCursorShapeManagerV1, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &shape_mgr::WpCursorShapeManagerV1, req: shape_mgr::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let shape_mgr::Request::GetPointer { cursor_shape_device, pointer } = req {
            di.init(cursor_shape_device, pointer.id());
        }
    }
}

impl Dispatch<shape_dev::WpCursorShapeDeviceV1, ObjectId> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &shape_dev::WpCursorShapeDeviceV1, req: shape_dev::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let shape_dev::Request::SetShape { shape: WEnum::Value(v), .. } = req {
            if !s.pointer_is_on(d) {
                return;
            }
            use shape_dev::Shape as S;
            s.guest_cursor = None;
            s.cursor_hidden = false;
            s.set_cursor(match v {
                S::Pointer | S::Grab => Cursor::Hand,
                S::Text | S::VerticalText => Cursor::Text,
                S::EwResize | S::EResize | S::WResize | S::ColResize => Cursor::ResizeH,
                S::NsResize | S::NResize | S::SResize | S::RowResize => Cursor::ResizeV,
                S::NwseResize | S::NwResize | S::SeResize => Cursor::ResizeNwSe,
                S::NeswResize | S::NeResize | S::SwResize => Cursor::ResizeNeSw,
                S::Move | S::AllScroll | S::Grabbing => Cursor::Move,
                S::Crosshair | S::Cell => Cursor::Cross,
                _ => Cursor::Arrow,
            });
        }
    }
}

// ---- windows ----

#[derive(Clone, Copy, Default)]
pub struct Positioner {
    size: (i32, i32),
    anchor_rect: Rect,
    anchor: u32,
    gravity: u32,
    adjust: u32,
    offset: (i32, i32),
}

impl Positioner {
    /// What it belongs to, relative to its parent.
    pub fn anchor(&self) -> Rect {
        self.anchor_rect
    }

    /// Where the pop-up goes, relative to its parent, so that it stays inside
    /// `room` (which is relative to the parent as well).
    pub fn place(&self, room: Rect) -> Rect {
        // xdg_positioner's edges: 1 top, 2 bottom, 3 left, 4 right, then corners
        let side = |v: u32| -> (i32, i32) {
            match v {
                1 => (0, -1),
                2 => (0, 1),
                3 => (-1, 0),
                4 => (1, 0),
                5 => (-1, -1),
                6 => (-1, 1),
                7 => (1, -1),
                8 => (1, 1),
                _ => (0, 0),
            }
        };
        let r = self.anchor_rect;
        let (w, h) = self.size;
        let at = |a: (i32, i32), g: (i32, i32), off: (i32, i32)| {
            let x = r.x + r.w * (a.0 + 1) / 2 + w * (g.0 - 1) / 2 + off.0;
            let y = r.y + r.h * (a.1 + 1) / 2 + h * (g.1 - 1) / 2 + off.1;
            rect(x, y, w, h)
        };
        let (a, g) = (side(self.anchor), side(self.gravity));
        let mut p = at(a, g, self.offset);
        // flip
        if self.adjust & 4 != 0 && (p.x < room.x || p.right() > room.right()) {
            let f = at((-a.0, a.1), (-g.0, g.1), (-self.offset.0, self.offset.1));
            if f.x >= room.x && f.right() <= room.right() {
                p.x = f.x;
            }
        }
        if self.adjust & 8 != 0 && (p.y < room.y || p.bottom() > room.bottom()) {
            let f = at((a.0, -a.1), (g.0, -g.1), (self.offset.0, -self.offset.1));
            if f.y >= room.y && f.bottom() <= room.bottom() {
                p.y = f.y;
            }
        }
        // slide
        if self.adjust & 1 != 0 {
            p.x = p.x.min(room.right() - w).max(room.x);
        }
        if self.adjust & 2 != 0 {
            p.y = p.y.min(room.bottom() - h).max(room.y);
        }
        p
    }
}

impl GlobalDispatch<xdg_wm_base::XdgWmBase, ()> for Desktop {
    fn bind(s: &mut Self, _: &DisplayHandle, _: &Client, r: New<xdg_wm_base::XdgWmBase>, _: &(), di: &mut DataInit<'_, Self>) {
        let b = di.init(r, ());
        s.bases.push(b);
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &xdg_wm_base::XdgWmBase, req: xdg_wm_base::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            xdg_wm_base::Request::CreatePositioner { id } => drop(di.init(id, Mutex::new(Positioner::default()))),
            xdg_wm_base::Request::GetXdgSurface { id, surface } => drop(di.init(id, surface)),
            xdg_wm_base::Request::Pong { serial } => s.pong(serial),
            _ => {}
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, r: &xdg_wm_base::XdgWmBase, _: &()) {
        s.bases.retain(|b| b != r);
    }
}

impl Dispatch<xdg_positioner::XdgPositioner, Mutex<Positioner>> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &xdg_positioner::XdgPositioner, req: xdg_positioner::Request, d: &Mutex<Positioner>, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        use xdg_positioner::Request as R;
        let mut p = d.lock().unwrap();
        match req {
            R::SetSize { width, height } => p.size = (width, height),
            R::SetAnchorRect { x, y, width, height } => p.anchor_rect = rect(x, y, width, height),
            R::SetAnchor { anchor: WEnum::Value(v) } => p.anchor = v as u32,
            R::SetGravity { gravity: WEnum::Value(v) } => p.gravity = v as u32,
            R::SetConstraintAdjustment { constraint_adjustment } => p.adjust = u32::from(constraint_adjustment),
            R::SetOffset { x, y } => p.offset = (x, y),
            _ => {}
        }
    }
}

type SurfRef = wl_surface::WlSurface;

impl Dispatch<xdg_surface::XdgSurface, SurfRef> for Desktop {
    fn request(s: &mut Self, c: &Client, r: &xdg_surface::XdgSurface, req: xdg_surface::Request, d: &SurfRef, dh: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        use xdg_surface::Request as R;
        match req {
            R::GetToplevel { id } => {
                let top = di.init(id, d.id());
                let pid = c.get_credentials(dh).map_or(0, |c| c.pid);
                s.add_window(Win::new(Kind::Wayland(r.clone(), top), d.id(), run_id(pid)));
            }
            R::GetPopup { id, parent, positioner } => {
                let popup = di.init(id, d.id());
                let pos = *positioner.data::<Mutex<Positioner>>().unwrap().lock().unwrap();
                let Some(parent) = parent.and_then(|p| p.data::<SurfRef>().map(|x| x.id())) else { return };
                if let Some(f) = s.surfs.get_mut(&d.id()) {
                    f.role = Role::Popup;
                }
                s.popups.push(Popup { xdg: r.clone(), popup, surf: d.id(), parent, pos, at: rect(0, 0, 0, 0), mapped: false });
            }
            R::SetWindowGeometry { x, y, width, height } => {
                if let Some(f) = s.surfs.get_mut(&d.id()) {
                    f.next.geo = Some(rect(x, y, width, height));
                }
            }
            R::AckConfigure { serial } => s.acked(&d.id(), serial),
            _ => {}
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ObjectId> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &xdg_toplevel::XdgToplevel, req: xdg_toplevel::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        use xdg_toplevel::Request as R;
        let Some(id) = s.window_of(d) else { return };
        match req {
            R::SetTitle { title } => s.set_title(id, title),
            R::SetAppId { app_id } => {
                // a program from elsewhere may call itself "settings", but must not look like ours
                let w = s.win_mut(id);
                let foreign = w.run_id.as_ref().is_some_and(|r| r.starts_with("program-"));
                w.app_id = if foreign { "program".into() } else { app_id };
            }
            R::Move { .. } => s.start_move(id),
            R::Resize { edges: WEnum::Value(e), .. } => {
                let e = e as i32;
                s.start_resize(id, (if e & 4 != 0 { -1 } else if e & 8 != 0 { 1 } else { 0 }, if e & 1 != 0 { -1 } else if e & 2 != 0 { 1 } else { 0 }));
            }
            R::SetMinSize { width, height } => s.win_mut(id).min = (width, height),
            R::SetMaximized => s.place(id, crate::desk::Place::Max),
            R::SetMaxSize { width, height } => s.win_mut(id).max = (width, height),
            R::SetParent { parent } => {
                let parent = parent.and_then(|p| s.window_of(p.data::<ObjectId>()?));
                s.win_mut(id).parent = parent.filter(|p| *p != id);
            }
            R::UnsetMaximized | R::UnsetFullscreen => s.unplace(id),
            R::SetFullscreen { output } => {
                let on = output.and_then(|o| o.data::<String>().and_then(|id| s.screens.iter().position(|s| s.id == *id)));
                match on {
                    Some(n) => s.place_on(id, crate::desk::Place::Full, n),
                    None => s.place(id, crate::desk::Place::Full),
                }
            }
            R::SetMinimized => s.minimize(id),
            _ => {}
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, _: &xdg_toplevel::XdgToplevel, d: &ObjectId) {
        if let Some(id) = s.window_of(d) {
            s.remove_window(id);
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ObjectId> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &xdg_popup::XdgPopup, _: xdg_popup::Request, _: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    fn destroyed(s: &mut Self, _: ClientId, _: &xdg_popup::XdgPopup, d: &ObjectId) {
        s.damage_surface(d);
        s.popups.retain(|p| p.surf != *d);
        s.repoint();
    }
}

impl Dispatch<deco_mgr::ZxdgDecorationManagerV1, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &deco_mgr::ZxdgDecorationManagerV1, req: deco_mgr::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let deco_mgr::Request::GetToplevelDecoration { id, toplevel } = req {
            let surf = toplevel.data::<ObjectId>().unwrap().clone();
            let d = di.init(id, surf.clone());
            d.configure(deco::Mode::ServerSide);
            if let Some(w) = s.window_of(&surf) {
                s.win_mut(w).framed = true;
            }
        }
    }
}

impl Dispatch<deco::ZxdgToplevelDecorationV1, ObjectId> for Desktop {
    fn request(s: &mut Self, _: &Client, r: &deco::ZxdgToplevelDecorationV1, req: deco::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let Some(w) = s.window_of(d) else { return };
        let client = matches!(req, deco::Request::SetMode { mode: WEnum::Value(deco::Mode::ClientSide) });
        if matches!(req, deco::Request::SetMode { .. } | deco::Request::UnsetMode) {
            s.win_mut(w).framed = !client;
            r.configure(if client { deco::Mode::ClientSide } else { deco::Mode::ServerSide });
        }
    }
}

// ---- clipboard ----

/// Where something was copied.
#[derive(Clone)]
pub enum Source {
    Wayland(wl_data_source::WlDataSource),
    /// In a program of this X server.
    X11(u32),
}

/// What was copied. The desktop keeps its own copy of the text, so it can still
/// be pasted after the program it came from has closed.
#[derive(Clone)]
pub struct Clip {
    source: Source,
    mimes: Vec<String>,
    kept: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

const KEEP: [&str; 3] = ["text/plain;charset=utf-8", "application/x-candor-files", "UTF8_STRING"];

fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut e = [0; 2];
    if unsafe { libc::pipe2(e.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    unsafe { Some((OwnedFd::from_raw_fd(e[0]), OwnedFd::from_raw_fd(e[1]))) }
}

impl Desktop {
    pub fn set_clip(&mut self, source: Source, mimes: Vec<String>) {
        let kept = Arc::new(Mutex::new(HashMap::new()));
        let clip = Clip { source, mimes, kept };
        for m in KEEP.iter().filter(|k| clip.mimes.iter().any(|m| m == *k)) {
            let Some((rd, wr)) = pipe() else { continue };
            self.fetch(&clip.source, m.to_string(), wr);
            let kept = clip.kept.clone();
            std::thread::spawn(move || {
                let mut b = Vec::new();
                if std::fs::File::from(rd).take(16 << 20).read_to_end(&mut b).is_ok() {
                    kept.lock().unwrap().insert(m.to_string(), b);
                }
            });
        }
        if let Some(Clip { source: Source::Wayland(old), .. }) = self.clip.replace(clip) {
            if old.is_alive() {
                old.cancelled();
            }
        }
        self.offer_clip();
    }

    /// Is what it was copied in still there?
    fn lives(&self, s: &Source) -> bool {
        match s {
            Source::Wayland(s) => s.is_alive(),
            Source::X11(n) => self.xs.has(*n),
        }
    }

    fn fetch(&self, s: &Source, mime: String, to: OwnedFd) {
        match s {
            Source::Wayland(s) => s.send(mime, to.as_fd()),
            Source::X11(n) => self.xs.tell(*n, ToX::Give(mime, to)),
        }
    }

    /// Somebody pastes: have it written there.
    pub fn give_clip(&self, c: &Clip, mime: String, to: OwnedFd) {
        let kept = c.kept.lock().unwrap();
        match kept.get(&mime).or_else(|| kept.values().next().filter(|_| !self.lives(&c.source))) {
            Some(b) => {
                let b = b.clone();
                std::thread::spawn(move || drop(std::io::Write::write_all(&mut std::fs::File::from(to), &b)));
            }
            None if self.lives(&c.source) => self.fetch(&c.source, mime, to),
            None => {}
        }
    }

    /// Tell the program in front what could be pasted.
    pub fn offer_clip(&mut self) {
        let Some(front) = self.front_surface() else { return };
        if let Some(Kind::X11(n, _)) = self.front.and_then(|f| self.win(f)).map(|w| &w.kind) {
            if let Some(c) = self.clip.as_ref().filter(|c| !matches!(c.source, Source::X11(m) if m == *n)) {
                self.xs.tell(*n, ToX::Offer(c.mimes.clone()));
            }
            return;
        }
        let dh = self.dh.clone();
        for d in self.data_devices.clone() {
            if !d.id().same_client_as(&front) {
                continue;
            }
            let Some(clip) = &self.clip else {
                d.selection(None);
                continue;
            };
            let Some(client) = d.client() else { continue };
            let Ok(offer) = client.create_resource::<wl_data_offer::WlDataOffer, _, Desktop>(&dh, d.version(), clip.clone()) else { continue };
            d.data_offer(&offer);
            for m in &clip.mimes {
                offer.offer(m.clone());
            }
            d.selection(Some(&offer));
        }
    }
}

impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_data_device_manager::WlDataDeviceManager, req: wl_data_device_manager::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        match req {
            wl_data_device_manager::Request::CreateDataSource { id } => drop(di.init(id, Mutex::new(Vec::new()))),
            wl_data_device_manager::Request::GetDataDevice { id, .. } => s.data_devices.push(di.init(id, ())),
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, Mutex<Vec<String>>> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &wl_data_source::WlDataSource, req: wl_data_source::Request, d: &Mutex<Vec<String>>, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_data_source::Request::Offer { mime_type } = req {
            d.lock().unwrap().push(mime_type);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_data_device::WlDataDevice, req: wl_data_device::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_data_device::Request::SetSelection { source: Some(src), .. } = req {
            let mimes = src.data::<Mutex<Vec<String>>>().unwrap().lock().unwrap().clone();
            s.set_clip(Source::Wayland(src), mimes);
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, r: &wl_data_device::WlDataDevice, _: &()) {
        s.data_devices.retain(|d| d != r);
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, Clip> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &wl_data_offer::WlDataOffer, req: wl_data_offer::Request, d: &Clip, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_data_offer::Request::Receive { mime_type, fd } = req {
            s.give_clip(d, mime_type, fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_open_below_and_flip_at_the_edge() {
        let mut p = Positioner { size: (100, 200), anchor_rect: rect(10, 10, 50, 20), anchor: 6, gravity: 8, adjust: 1 | 2 | 8, offset: (0, 0) };
        let room = rect(0, 0, 800, 600);
        assert_eq!(p.place(room), rect(10, 30, 100, 200));
        p.anchor_rect = rect(10, 550, 50, 20);
        assert_eq!(p.place(room), rect(10, 350, 100, 200));
        p.anchor_rect = rect(780, 10, 50, 20);
        assert_eq!(p.place(room).right(), 800);
    }
}
