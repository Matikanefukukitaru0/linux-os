//! Text: measuring, wrapping and drawing. Glyphs are rasterised once per size
//! and quarter-pixel position and then kept.

use crate::canvas::{Canvas, Color};
use ab_glyph::{Font as _, FontRef, GlyphId, PxScale, ScaleFont};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Font {
    Ui = 0,
    Bold = 1,
    Mono = 2,
}
const FALLBACK: u8 = 3;

struct Glyph {
    w: i32,
    h: i32,
    left: i32,
    top: i32,
    mask: Vec<u8>,
}

struct Fonts {
    faces: [FontRef<'static>; 4],
    glyphs: HashMap<(u8, u16, u16, u8), Option<Rc<Glyph>>>,
    chars: HashMap<(u8, char), (u8, GlyphId)>,
}

thread_local! {
    static FONTS: RefCell<Fonts> = RefCell::new(Fonts {
        faces: [
            FontRef::try_from_slice(include_bytes!("../../../assets/fonts/ui-regular.ttf")).unwrap(),
            FontRef::try_from_slice(include_bytes!("../../../assets/fonts/ui-semibold.ttf")).unwrap(),
            FontRef::try_from_slice(include_bytes!("../../../assets/fonts/mono-regular.ttf")).unwrap(),
            FontRef::try_from_slice(include_bytes!("../../../assets/fonts/fallback.ttf")).unwrap(),
        ],
        glyphs: HashMap::new(),
        chars: HashMap::new(),
    });
}

impl Fonts {
    fn find(&mut self, font: Font, c: char) -> (u8, GlyphId) {
        let faces = &self.faces;
        *self.chars.entry((font as u8, c)).or_insert_with(|| {
            let id = faces[font as usize].glyph_id(c);
            if id.0 != 0 {
                return (font as u8, id);
            }
            let id = faces[FALLBACK as usize].glyph_id(c);
            (FALLBACK, id)
        })
    }

    fn scale(&self, face: u8, size: f32) -> PxScale {
        // `size` is the em size in pixels; ab_glyph wants the full line height.
        let f = &self.faces[face as usize];
        PxScale::from(size * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0))
    }

    fn advance(&mut self, font: Font, size: f32, c: char) -> f32 {
        let (face, id) = self.find(font, c);
        let s = self.scale(face, size);
        self.faces[face as usize].as_scaled(s).h_advance(id)
    }

    fn glyph(&mut self, face: u8, id: GlyphId, size: f32, sub: u8) -> Option<Rc<Glyph>> {
        let key = (face, id.0, (size * 4.0) as u16, sub);
        if let Some(g) = self.glyphs.get(&key) {
            return g.clone();
        }
        if self.glyphs.len() > 3000 {
            self.glyphs.clear();
        }
        let s = self.scale(face, size);
        let g = id.with_scale_and_position(s, ab_glyph::point(sub as f32 / 4.0, 0.0));
        let out = self.faces[face as usize].outline_glyph(g).map(|o| {
            let b = o.px_bounds();
            let (w, h) = (b.width() as i32, b.height() as i32);
            let mut mask = vec![0u8; (w * h) as usize];
            o.draw(|x, y, c| {
                // a touch of extra weight: thin strokes otherwise look washed out
                let c = c.clamp(0.0, 1.0).powf(0.82);
                if let Some(p) = mask.get_mut((y as i32 * w + x as i32) as usize) {
                    *p = (c * 255.0 + 0.5) as u8;
                }
            });
            Rc::new(Glyph { w, h, left: b.min.x as i32, top: b.min.y as i32, mask })
        });
        self.glyphs.insert(key, out.clone());
        out
    }
}

/// Distance from the top of a line to its baseline, for text of `size` pixels.
pub fn ascent(size: f32) -> i32 {
    (size * 0.95).round() as i32
}

pub fn line_height(size: f32) -> i32 {
    (size * 1.38).round() as i32
}

