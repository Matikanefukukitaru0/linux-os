//! What games ask for beyond a window: pictures that are shown larger than
//! they are drawn, and a mouse that only says how far it was moved.

use crate::desk::{Desktop, Surf};
use candor_ui::geom::{rect, Rect};
use std::sync::Mutex;
use wayland_protocols::wp::pointer_constraints::zv1::server::{
    zwp_confined_pointer_v1::{self as confined, ZwpConfinedPointerV1},
    zwp_locked_pointer_v1::{self as locked, ZwpLockedPointerV1},
    zwp_pointer_constraints_v1::{self as limits, Lifetime, ZwpPointerConstraintsV1},
};
use wayland_protocols::wp::relative_pointer::zv1::server::{
    zwp_relative_pointer_manager_v1::{self as relatives, ZwpRelativePointerManagerV1},
    zwp_relative_pointer_v1::{self as relative, ZwpRelativePointerV1},
};
use wayland_protocols::wp::viewporter::server::{wp_viewport as viewport, wp_viewporter as viewporter};
use wayland_server::backend::{ClientId, ObjectId};
use wayland_server::protocol::wl_pointer::WlPointer;
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum};

pub fn globals(dh: &DisplayHandle) {
    dh.create_global::<Desktop, viewporter::WpViewporter, ()>(1, ());
    dh.create_global::<Desktop, ZwpPointerConstraintsV1, ()>(1, ());
    dh.create_global::<Desktop, ZwpRelativePointerManagerV1, ()>(1, ());
}

macro_rules! plain_globals {
    ($($t:ty),*) => {$(
        impl GlobalDispatch<$t, ()> for Desktop {
            fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<$t>, _: &(), di: &mut DataInit<'_, Self>) {
                di.init(r, ());
            }
        }
    )*};
}
plain_globals!(viewporter::WpViewporter, ZwpPointerConstraintsV1, ZwpRelativePointerManagerV1);

// ---- pictures of another size ----

/// Which part of a picture to show, and how large.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub part: Option<(f64, f64, f64, f64)>,
    pub size: Option<(i32, i32)>,
}

impl Dispatch<viewporter::WpViewporter, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &viewporter::WpViewporter, req: viewporter::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let viewporter::Request::GetViewport { id, surface } = req {
            di.init(id, surface.id());
        }
    }
}

impl Dispatch<viewport::WpViewport, ObjectId> for Desktop {
    fn request(s: &mut Self, _: &Client, r: &viewport::WpViewport, req: viewport::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let Some(sf) = s.surfs.get_mut(d) else { return };
        let mut v = sf.next.view.unwrap_or(sf.view);
        match req {
            viewport::Request::SetSource { x, y, width, height } => {
                let unset = [x, y, width, height].iter().all(|n| *n == -1.0);
                if !unset && (x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0) {
                    return r.post_error(viewport::Error::BadValue, "no such part");
                }
                v.part = (!unset).then_some((x, y, width, height));
            }
            viewport::Request::SetDestination { width, height } => {
                let unset = (width, height) == (-1, -1);
                if !unset && (width <= 0 || height <= 0) {
                    return r.post_error(viewport::Error::BadValue, "no such size");
                }
                v.size = (!unset).then_some((width.min(1 << 14), height.min(1 << 14)));
            }
            viewport::Request::Destroy => v = View::default(),
            _ => return,
        }
        sf.next.view = Some(v);
    }
}

impl View {
    pub fn plain(&self) -> bool {
        *self == View::default()
    }

    /// The part that is asked for, in the size that is asked for.
    pub fn apply(&self, px: &[u32], w: i32, h: i32) -> (Vec<u32>, i32, i32) {
        let (x, y, pw, ph) = self.part.unwrap_or((0.0, 0.0, w as f64, h as f64));
        let (tw, th) = self.size.unwrap_or((pw.round() as i32, ph.round() as i32));
        if px.len() != (w * h) as usize || px.is_empty() || tw < 1 || th < 1 {
            return (vec![], 0, 0);
        }
        // for every row and column: which two of the picture's, and how much of the second
        let along = |from: f64, len: f64, n: i32, max: i32| -> Vec<(usize, usize, u32)> {
            (0..n)
                .map(|i| {
                    let at = (from + (i as f64 + 0.5) * len / n as f64 - 0.5).clamp(0.0, (max - 1) as f64);
                    let a = at as usize;
                    (a, (a + 1).min(max as usize - 1), ((at - a as f64) * 256.0) as u32)
                })
                .collect()
        };
        let (cols, rows) = (along(x, pw, tw, w), along(y, ph, th, h));
        let mix = |a: u32, b: u32, k: u32| {
            let odd = |v: u32| v >> 8 & 0x00ff_00ff;
            let even = |v: u32| v & 0x00ff_00ff;
            let one = |a: u32, b: u32| (a * (256 - k) + b * k) >> 8 & 0x00ff_00ff;
            one(even(a), even(b)) | one(odd(a), odd(b)) << 8
        };
        let mut out = Vec::with_capacity((tw * th) as usize);
        for (r0, r1, ky) in rows {
            let (r0, r1) = (&px[r0 * w as usize..][..w as usize], &px[r1 * w as usize..][..w as usize]);
            for (c0, c1, kx) in &cols {
                out.push(mix(mix(r0[*c0], r0[*c1], *kx), mix(r1[*c0], r1[*c1], *kx), ky));
            }
        }
        (out, tw, th)
    }
}

// ---- holding on to the mouse ----

enum Limit {
    Locked(ZwpLockedPointerV1),
    Confined(ZwpConfinedPointerV1),
}

