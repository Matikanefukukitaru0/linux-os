//! Calculator. Shows the sum as well as the answer, and keeps past ones.

use candor_core::calc::{eval, show};
use candor_core::keys::Key;
use candor_ui::client::App;
use candor_ui::geom::rect;
use candor_ui::text::{measure, Font};
use candor_ui::ui::{id_of, Align, Kind, Ui};

pub struct Calculator {
    sum: String,
    past: Vec<(String, String)>,
    /// The sum shown is a finished one: a new number starts afresh.
    done: bool,
}

const KEYS: [[&str; 4]; 5] =
    [["C", "( )", "%", "÷"], ["7", "8", "9", "×"], ["4", "5", "6", "−"], ["1", "2", "3", "+"], ["0", ".", "Del", "="]];

impl Calculator {
    pub fn new(args: &[String]) -> Self {
        let mut c = Calculator { sum: args.join(" "), past: Vec::new(), done: false };
        if !c.sum.is_empty() {
            c.press("=");
        }
        c
    }

    fn press(&mut self, k: &str) {
        match k {
            "C" => self.sum.clear(),
            "Del" => drop(self.sum.pop()),
            "=" => {
                if let Some(v) = eval(&self.sum) {
                    let v = show(v);
                    self.past.push((std::mem::replace(&mut self.sum, v.clone()), v));
                    self.done = true;
                }
                return;
            }
            "( )" => {
                let open = self.sum.matches('(').count() > self.sum.matches(')').count();
                let after = self.sum.ends_with(|c: char| c.is_ascii_digit() || c == ')' || c == '%');
                self.sum.push(if open && after { ')' } else { '(' });
            }
            k => {
                if self.done && k.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                    self.sum.clear();
                }
                self.sum.push_str(k);
            }
        }
        self.done = false;
    }
}

impl App for Calculator {
    fn id(&self) -> &'static str {
        "calculator"
    }
    fn title(&self) -> String {
        "Calculator".into()
    }
    fn size(&self) -> (i32, i32) {
        (320, 480)
    }
    fn min_size(&self) -> (i32, i32) {
        (260, 380)
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        if let Some(k) = ui.key().cloned() {
            match k.key {
                Key::Enter => self.press("="),
                Key::Backspace => self.press("Del"),
                Key::Escape | Key::Delete => self.press("C"),
                Key::Char('c') if k.mods.only_ctrl() => {
                    let v = eval(&self.sum).map_or(self.sum.clone(), show);
                    ui.copy(v);
                }
                _ => match k.text.as_deref() {
                    Some("=") => self.press("="),
                    Some("*") => self.press("×"),
                    Some("/") => self.press("÷"),
                    Some("-") => self.press("−"),
                    Some(t) if "0123456789.,+%()^".contains(t) => self.press(t),
                    _ => {}
                },
            }
        }
        if let Some(candor_ui::ui::Ev::Paste(t)) = &ui.ev {
            let t: String = t.chars().filter(|c| "0123456789.,+-*/×÷−%()^ ".contains(*c)).collect();
            self.press(&t);
        }

        let mut r = ui.full().inset(12);
        let keys_h = (r.h * 62 / 100).max(230);
        let keys = r.cut_bottom(keys_h);
        r.cut_bottom(8);

        // the answer to come, while typing
        let live = (!self.done).then(|| eval(&self.sum)).flatten().map(show).filter(|v| *v != self.sum);
        let small = r.cut_bottom(24);
        if let Some(v) = live {
            ui.text(small, &format!("= {v}"), Font::Ui, 17.0, th.dim, Align::Right);
        }
        let line = r.cut_bottom(44);
        let shown = if self.sum.is_empty() { "0" } else { &self.sum };
        let mut size = 34.0;
        while size > 15.0 && measure(Font::Bold, size, shown) > line.w as f32 {
            size -= 1.0;
        }
        ui.text(line, shown, Font::Bold, size, th.text, Align::Right);
        let mut again = None;
        for (i, (sum, v)) in self.past.iter().enumerate().rev() {
            if r.h < 22 {
                break;
            }
            let l = r.cut_bottom(22);
            if ui.item(id_of(("past", i)), l, false).click {
                again = Some(v.clone());
            }
            ui.text(l.inset2(4, 0), &format!("{sum} = {v}"), Font::Ui, 13.0, th.dim, Align::Right);
        }
        if let Some(v) = again {
            self.press(&v);
        }

        let (cw, ch) = (keys.w / 4, keys.h / 5);
        for (y, row) in KEYS.iter().enumerate() {
            for (x, k) in row.iter().enumerate() {
                let c = rect(keys.x + x as i32 * cw, keys.y + y as i32 * ch, cw, ch).inset(3);
                let kind = if *k == "=" { Kind::Main } else { Kind::Normal };
                if ui.button(c, k, kind) {
                    self.press(k);
                }
            }
        }
    }
}