pub fn measure(font: Font, size: f32, text: &str) -> f32 {
    FONTS.with_borrow_mut(|f| text.chars().map(|c| f.advance(font, size, c)).sum())
}

/// Draw one line with its baseline at `y`; returns where the next glyph would go.
pub fn draw(cv: &mut Canvas, font: Font, size: f32, x: f32, y: i32, text: &str, color: Color) -> f32 {
    let clip = cv.clip();
    if y + (size as i32) < clip.y || y - (size * 1.2) as i32 > clip.bottom() {
        return x + measure(font, size, text);
    }
    FONTS.with_borrow_mut(|f| {
        let mut pen = x;
        for c in text.chars() {
            let (face, id) = f.find(font, c);
            let whole = pen.floor();
            let sub = ((pen - whole) * 4.0) as u8;
            if !c.is_whitespace() && (whole as i32) < clip.right() {
                if let Some(g) = f.glyph(face, id, size, sub.min(3)) {
                    cv.mask(whole as i32 + g.left, y + g.top, g.w, g.h, &g.mask, color);
                }
            }
            pen += f.advance(font, size, c);
        }
        pen
    })
}

/// The text, cut with an ellipsis if it is wider than `max` pixels.
pub fn ellipsize(font: Font, size: f32, text: &str, max: f32) -> String {
    if measure(font, size, text) <= max {
        return text.to_string();
    }
    let dots = measure(font, size, "…");
    let mut w = 0.0;
    let mut out = String::new();
    for c in text.chars() {
        w += measure(font, size, c.encode_utf8(&mut [0; 4]));
        if w + dots > max {
            break;
        }
        out.push(c);
    }
    let mut out = out.trim_end().to_string();
    out.push('…');
    out
}

/// Break text into lines no wider than `max`, at spaces where possible.
pub fn wrap(font: Font, size: f32, text: &str, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut width = 0.0;
        for word in para.split_inclusive(' ') {
            let w = measure(font, size, word.trim_end());
            if width + w > max && !line.is_empty() {
                lines.push(std::mem::take(&mut line).trim_end().to_string());
                width = 0.0;
            }
            if w > max {
                // one very long word, such as a path
                for c in word.chars() {
                    let cw = measure(font, size, c.encode_utf8(&mut [0; 4]));
                    if width + cw > max && !line.is_empty() {
                        lines.push(std::mem::take(&mut line));
                        width = 0.0;
                    }
                    line.push(c);
                    width += cw;
                }
            } else {
                line.push_str(word);
                width += measure(font, size, word);
            }
        }
        lines.push(line.trim_end().to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_loses_nothing() {
        let t = "The quick brown fox jumps over the lazy dog, twice, and then again.";
        let lines = wrap(Font::Ui, 14.0, t, 120.0);
        assert!(lines.len() > 2);
        assert_eq!(lines.join(" "), t);
        for l in &lines {
            assert!(measure(Font::Ui, 14.0, l) <= 120.0, "{l}");
        }
        let long = wrap(Font::Ui, 14.0, &"x".repeat(200), 100.0);
        assert_eq!(long.concat().len(), 200);
        assert_eq!(wrap(Font::Ui, 14.0, "", 100.0), vec![""]);
    }

    #[test]
    fn ellipsis_fits() {
        let e = ellipsize(Font::Ui, 14.0, "a rather long file name.txt", 80.0);
        assert!(e.ends_with('…') && measure(Font::Ui, 14.0, &e) <= 80.0);
        assert_eq!(ellipsize(Font::Ui, 14.0, "ok", 80.0), "ok");
    }

    #[test]
    fn other_scripts_have_glyphs() {
        for c in "éßŁğПривітΩ".chars() {
            FONTS.with_borrow_mut(|f| assert_ne!(f.find(Font::Ui, c).1 .0, 0, "{c}"));
        }
    }
}
