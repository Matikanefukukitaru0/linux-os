//! Integer rectangles, and cutting them up. All layout in Candor is done by
//! slicing pieces off a rectangle.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let w = self.right().min(o.right()) - x;
        let h = self.bottom().min(o.bottom()) - y;
        rect(x, y, w.max(0), h.max(0))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        rect(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
    pub fn covers(&self, o: &Rect) -> bool {
        o.is_empty() || (o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom())
    }
    pub fn translate(&self, dx: i32, dy: i32) -> Rect {
        rect(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn inset(&self, d: i32) -> Rect {
        self.inset2(d, d)
    }
    pub fn inset2(&self, dx: i32, dy: i32) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2 * dx).max(0), (self.h - 2 * dy).max(0))
    }
    /// A `w` by `h` rectangle in the middle of this one.
    pub fn centered(&self, w: i32, h: i32) -> Rect {
        rect(self.x + (self.w - w) / 2, self.y + (self.h - h) / 2, w, h)
    }

    pub fn cut_top(&mut self, h: i32) -> Rect {
        let h = h.min(self.h);
        let r = rect(self.x, self.y, self.w, h);
        self.y += h;
        self.h -= h;
        r
    }
    pub fn cut_bottom(&mut self, h: i32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        rect(self.x, self.y + self.h, self.w, h)
    }
    pub fn cut_left(&mut self, w: i32) -> Rect {
        let w = w.min(self.w);
        let r = rect(self.x, self.y, w, self.h);
        self.x += w;
        self.w -= w;
        r
    }
    pub fn cut_right(&mut self, w: i32) -> Rect {
        let w = w.min(self.w);
        self.w -= w;
        rect(self.x + self.w, self.y, w, self.h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutting_covers_the_whole() {
        let mut r = rect(10, 10, 100, 50);
        let top = r.cut_top(20);
        let left = r.cut_left(30);
        assert_eq!(top, rect(10, 10, 100, 20));
        assert_eq!(left, rect(10, 30, 30, 30));
        assert_eq!(r, rect(40, 30, 70, 30));
        assert_eq!(r.cut_right(500), rect(40, 30, 70, 30));
        assert!(r.is_empty());
    }

    #[test]
    fn intersections() {
        let a = rect(0, 0, 10, 10);
        assert!(a.intersect(&rect(20, 20, 5, 5)).is_empty());
        assert_eq!(a.intersect(&rect(5, 5, 10, 10)), rect(5, 5, 5, 5));
        assert_eq!(a.union(&rect(5, 5, 10, 10)), rect(0, 0, 15, 15));
        assert!(a.covers(&rect(2, 2, 3, 3)));
    }
}