/// A program wants the pointer to stay where it is, or in its window. It gets
/// that while its window is in front and the pointer is on it. Anything of the
/// desktop's that opens ends it for as long as it is open.
pub struct Hold {
    limit: Limit,
    surf: ObjectId,
    on: bool,
    /// Only the first time.
    once: bool,
    /// Where the program would like to see the pointer afterwards.
    leave_at: Option<(f64, f64)>,
}

impl Dispatch<ZwpPointerConstraintsV1, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &ZwpPointerConstraintsV1, req: limits::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        let once = |l: WEnum<Lifetime>| l == WEnum::Value(Lifetime::Oneshot);
        let (limit, surf, once) = match req {
            limits::Request::LockPointer { id, surface, lifetime, .. } => (Limit::Locked(di.init(id, ())), surface.id(), once(lifetime)),
            limits::Request::ConfinePointer { id, surface, lifetime, .. } => (Limit::Confined(di.init(id, ())), surface.id(), once(lifetime)),
            _ => return,
        };
        s.holds.push(Hold { limit, surf, on: false, once, leave_at: None });
        s.check_holds();
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, r: &ZwpLockedPointerV1, req: locked::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let locked::Request::SetCursorPositionHint { surface_x, surface_y } = req {
            if let Some(h) = s.holds.iter_mut().find(|h| matches!(&h.limit, Limit::Locked(l) if l == r)) {
                h.leave_at = Some((surface_x, surface_y));
            }
        }
    }
    fn destroyed(s: &mut Self, _: ClientId, r: &ZwpLockedPointerV1, _: &()) {
        let Some(i) = s.holds.iter().position(|h| matches!(&h.limit, Limit::Locked(l) if l == r)) else { return };
        let h = s.holds.remove(i);
        if let (true, Some((x, y)), Some((ox, oy))) = (h.on, h.leave_at, s.origin(&h.surf)) {
            s.put_pointer(ox as f32 + x as f32, oy as f32 + y as f32);
        }
    }
}

impl Dispatch<ZwpConfinedPointerV1, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &ZwpConfinedPointerV1, _: confined::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    fn destroyed(s: &mut Self, _: ClientId, r: &ZwpConfinedPointerV1, _: &()) {
        s.holds.retain(|h| !matches!(&h.limit, Limit::Confined(c) if c == r));
    }
}

/// Which pointer it goes with.
type Of = Mutex<ObjectId>;

impl Dispatch<ZwpRelativePointerManagerV1, ()> for Desktop {
    fn request(s: &mut Self, _: &Client, _: &ZwpRelativePointerManagerV1, req: relatives::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let relatives::Request::GetRelativePointer { id, pointer } = req {
            s.relatives.push(di.init(id, Mutex::new(pointer.id())));
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, Of> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &ZwpRelativePointerV1, _: relative::Request, _: &Of, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    fn destroyed(s: &mut Self, _: ClientId, r: &ZwpRelativePointerV1, _: &Of) {
        s.relatives.retain(|p| p != r);
    }
}

impl Desktop {
    /// Give the pointer to whoever may hold it now, and take it from the rest.
    pub fn check_holds(&mut self) {
        if self.holds.is_empty() {
            return;
        }
        let busy = self.panels_called();
        let front = self.front_surface();
        let on = self.pointed_at().cloned();
        self.holds.retain_mut(|h| {
            let may = !busy && on.as_ref() == Some(&h.surf) && front.as_ref().is_some_and(|f| f.same_client_as(&h.surf));
            if h.on == may {
                return true;
            }
            h.on = may;
            match &h.limit {
                Limit::Locked(l) if may => l.locked(),
                Limit::Locked(l) => l.unlocked(),
                Limit::Confined(c) if may => c.confined(),
                Limit::Confined(c) => c.unconfined(),
            }
            may || !h.once
        });
    }

    pub fn pointer_locked(&self) -> bool {
        self.holds.iter().any(|h| h.on && matches!(h.limit, Limit::Locked(_)))
    }

    /// Where the pointer has to stay in, if anywhere.
    pub fn pointer_room(&self) -> Option<Rect> {
        let h = self.holds.iter().find(|h| h.on && matches!(h.limit, Limit::Confined(_)))?;
        let (x, y) = self.origin(&h.surf)?;
        let s: &Surf = self.surfs.get(&h.surf)?;
        Some(rect(x, y, s.w, s.h))
    }

    /// How far the pointer would go, and how far the mouse was really moved.
    /// Games look around by the second, which is not faster for faster hands.
    pub fn tell_relative(&self, pointers: &[WlPointer], by: (f32, f32), raw: (f32, f32)) {
        let us = self.now_us();
        for r in &self.relatives {
            let of = r.data::<Of>().unwrap().lock().unwrap();
            if pointers.iter().any(|p| p.id() == *of) {
                r.relative_motion((us >> 32) as u32, us as u32, by.0 as f64, by.1 as f64, raw.0 as f64, raw.1 as f64);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_shown_in_any_size() {
        let px = [0xff00_0000, 0xffff_ffff, 0xffff_ffff, 0xff00_0000];
        let same = View { part: None, size: Some((2, 2)) };
        assert_eq!(same.apply(&px, 2, 2), (px.to_vec(), 2, 2));
        let (big, w, h) = View { part: None, size: Some((4, 4)) }.apply(&px, 2, 2);
        assert_eq!((w, h, big[0], big[3], big[15]), (4, 4, px[0], px[1], px[3]));
        // in between, colours mix, and stay solid
        assert!(big.iter().all(|p| p >> 24 >= 0xfe) && big[1] & 0xff > 0x20 && big[1] & 0xff < 0x60);
        let part = View { part: Some((1.0, 0.0, 1.0, 1.0)), size: None };
        assert_eq!(part.apply(&px, 2, 2), (vec![px[1]], 1, 1));
        assert_eq!(part.apply(&[], 0, 0), (vec![], 0, 0));
    }
}
