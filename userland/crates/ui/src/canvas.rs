//! Drawing into a block of pixels. Colours are premultiplied 0xAARRGGBB, which
//! is also what the screen and Wayland's shared-memory buffers use, so nothing
//! is ever converted on its way to the glass.

use crate::geom::{rect, Rect};

pub type Color = u32;

pub const fn rgb(v: u32) -> Color {
    0xff00_0000 | v
}

/// `v` as 0xRRGGBB at the given opacity (0 to 255), premultiplied.
pub const fn rgba(v: u32, a: u32) -> Color {
    let r = ((v >> 16) & 0xff) * a / 255;
    let g = ((v >> 8) & 0xff) * a / 255;
    let b = (v & 0xff) * a / 255;
    (a << 24) | (r << 16) | (g << 8) | b
}

#[inline(always)]
pub fn scale(c: Color, a: u32) -> Color {
    // a: 0..=255; two channels at a time, divided by 255 with exact rounding,
    // so that something opaque stays opaque whatever is drawn over it
    let rb = (c & 0x00ff_00ff) * a + 0x0080_0080;
    let ag = ((c >> 8) & 0x00ff_00ff) * a + 0x0080_0080;
    let rb = (rb + ((rb >> 8) & 0x00ff_00ff)) >> 8;
    let ag = ag + ((ag >> 8) & 0x00ff_00ff);
    (rb & 0x00ff_00ff) | (ag & 0xff00_ff00)
}

#[inline(always)]
pub fn over(dst: Color, src: Color) -> Color {
    let a = src >> 24;
    if a == 255 {
        return src;
    }
    if src == 0 {
        return dst;
    }
    src.wrapping_add(scale(dst, 255 - a))
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = (t.clamp(0.0, 1.0) * 255.0) as u32;
    scale(a, 255 - t).wrapping_add(scale(b, t))
}

pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: i32, h: i32) -> Self {
        assert!(px.len() >= (w.max(0) * h.max(0)) as usize);
        Canvas { px, w, h, clip: rect(0, 0, w, h) }
    }

    /// A canvas of this size that ignores everything drawn on it.
    pub fn blank(w: i32, h: i32) -> Canvas<'static> {
        Canvas { px: &mut [], w, h, clip: rect(0, 0, 0, 0) }
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Narrow drawing to `r`; returns the previous clip for `restore_clip`.
    pub fn push_clip(&mut self, r: Rect) -> Rect {
        let old = self.clip;
        self.clip = old.intersect(&r);
        old
    }

    pub fn restore_clip(&mut self, old: Rect) {
        self.clip = old;
    }

    #[inline]
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let base = (y * self.w) as usize;
        &mut self.px[base + x0 as usize..base + x1 as usize]
    }

    pub fn clear(&mut self, c: Color) {
        let r = self.clip;
        for y in r.y..r.bottom() {
            self.row(y, r.x, r.right()).fill(c);
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.clip);
        if r.is_empty() || c == 0 {
            return;
        }
        let opaque = c >> 24 == 255;
        for y in r.y..r.bottom() {
            let row = self.row(y, r.x, r.right());
            if opaque {
                row.fill(c);
            } else {
                for p in row {
                    *p = over(*p, c);
                }
            }
        }
    }

    #[inline]
    pub fn dot(&mut self, x: i32, y: i32, c: Color) {
        if self.clip.contains(x, y) {
            let i = (y * self.w + x) as usize;
            self.px[i] = over(self.px[i], c);
        }
    }

    /// Vertical gradient.
    pub fn gradient(&mut self, r: Rect, top: Color, bottom: Color) {
        let v = r.intersect(&self.clip);
        for y in v.y..v.bottom() {
            let c = mix(top, bottom, (y - r.y) as f32 / (r.h - 1).max(1) as f32);
            self.fill(rect(v.x, y, v.w, 1), c);
        }
    }

    pub fn round_rect(&mut self, r: Rect, radius: i32, c: Color) {
        self.round_shape(r, radius as f32, c, None);
    }

    /// Outline drawn just inside `r`.
    pub fn round_border(&mut self, r: Rect, radius: i32, width: f32, c: Color) {
        self.round_shape(r, radius as f32, c, Some(width));
    }

    fn round_shape(&mut self, r: Rect, radius: f32, c: Color, border: Option<f32>) {
        let v = r.intersect(&self.clip);
        if v.is_empty() || c == 0 {
            return;
        }
        let radius = radius.min(r.w as f32 / 2.0).min(r.h as f32 / 2.0).max(0.0);
        let edge = radius.ceil().max(border.unwrap_or(0.0).ceil()) as i32;
        for y in v.y..v.bottom() {
            let near_top = y < r.y + edge || y >= r.bottom() - edge;
            let mut x = v.x;
            while x < v.right() {
                let in_side = x < r.x + edge || x >= r.right() - edge;
                if !near_top && !in_side {
                    // the middle: solid, or empty for an outline
                    let end = (r.right() - edge).min(v.right());
                    if border.is_none() {
                        self.fill(rect(x, y, end - x, 1), c);
                    }
                    x = end;
                    continue;
                }
                if near_top && !in_side {
                    // straight top and bottom edges: same for the whole span
                    let end = (r.right() - edge).min(v.right());
                    let a = coverage(r, radius, border, x, y);
                    if a > 0 {
                        self.fill(rect(x, y, end - x, 1), scale(c, a));
                    }
                    x = end;
                    continue;
                }
                let a = coverage(r, radius, border, x, y);
                if a > 0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = over(self.px[i], scale(c, a));
                }
                x += 1;
            }
        }
    }

    /// Soft shadow around `r` (not under it), `blur` pixels wide.
    pub fn shadow(&mut self, r: Rect, blur: i32, alpha: u32) {
        let outer = r.inset(-blur).translate(0, blur / 3);
        let v = outer.intersect(&self.clip);
        if v.is_empty() {
            return;
        }
        // Product of two one-dimensional falloffs, which is what a blurred box is.
        let fall = |d: i32, len: i32| -> f32 {
            let b = blur as f32;
            let t = ((d as f32 + 0.5) / (2.0 * b)).clamp(0.0, 1.0);
            let u = (((len - d) as f32 - 0.5) / (2.0 * b)).clamp(0.0, 1.0);
            let s = |t: f32| t * t * (3.0 - 2.0 * t);
            s(t) * s(u)
        };
        let cols: Vec<f32> = (v.x..v.right()).map(|x| fall(x - outer.x, outer.w)).collect();
        for y in v.y..v.bottom() {
            let fy = fall(y - outer.y, outer.h) * alpha as f32;
            let inside_y = y >= r.y + 8 && y < r.bottom() - 8;
            for (i, fx) in cols.iter().enumerate() {
                let x = v.x + i as i32;
                if inside_y && x >= r.x && x < r.right() {
                    continue;
                }
                let a = (fx * fy) as u32;
                if a > 0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = over(self.px[i], a << 24);
                }
            }
        }
    }

    /// Paint `c` through an 8-bit mask.
    pub fn mask(&mut self, x: i32, y: i32, mw: i32, mh: i32, mask: &[u8], c: Color) {
        let v = rect(x, y, mw, mh).intersect(&self.clip);
        if v.is_empty() {
            return;
        }
        for yy in v.y..v.bottom() {
            let m = ((yy - y) * mw + (v.x - x)) as usize;
            let w = self.w;
            let base = (yy * w + v.x) as usize;
            let row = &mut self.px[base..base + v.w as usize];
            for (p, a) in row.iter_mut().zip(&mask[m..m + v.w as usize]) {
                match *a {
                    0 => {}
                    255 => *p = over(*p, c),
                    a => *p = over(*p, scale(c, a as u32)),
                }
            }
        }
    }

    /// Copy pixels without looking at their transparency.
    pub fn copy(&mut self, x: i32, y: i32, src: &[u32], sw: i32, sh: i32) {
        self.blit_with(x, y, src, sw, sh, |d, s| d.copy_from_slice(s));
    }

    /// Lay translucent pixels over what is there.
    pub fn blend(&mut self, x: i32, y: i32, src: &[u32], sw: i32, sh: i32) {
        self.blit_with(x, y, src, sw, sh, |d, s| {
            for (d, s) in d.iter_mut().zip(s) {
                *d = over(*d, *s);
            }
        });
    }

    /// `blend`, with the whole image at `alpha` out of 255.
    pub fn blend_alpha(&mut self, x: i32, y: i32, src: &[u32], sw: i32, sh: i32, alpha: u32) {
        self.blit_with(x, y, src, sw, sh, |d, s| {
            for (d, s) in d.iter_mut().zip(s) {
                *d = over(*d, scale(*s, alpha));
            }
        });
    }

    fn blit_with(&mut self, x: i32, y: i32, src: &[u32], sw: i32, sh: i32, f: impl Fn(&mut [u32], &[u32])) {
        let v = rect(x, y, sw, sh).intersect(&self.clip);
        if v.is_empty() {
            return;
        }
        for yy in v.y..v.bottom() {
            let s = ((yy - y) * sw + (v.x - x)) as usize;
            f(self.row(yy, v.x, v.right()), &src[s..s + v.w as usize]);
        }
    }

    /// Scale an image into `r`, averaging when shrinking so thumbnails stay smooth.
    pub fn image(&mut self, r: Rect, src: &[u32], sw: i32, sh: i32) {
        let v = r.intersect(&self.clip);
        if v.is_empty() || sw <= 0 || sh <= 0 {
            return;
        }
        for y in v.y..v.bottom() {
            let sy0 = ((y - r.y) as i64 * sh as i64 / r.h as i64) as i32;
            let sy1 = (((y - r.y + 1) as i64 * sh as i64 / r.h as i64) as i32).clamp(sy0 + 1, sh.max(sy0 + 1)).min(sh);
            for x in v.x..v.right() {
                let sx0 = ((x - r.x) as i64 * sw as i64 / r.w as i64) as i32;
                let sx1 = (((x - r.x + 1) as i64 * sw as i64 / r.w as i64) as i32).clamp(sx0 + 1, sw.max(sx0 + 1)).min(sw);
                // at most 4x4 samples per pixel: plenty for the eye, cheap for old machines
                let (stepx, stepy) = (((sx1 - sx0) / 4).max(1), ((sy1 - sy0) / 4).max(1));
                let (mut a, mut rr, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                let mut sy = sy0;
                while sy < sy1 {
                    let mut sx = sx0;
                    while sx < sx1 {
                        let p = src[(sy * sw + sx) as usize];
                        a += p >> 24;
                        rr += (p >> 16) & 0xff;
                        g += (p >> 8) & 0xff;
                        b += p & 0xff;
                        n += 1;
                        sx += stepx;
                    }
                    sy += stepy;
                }
                if n > 0 {
                    let c = ((a / n) << 24) | ((rr / n) << 16) | ((g / n) << 8) | (b / n);
                    let i = (y * self.w + x) as usize;
                    self.px[i] = over(self.px[i], c);
                }
            }
        }
    }
}

