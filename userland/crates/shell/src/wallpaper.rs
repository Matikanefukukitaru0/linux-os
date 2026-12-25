//! Backgrounds. The built-in ones are painted to fit the screen, so they are
//! sharp at any size and take no space on disk.

use candor_ui::canvas::{mix, rgb, Canvas, Color};
use candor_ui::geom::rect;
use candor_ui::image;

pub const NAMES: [(&str, &str); 4] = [("dusk", "Dusk"), ("morning", "Morning"), ("night", "Night"), ("plain", "Plain")];

struct Scene {
    /// (position down the sky, colour)
    sky: &'static [(f32, u32)],
    sun: Option<(f32, f32, f32, u32)>,
    stars: bool,
    /// Far to near.
    hills: &'static [(f32, f32, u32, u32)],
}

const DUSK: Scene = Scene {
    sky: &[(0.0, 0x27335F), (0.30, 0x5B5B96), (0.52, 0xC08098), (0.68, 0xF3B48C), (1.0, 0xF9D9A8)],
    sun: Some((0.67, 0.585, 0.052, 0xFFF0CF)),
    stars: false,
    hills: &[(0.63, 0.050, 0x9A6F92, 0xB9839A), (0.70, 0.062, 0x6C5686, 0x7F638F), (0.78, 0.070, 0x434276, 0x54508A), (0.88, 0.055, 0x242A55, 0x2E3566)],
};
const MORNING: Scene = Scene {
    sky: &[(0.0, 0x6FA6D8), (0.45, 0xB4D5EA), (0.70, 0xEAF1EC), (1.0, 0xF7F3DF)],
    sun: Some((0.27, 0.34, 0.045, 0xFFFFF4)),
    stars: false,
    hills: &[(0.62, 0.045, 0xA9C7D3, 0xBCD5DB), (0.69, 0.060, 0x7FAAB0, 0x93B9B8), (0.78, 0.070, 0x4F8582, 0x64988C), (0.88, 0.055, 0x2C5F60, 0x397069)],
};
const NIGHT: Scene = Scene {
    sky: &[(0.0, 0x070B18), (0.5, 0x101A35), (0.75, 0x1D2D52), (1.0, 0x2A3F66)],
    sun: Some((0.76, 0.24, 0.030, 0xE8ECF5)),
    stars: true,
    hills: &[(0.66, 0.045, 0x1A2747, 0x1F2E52), (0.73, 0.060, 0x131D38, 0x182443), (0.81, 0.070, 0x0D1529, 0x111B33), (0.90, 0.055, 0x080D1B, 0x0B1223)],
};

/// Smooth, repeatable bumps: a few sines with fixed phases.
fn ridge(x: f32, seed: f32) -> f32 {
    (x * 2.1 + seed * 1.7).sin() * 0.55 + (x * 4.7 + seed * 3.1).sin() * 0.28 + (x * 10.3 + seed * 5.3).sin() * 0.10
        + (x * 23.0 + seed * 7.7).sin() * 0.035
}

fn paint(s: &Scene, w: i32, h: i32) -> Vec<u32> {
    let mut px = vec![0u32; (w * h) as usize];
    let (fw, fh) = (w as f32, h as f32);
    let mut cv = Canvas::new(&mut px, w, h);
    for y in 0..h {
        let t = y as f32 / fh / 0.75;
        let mut c = rgb(s.sky[0].1);
        for p in s.sky.windows(2) {
            if t >= p[0].0 {
                c = mix(rgb(p[0].1), rgb(p[1].1), (t - p[0].0) / (p[1].0 - p[0].0));
            }
        }
        cv.fill(rect(0, y, w, 1), c);
    }
    if s.stars {
        let mut r = 0x2545F491u32;
        for _ in 0..(w * h / 5200) {
            r ^= r << 13;
            r ^= r >> 17;
            r ^= r << 5;
            let (x, y) = ((r % w as u32) as i32, ((r >> 11) % (h as u32 * 6 / 10)) as i32);
            cv.dot(x, y, candor_ui::canvas::rgba(0xDFE8FF, 60 + (r >> 24) / 2));
        }
    }
    if let Some((x, y, r, c)) = s.sun {
        let (cx, cy, r) = (x * fw, y * fh, r * fh);
        let glow = r * 7.0;
        for yy in (cy - glow) as i32..(cy + glow) as i32 {
            for xx in (cx - glow) as i32..(cx + glow) as i32 {
                let d = ((xx as f32 - cx).powi(2) + (yy as f32 - cy).powi(2)).sqrt();
                let a = if d < r - 0.5 {
                    255.0
                } else if d < r + 0.5 {
                    255.0 * (r + 0.5 - d) + 80.0 * (d - r + 0.5)
                } else {
                    80.0 * (1.0 - (d - r) / (glow - r)).max(0.0).powi(2)
                };
                cv.dot(xx, yy, candor_ui::canvas::rgba(c, a as u32));
            }
        }
    }
    for (i, (base, amp, dark, light)) in s.hills.iter().enumerate() {
        for x in 0..w {
            let u = x as f32 / fh;
            let top = (base - amp * ridge(u, i as f32 + 1.0)) * fh;
            let y0 = top as i32;
            // lighter along the ridge, as if lit from behind
            let edge = 1.0 - (top - y0 as f32);
            cv.dot(x, y0, candor_ui::canvas::scale(rgb(*light), (edge * 255.0) as u32));
            let depth = (0.22 * fh) as i32;
            for y in (y0 + 1).max(0)..h {
                let t = ((y - y0) as f32 / depth as f32).min(1.0);
                cv.fill(rect(x, y, 1, 1), mix(rgb(*light), rgb(*dark), t));
            }
        }
    }
    px
}

/// `name` is one of `NAMES` or the path of a picture.
pub fn make(name: &str, w: i32, h: i32) -> Vec<Color> {
    match name {
        "morning" => paint(&MORNING, w, h),
        "night" => paint(&NIGHT, w, h),
        "plain" => vec![rgb(0x2F4A7D); (w * h) as usize],
        path if path.starts_with('/') => match image::load(path.as_ref()) {
            Ok(p) => {
                // fill the screen, cropping what sticks out
                let k = (w as f32 / p.w as f32).max(h as f32 / p.h as f32);
                let (iw, ih) = ((p.w as f32 * k).ceil() as i32, (p.h as f32 * k).ceil() as i32);
                let mut px = vec![rgb(0x202020); (w * h) as usize];
                Canvas::new(&mut px, w, h).image(rect((w - iw) / 2, (h - ih) / 2, iw, ih), &p.px, p.w, p.h);
                px
            }
            Err(_) => paint(&DUSK, w, h),
        },
        _ => paint(&DUSK, w, h),
    }
}
