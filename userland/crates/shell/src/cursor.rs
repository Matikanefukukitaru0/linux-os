//! The pointer's shapes, drawn rather than loaded.

use candor_ui::canvas::Canvas;
use candor_ui::ui::Cursor;
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub const SIZE: i32 = 32;

pub struct Shapes(Vec<(Cursor, Vec<u32>, (i32, i32))>);

fn lines(pts: &[&[(f32, f32)]], close: bool) -> Path {
    let mut b = PathBuilder::new();
    for l in pts {
        b.move_to(l[0].0, l[0].1);
        for p in &l[1..] {
            b.line_to(p.0, p.1);
        }
        if close {
            b.close();
        }
    }
    b.finish().unwrap()
}

fn ink(v: u8) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color_rgba8(v, v, v, 255);
    p
}

fn stroke(w: f32) -> Stroke {
    Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() }
}

fn pixels(pm: &Pixmap) -> Vec<u32> {
    pm.pixels()
        .iter()
        .map(|p| (p.alpha() as u32) << 24 | (p.red() as u32) << 16 | (p.green() as u32) << 8 | p.blue() as u32)
        .collect()
}

/// White body, dark edge: visible on anything.
fn solid(path: &Path) -> Vec<u32> {
    let mut pm = Pixmap::new(SIZE as u32, SIZE as u32).unwrap();
    pm.stroke_path(path, &ink(20), &stroke(2.6), Transform::identity(), None::<&Mask>);
    pm.fill_path(path, &ink(255), FillRule::Winding, Transform::identity(), None::<&Mask>);
    pixels(&pm)
}

/// A dark line drawing with a white edge.
fn wire(path: &Path) -> Vec<u32> {
    let mut pm = Pixmap::new(SIZE as u32, SIZE as u32).unwrap();
    pm.stroke_path(path, &ink(255), &stroke(4.2), Transform::identity(), None::<&Mask>);
    pm.stroke_path(path, &ink(20), &stroke(1.8), Transform::identity(), None::<&Mask>);
    pixels(&pm)
}

/// A two-headed arrow through the middle at an angle.
fn double(deg: f32) -> Path {
    let p = lines(&[&[(5.0, 16.0), (27.0, 16.0)], &[(10.0, 11.0), (5.0, 16.0), (10.0, 21.0)], &[(22.0, 11.0), (27.0, 16.0), (22.0, 21.0)]], false);
    p.transform(Transform::from_rotate_at(deg, 16.0, 16.0)).unwrap()
}

impl Shapes {
    pub fn new() -> Shapes {
        let arrow = lines(
            &[&[(3.0, 2.0), (3.0, 21.5), (7.9, 17.2), (11.2, 24.8), (14.8, 23.2), (11.5, 15.8), (18.0, 15.4)]],
            true,
        );
        let hand = lines(
            &[&[
                (10.0, 14.0), (10.0, 4.5), (11.5, 3.0), (13.0, 4.5), (13.0, 11.0), (14.5, 10.0), (16.0, 11.0), (17.5, 10.6),
                (19.0, 12.0), (20.5, 11.8), (22.0, 13.4), (22.0, 20.0), (19.5, 26.0), (11.5, 26.0), (8.0, 20.5), (5.6, 16.6), (7.4, 14.8), (10.0, 17.0),
            ]],
            true,
        );
        let beam = lines(&[&[(13.0, 6.0), (15.0, 7.0), (16.0, 8.0), (17.0, 7.0), (19.0, 6.0)], &[(16.0, 8.0), (16.0, 24.0)], &[(13.0, 26.0), (15.0, 25.0), (16.0, 24.0), (17.0, 25.0), (19.0, 26.0)]], false);
        let cross = lines(&[&[(16.0, 6.0), (16.0, 26.0)], &[(6.0, 16.0), (26.0, 16.0)]], false);
        let mut all = double(0.0);
        let up = double(90.0);
        let mut b = PathBuilder::new();
        b.push_path(&all);
        b.push_path(&up);
        all = b.finish().unwrap();
        let mid = (16, 16);
        Shapes(vec![
            (Cursor::Arrow, solid(&arrow), (3, 2)),
            (Cursor::Hand, solid(&hand), (11, 3)),
            (Cursor::Text, wire(&beam), mid),
            (Cursor::ResizeH, wire(&double(0.0)), mid),
            (Cursor::ResizeV, wire(&double(90.0)), mid),
            (Cursor::ResizeNwSe, wire(&double(45.0)), mid),
            (Cursor::ResizeNeSw, wire(&double(-45.0)), mid),
            (Cursor::Move, wire(&all), mid),
            (Cursor::Cross, wire(&cross), mid),
        ])
    }

    fn get(&self, c: Cursor) -> &(Cursor, Vec<u32>, (i32, i32)) {
        self.0.iter().find(|s| s.0 == c).unwrap_or(&self.0[0])
    }

    pub fn hotspot(&self, c: Cursor) -> (i32, i32) {
        self.get(c).2
    }

    pub fn draw(&self, cv: &mut Canvas, c: Cursor, x: i32, y: i32) {
        let (_, px, hot) = self.get(c);
        cv.blend(x - hot.0, y - hot.1, px, SIZE, SIZE);
    }
}
