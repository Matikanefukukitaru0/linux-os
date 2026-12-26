//! Icons: Lucide's line icons, rasterised at the size asked for.

use crate::canvas::{Canvas, Color};
use crate::geom::Rect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use svgtypes::{SimplePathSegment, SimplifyingPathParser};
use tiny_skia::{LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform};

macro_rules! icons {
    ($($name:literal)*) => {
        fn source(name: &str) -> Option<&'static str> {
            Some(match name {
                $($name => include_str!(concat!("../../../assets/icons/", $name, ".svg")),)*
                _ => return None,
            })
        }
        #[cfg(test)]
        const ALL: &[&str] = &[$($name),*];
    };
}
include!("icon_list.rs");

thread_local! {
    static CACHE: RefCell<HashMap<(String, u16, u8), Rc<Vec<u8>>>> = RefCell::new(HashMap::new());
}

fn attr<'a>(el: &'a str, name: &str) -> Option<&'a str> {
    let at = el.find(&format!(" {name}=\""))? + name.len() + 3;
    el[at..].split('"').next()
}

fn build(name: &str) -> PathBuilder {
    let mut pb = PathBuilder::new();
    let src = source(name).unwrap_or_else(|| panic!("no icon called {name}"));
    for el in src.split('<').skip(2) {
        let num = |n: &str| attr(el, n).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        match el.split([' ', '/', '>']).next().unwrap_or("") {
            "path" => {
                let mut open = false;
                for seg in SimplifyingPathParser::from(attr(el, "d").unwrap_or("")).flatten() {
                    match seg {
                        SimplePathSegment::MoveTo { x, y } => {
                            pb.move_to(x as f32, y as f32);
                            open = true;
                        }
                        SimplePathSegment::LineTo { x, y } => pb.line_to(x as f32, y as f32),
                        SimplePathSegment::CurveTo { x1, y1, x2, y2, x, y } => {
                            pb.cubic_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32)
                        }
                        SimplePathSegment::Quadratic { x1, y1, x, y } => {
                            pb.quad_to(x1 as f32, y1 as f32, x as f32, y as f32)
                        }
                        SimplePathSegment::ClosePath if open => pb.close(),
                        SimplePathSegment::ClosePath => {}
                    }
                }
            }
            "circle" => pb.push_circle(num("cx"), num("cy"), num("r")),
            "line" => {
                pb.move_to(num("x1"), num("y1"));
                pb.line_to(num("x2"), num("y2"));
            }
            "polyline" | "polygon" => {
                let v: Vec<f32> =
                    attr(el, "points").unwrap_or("").split([' ', ',']).filter_map(|n| n.parse().ok()).collect();
                for (i, p) in v.chunks_exact(2).enumerate() {
                    if i == 0 {
                        pb.move_to(p[0], p[1]);
                    } else {
                        pb.line_to(p[0], p[1]);
                    }
                }
            }
            "rect" => {
                let (x, y, w, h) = (num("x"), num("y"), num("width"), num("height"));
                let r = num("rx").max(num("ry")).min(w / 2.0).min(h / 2.0);
                let k = r * 0.4477; // distance of the control points for a circular corner
                pb.move_to(x + r, y);
                pb.line_to(x + w - r, y);
                pb.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
                pb.line_to(x + w, y + h - r);
                pb.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
                pb.line_to(x + r, y + h);
                pb.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
                pb.line_to(x, y + r);
                pb.cubic_to(x, y + k, x + k, y, x + r, y);
                pb.close();
            }
            _ => {}
        }
    }
    pb
}

fn mask(name: &str, size: i32, weight: f32) -> Rc<Vec<u8>> {
    let key = (name.to_string(), size as u16, (weight * 16.0) as u8);
    CACHE.with_borrow_mut(|c| {
        c.entry(key)
            .or_insert_with(|| {
                let size = size.max(1) as u32;
                let mut pm = Pixmap::new(size, size).unwrap();
                if let Some(path) = build(name).finish() {
                    let mut paint = Paint::default();
                    paint.set_color_rgba8(255, 255, 255, 255);
                    paint.anti_alias = true;
                    let s = size as f32 / 24.0;
                    let stroke = Stroke {
                        width: weight / s,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    };
                    pm.stroke_path(&path, &paint, &stroke, Transform::from_scale(s, s), None::<&Mask>);
                }
                Rc::new(pm.pixels().iter().map(|p| p.alpha()).collect())
            })
            .clone()
    })
}

/// Draw an icon centred in `r`, `size` pixels square.
pub fn icon(cv: &mut Canvas, name: &str, r: Rect, size: i32, color: Color) {
    let weight = if size <= 18 { 1.5 } else { size as f32 / 13.0 };
    icon_weight(cv, name, r, size, weight, color);
}

pub fn icon_weight(cv: &mut Canvas, name: &str, r: Rect, size: i32, weight: f32, color: Color) {
    let at = r.centered(size, size);
    let m = mask(name, size, weight);
    cv.mask(at.x, at.y, size, size, &m, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws_something() {
        for name in ALL {
            let m = mask(name, 24, 2.0);
            let ink = m.iter().filter(|a| **a > 128).count();
            // the weakest signal is just a dot
            assert!(ink > if name == &"wifi-zero" { 3 } else { 15 }, "{name} is blank ({ink})");
        }
    }
}
