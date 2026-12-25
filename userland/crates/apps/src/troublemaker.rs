//! Misbehaves on purpose, so that anyone can see what Candor does about it.

use candor_ui::client::App;
use candor_ui::text::Font;
use candor_ui::ui::{Align, Kind, Ui};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

pub struct Troublemaker {
    busy: Option<Arc<AtomicBool>>,
    eating: bool,
    eaten: Arc<AtomicU64>,
}

impl Troublemaker {
    pub fn new(args: &[String]) -> Self {
        let mut t = Troublemaker { busy: None, eating: false, eaten: Arc::default() };
        // for tests: start with one of the tricks
        match args.first().map(String::as_str) {
            Some("cpu") => t.work(),
            Some("memory") => t.eat(args.get(1).and_then(|n| n.parse::<u64>().ok()).map_or(u64::MAX, |mb| mb << 20)),
            _ => {}
        }
        t
    }

    fn work(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()) {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut x = 1u64;
                while !stop.load(Relaxed) {
                    x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
                }
            });
        }
        self.busy = Some(stop);
    }

    fn eat(&mut self, most: u64) {
        self.eating = true;
        let eaten = self.eaten.clone();
        std::thread::spawn(move || {
            let mut all: Vec<Vec<u64>> = Vec::new();
            let mut x = 88_172_645_463_325_252u64;
            loop {
                // like real data: half of it can be squeezed, half cannot
                let mut v = vec![0u64; 1 << 20];
                for (i, w) in v.iter_mut().enumerate() {
                    if i % 512 < 256 {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        *w = x;
                    } else {
                        *w = 7;
                    }
                }
                all.push(v);
                eaten.store((all.len() as u64) << 23, Relaxed);
                while (all.len() as u64) << 23 >= most {
                    std::thread::sleep(Duration::from_secs(3600));
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        });
    }
}

impl App for Troublemaker {
    fn id(&self) -> &'static str {
        "troublemaker"
    }
    fn title(&self) -> String {
        "Troublemaker".into()
    }
    fn size(&self) -> (i32, i32) {
        (560, 560)
    }
    fn min_size(&self) -> (i32, i32) {
        (480, 520)
    }
    fn wait(&self) -> Option<Duration> {
        self.eating.then(|| Duration::from_millis(300))
    }
    fn tick(&mut self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset(20);
        ui.para(r, "Every PC gets apps that misbehave. Press a button, then watch the bottom right of the screen.", 14.5, th.text);
        r.cut_top(52);
        let eaten = self.eaten.load(Relaxed);
        let rows = [
            ("cpu", "Hog the processor", "Work flat out on every core, for nothing.", if self.busy.is_some() { "Stop" } else { "Start" }),
            ("memory-stick", "Eat all memory", if self.eating { "Eating…" } else { "Take more and more until there is none left." }, "Start"),
            ("rotate-cw", "Go round in circles", "Stop answering, like an app with a mistake in it.", "Start"),
            ("moon", "Wait for ever", "Stop answering, waiting for something that never comes.", "Start"),
            ("heart-crack", "Crash", "Use memory that does not belong to it.", "Crash"),
        ];
        for (i, (ic, name, about, word)) in rows.iter().enumerate() {
            let mut c = r.cut_top(80);
            r.cut_top(8);
            ui.card(c);
            c = c.inset2(16, 14);
            let b = c.cut_right(90);
            let k = c.cut_left(36);
            ui.icon(k, ic, 26, th.trouble);
            c.cut_left(14);
            ui.text(c.cut_top(24), name, Font::Bold, 15.0, th.text, Align::Left);
            let about = if i == 1 && eaten > 0 { format!("{} so far", candor_core::words::size(eaten)) } else { about.to_string() };
            ui.dim(c.cut_top(24), &about);
            let on = i != 1 || !self.eating;
            if ui.button_with(b.centered(90, 34), None, word, Kind::Normal, on) {
                match i {
                    0 => match self.busy.take() {
                        Some(s) => s.store(true, Relaxed),
                        None => self.work(),
                    },
                    1 => self.eat(u64::MAX),
                    2 => loop {
                        std::hint::black_box(0);
                    },
                    3 => loop {
                        std::thread::sleep(Duration::from_secs(3600));
                    },
                    _ => unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>().wrapping_add(8), 1) },
                }
            }
        }
    }
}
