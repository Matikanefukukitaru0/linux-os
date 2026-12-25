//! The diary: what happened, in words, kept on disk. And the last little
//! while in spans, for the strip in the "Why?" panel.

use candor_core::proto::{Entry, Span};
use candor_core::why::{Finding, Level};
use candor_core::words;
use std::collections::VecDeque;
use std::io::Write;

const KEEP: usize = 400;
/// How long the strip goes back, seconds.
const SPANS: i64 = 15 * 60;

pub struct Diary {
    path: String,
    pub entries: VecDeque<Entry>,
    pub spans: VecDeque<Span>,
    told: usize,
    /// The slow spell going on: when it began, its key, and the worst of it.
    spell: Option<(i64, String, Finding)>,
}

impl Diary {
    pub fn open(path: &str) -> Diary {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut entries: VecDeque<Entry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        // Rewrite it now and then, so that it stays small.
        if entries.len() > KEEP {
            entries.drain(..entries.len() - KEEP / 2);
            let all: String = entries.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
            let _ = candor_core::settings::write_atomically(path.as_ref(), all.as_bytes());
        }
        let told = entries.len();
        Diary { path: path.into(), entries, spans: VecDeque::new(), told, spell: None }
    }

    pub fn add(&mut self, e: Entry) {
        if let Ok(mut l) = serde_json::to_vec(&e) {
            l.push(b'\n');
            if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(&self.path) {
                let _ = f.write_all(&l);
                // it matters most when the power goes a moment later
                let _ = f.sync_data();
            }
        }
        self.entries.push_back(e);
        if self.entries.len() > KEEP {
            self.entries.pop_front();
            self.told = self.told.saturating_sub(1);
        }
    }

    pub fn seen(&mut self) {
        self.told = self.entries.len();
    }

    /// Entries for the screen from before the desktop was there.
    pub fn unseen(&mut self) -> Vec<Entry> {
        let v = self.entries.iter().skip(self.told).filter(|e| e.show).cloned().collect();
        self.told = self.entries.len();
        v
    }

    /// How things are right now. Returns an entry when a slow spell has ended
    /// that lasted long enough to be remembered.
    pub fn moment(&mut self, now: i64, top: Option<&Finding>) -> Option<Entry> {
        let (level, title, text) = top.map_or((Level::Good, "All good".to_string(), String::new()), |f| (f.level, f.title.clone(), f.text.clone()));
        match self.spans.back_mut() {
            // a clock that was set back starts a new strip
            Some(s) if s.title == title && now >= s.to && now - s.to < 5 => {
                s.to = now;
                s.text = text;
            }
            Some(s) if now < s.to => self.spans.clear(),
            _ => self.spans.push_back(Span { from: now, to: now, level, title, text }),
        }
        while self.spans.front().is_some_and(|s| s.to < now - SPANS) {
            self.spans.pop_front();
        }

        let key = top.map(|f| f.key.clone());
        if self.spell.as_ref().map(|s| &s.1) == key.as_ref() {
            return None;
        }
        let over = self.spell.take();
        self.spell = top.map(|f| (now, f.key.clone(), f.clone()));
        let (from, key, f) = over?;
        // these write their own entries
        if now - from < 10 || key.starts_with("held") {
            return None;
        }
        Some(Entry {
            time: from,
            level: f.level,
            title: f.title,
            text: format!("It lasted {}. {}", words::duration((now - from) as f64), f.facts.join(". ") + "."),
            fix: None,
            show: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(key: &str) -> Finding {
        Finding { key: key.into(), level: Level::Busy, short: key.into(), title: key.into(), text: "".into(), facts: vec!["Fact".into()], fixes: vec![] }
    }

    #[test]
    fn spells_become_entries_and_spans_join_up() {
        let path = std::env::temp_dir().join(format!("candor-diary-{}", std::process::id()));
        let path = path.to_str().unwrap();
        let mut d = Diary::open(path);
        for t in 0..20 {
            assert!(d.moment(t, Some(&finding("disk"))).is_none());
        }
        let e = d.moment(20, None).expect("an entry");
        assert_eq!(e.time, 0);
        assert!(e.text.contains("20"), "{}", e.text);
        // too short to mention
        d.moment(21, Some(&finding("cpu:x")));
        assert!(d.moment(24, None).is_none());
        assert_eq!(d.spans.len(), 4);
        d.add(e.clone());
        assert_eq!(Diary::open(path).entries.back(), Some(&e));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn only_what_the_desktop_missed_is_repeated() {
        let mut d = Diary::open("/nonexistent/diary");
        let e = Entry { time: 1, level: Level::Good, title: "A".into(), text: "".into(), fix: None, show: true };
        d.add(e.clone());
        d.add(Entry { show: false, ..e.clone() });
        assert_eq!(d.unseen(), vec![e]);
        assert!(d.unseen().is_empty());
    }
}
