//! Minesweeper. The first click is always safe.

use candor_ui::canvas::rgb;
use candor_ui::client::App;
use candor_ui::geom::rect;
use candor_ui::text::Font;
use candor_ui::ui::{id_of, Align, Button, Ev, Ui};
use std::time::{Duration, Instant};

const LEVELS: [(&str, i32, i32, usize); 3] = [("Easy", 9, 9, 10), ("Medium", 16, 16, 40), ("Hard", 24, 16, 80)];
const CELL: i32 = 30;

#[derive(Clone, Copy, Default)]
struct Cell {
    mine: bool,
    open: bool,
    flag: bool,
    near: u8,
}

pub struct Mines {
    level: usize,
    w: i32,
    h: i32,
    cells: Vec<Cell>,
    began: Option<Instant>,
    /// How long it took, and whether it was won.
    over: Option<(Duration, bool)>,
    seed: u64,
}

impl Mines {
    pub fn new() -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
        let mut m = Mines { level: 0, w: 0, h: 0, cells: vec![], began: None, over: None, seed };
        m.fresh();
        m
    }

    fn fresh(&mut self) {
        (_, self.w, self.h, _) = LEVELS[self.level];
        self.cells = vec![Cell::default(); (self.w * self.h) as usize];
        (self.began, self.over) = (None, None);
    }

    fn around(&self, i: usize) -> Vec<usize> {
        let (x, y) = (i as i32 % self.w, i as i32 / self.w);
        let mut v = vec![];
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (a, b) = (x + dx, y + dy);
                if (dx, dy) != (0, 0) && a >= 0 && b >= 0 && a < self.w && b < self.h {
                    v.push((b * self.w + a) as usize);
                }
            }
        }
        v
    }

    fn lay(&mut self, first: usize) {
        let mut free: Vec<usize> = (0..self.cells.len()).filter(|i| *i != first && !self.around(first).contains(i)).collect();
        for _ in 0..LEVELS[self.level].3 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            let i = free.swap_remove((self.seed % free.len() as u64) as usize);
            self.cells[i].mine = true;
        }
        for i in 0..self.cells.len() {
            self.cells[i].near = self.around(i).iter().filter(|j| self.cells[**j].mine).count() as u8;
        }
        self.began = Some(Instant::now());
    }

    fn open(&mut self, i: usize) {
        if self.began.is_none() {
            self.lay(i);
        }
        let mut todo = vec![i];
        // clicking a number whose flags are all placed opens the rest
        if self.cells[i].open {
            let a = self.around(i);
            if a.iter().filter(|j| self.cells[**j].flag).count() != self.cells[i].near as usize {
                return;
            }
            todo = a;
        }
        while let Some(i) = todo.pop() {
            let c = self.cells[i];
            if c.open || c.flag {
                continue;
            }
            self.cells[i].open = true;
            if c.mine {
                self.over = Some((self.began.unwrap().elapsed(), false));
                return;
            }
            if c.near == 0 {
                todo.extend(self.around(i));
            }
        }
        if self.cells.iter().all(|c| c.open != c.mine) {
            self.over = Some((self.began.unwrap().elapsed(), true));
        }
    }
}

impl App for Mines {
    fn id(&self) -> &'static str {
        "mines"
    }
    fn title(&self) -> String {
        "Minesweeper".into()
    }
    fn size(&self) -> (i32, i32) {
        (24 * CELL + 32, 16 * CELL + 120)
    }
    fn min_size(&self) -> (i32, i32) {
        (400, 400)
    }
    fn wait(&self) -> Option<Duration> {
        (self.began.is_some() && self.over.is_none()).then(|| Duration::from_secs(1))
    }
    fn tick(&mut self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset(16);
        let mut top = r.cut_top(40);
        let mut l = self.level;
        if ui.choice(top.cut_left(240), &["Easy", "Medium", "Hard"], &mut l) {
            self.level = l;
            self.fresh();
        }
        let left = LEVELS[self.level].3 as i64 - self.cells.iter().filter(|c| c.flag).count() as i64;
        let time = self.over.map(|o| o.0).or(self.began.map(|b| b.elapsed())).unwrap_or_default().as_secs();
        let b = top.cut_right(40);
        if ui.icon_button(b, "rotate-ccw", "New game", true) {
            self.fresh();
        }
        let t = top.cut_right(70);
        ui.text(t, &format!("{}:{:02}", time / 60, time % 60), Font::Mono, 16.0, th.text, Align::Center);
        let i = top.cut_right(26);
        let n = top.cut_right(40);
        ui.icon(i, "flag", 18, th.trouble);
        ui.text(n, &left.to_string(), Font::Mono, 16.0, th.text, Align::Right);

        let foot = r.cut_bottom(34);
        let word = match self.over {
            Some((t, true)) => format!("Cleared in {}. Well done!", candor_core::words::duration(t.as_secs_f64())),
            Some((_, false)) => "That was a mine. Try again?".into(),
            None if self.began.is_none() => "Left click opens, right click puts a flag. The first click is safe.".into(),
            None => String::new(),
        };
        ui.text(foot, &word, Font::Ui, 14.0, th.dim, Align::Center);
        let cell = CELL.min(r.w / self.w).min(r.h / self.h);
        let b = r.centered(self.w * cell, self.h * cell);
        const NEAR: [u32; 9] = [0, 0x2C57C9, 0x1B7F4F, 0xC2452D, 0x6A3FB0, 0x9A6100, 0x12808A, 0x303A48, 0x6B7A90];
        for i in 0..self.cells.len() {
            let c = self.cells[i];
            let q = rect(b.x + i as i32 % self.w * cell, b.y + i as i32 / self.w * cell, cell, cell).inset(1);
            let h = ui.hit(id_of(("cell", i)), q);
            if self.over.is_none() {
                if h.click {
                    self.open(i);
                } else if h.right && matches!(ui.ev, Some(Ev::Down { button: Button::Right, .. })) && !c.open {
                    self.cells[i].flag = !c.flag;
                }
            }
            let lost = matches!(self.over, Some((_, false)));
            if c.open {
                ui.cv.round_rect(q, 3, if c.mine { th.trouble } else { th.card });
                if c.near > 0 && !c.mine {
                    let mut col = rgb(NEAR[c.near as usize]);
                    if th.dark {
                        col = candor_ui::canvas::mix(col, rgb(0xffffff), 0.45);
                    }
                    ui.text(q, &c.near.to_string(), Font::Bold, 16.0, col, Align::Center);
                }
            } else {
                let shut = candor_ui::canvas::mix(th.line, th.accent, if h.hover && self.over.is_none() { 0.35 } else { 0.12 });
                ui.cv.round_rect(q, 3, shut);
            }
            if c.flag && !c.open {
                ui.icon(q, if lost && !c.mine { "x" } else { "flag" }, 16, th.trouble);
            } else if c.mine && lost {
                ui.icon(q, "bomb", 17, if c.open { th.on_accent } else { th.text });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_click_is_safe_and_games_end() {
        for seed in 1..200u64 {
            let mut m = Mines::new();
            m.seed = seed * 7919;
            m.level = seed as usize % 3;
            m.fresh();
            let first = seed as usize % m.cells.len();
            m.open(first);
            assert!(m.cells[first].open && m.cells[first].near == 0);
            assert_eq!(m.cells.iter().filter(|c| c.mine).count(), LEVELS[m.level].3);
            for i in 0..m.cells.len() {
                if !m.cells[i].mine {
                    m.open(i);
                }
            }
            assert!(matches!(m.over, Some((_, true))));
        }
    }
}