/// How much of pixel (x, y) a rounded rectangle (or its outline) covers, 0 to 255.
fn coverage(r: Rect, radius: f32, border: Option<f32>, x: i32, y: i32) -> u32 {
    // signed distance to a rounded box
    let hw = r.w as f32 / 2.0;
    let hh = r.h as f32 / 2.0;
    let px = (x as f32 + 0.5 - (r.x as f32 + hw)).abs();
    let py = (y as f32 + 0.5 - (r.y as f32 + hh)).abs();
    let qx = px - hw + radius;
    let qy = py - hh + radius;
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
    let outer = (0.5 - d).clamp(0.0, 1.0);
    let cov = match border {
        None => outer,
        Some(w) => outer - (0.5 - (d + w)).clamp(0.0, 1.0),
    };
    (cov * 255.0 + 0.5) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending() {
        assert_eq!(over(rgb(0x112233), rgb(0x445566)), rgb(0x445566));
        assert_eq!(over(rgb(0x112233), 0), rgb(0x112233));
        let half = over(rgb(0x000000), rgba(0xffffff, 128));
        assert!((half & 0xff).abs_diff(128) <= 1, "{half:x}");
        assert_eq!(half >> 24, 255);
        assert_eq!(scale(0xffffffff, 255), 0xffffffff);
        assert_eq!(scale(0xffffffff, 0), 0);
        for a in 0..256 {
            let v = over(rgb(0xffffff), rgba(0xffffff, a));
            assert_eq!(v >> 24, 255);
            assert!((v & 0xff) >= 254);
        }
    }

    /// The desktop draws whatever it is asked to, wherever that is. None of it
    /// may ever panic, or write outside the clip.
    #[test]
    fn nothing_breaks_at_the_edges() {
        let mut seed = 7u32;
        let mut next = |n: i32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as i32 % n
        };
        let src = vec![rgba(0x808080, 100); 400];
        let mask = vec![128u8; 400];
        for _ in 0..20_000 {
            let mut px = vec![0u32; 30 * 20];
            let mut c = Canvas::new(&mut px, 30, 20);
            let clip = rect(next(60) - 15, next(40) - 10, next(40), next(30));
            c.push_clip(clip);
            let r = rect(next(80) - 25, next(60) - 20, next(50) - 5, next(40) - 5);
            match next(10) {
                0 => c.fill(r, rgba(0xffffff, 90)),
                1 => c.round_rect(r, next(12), rgb(0xffffff)),
                2 => c.round_border(r, next(12), 1.5, rgb(0xffffff)),
                3 => c.shadow(r, 1 + next(20), 80),
                4 => c.mask(r.x, r.y, 20, 20, &mask, rgb(0xffffff)),
                5 => c.copy(r.x, r.y, &src, 20, 20),
                6 => c.blend_alpha(r.x, r.y, &src, 20, 20, 77),
                7 => c.image(r, &src, 20, 20),
                8 => c.gradient(r, rgb(1), rgb(2)),
                _ => drop(crate::text::draw(&mut c, crate::text::Font::Ui, 9.0 + next(20) as f32, r.x as f32, r.y, "Wjé日", rgb(0xffffff))),
            }
            for (i, p) in px.iter().enumerate() {
                assert!(*p == 0 || clip.contains(i as i32 % 30, i as i32 / 30));
            }
        }
    }

    #[test]
    fn drawing_stays_inside_the_clip() {
        let mut px = vec![0u32; 100];
        let mut c = Canvas::new(&mut px, 10, 10);
        let old = c.push_clip(rect(2, 2, 3, 3));
        c.fill(rect(-50, -50, 200, 200), rgb(0xffffff));
        c.round_rect(rect(-5, -5, 40, 40), 6, rgb(0xff0000));
        c.shadow(rect(0, 0, 10, 10), 4, 100);
        c.restore_clip(old);
        assert_eq!(px.iter().filter(|p| **p != 0).count(), 9);
    }

    #[test]
    fn rounded_corners_are_cut() {
        let mut px = vec![0u32; 400];
        Canvas::new(&mut px, 20, 20).round_rect(rect(0, 0, 20, 20), 8, rgb(0xffffff));
        assert_eq!(px[0], 0);
        assert_eq!(px[10 * 20 + 10], rgb(0xffffff));
        assert_eq!(px[10], rgb(0xffffff));
    }
}
