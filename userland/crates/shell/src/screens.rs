//! Several screens: which are used and how they lie next to one another, what
//! happens to windows when one comes or goes, and the panel to change it.

use crate::desk::{Desktop, Place};
use crate::out::{Found, Output};
use crate::panels::{Do, PanelId};
use candor_core::proto::{Entry, ToSteward};
use candor_core::screens::{How, Memory, Mode, Screen, Side};
use candor_core::why::Level;
use candor_ui::canvas::scale;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::theme::bar;
use candor_ui::ui::{id_of, Align, Kind, Ui};
use std::time::{Duration, Instant};

/// How long somebody has to say that a new size can be read.
const TRIAL: Duration = Duration::from_secs(15);
/// How far the mouse is pushed against an edge before that means something.
const PUSH: f32 = 260.0;

/// A screen with a part of the desktop of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub id: String,
    pub r: Rect,
    /// Pictures in a thousand seconds.
    pub mhz: u32,
}

/// A screen that is to be on.
#[derive(Clone, Debug, PartialEq)]
struct Pick {
    /// Which one of those that were found.
    at: usize,
    mode: Mode,
    same: bool,
    side: Side,
}

/// Which screens are on. The first is the main one.
fn choose(found: &[Found], m: &Memory, lid: bool) -> Vec<Pick> {
    // nobody looks at a screen in a closed laptop
    let shut = |f: &Found| lid && f.built_in && found.iter().any(|f| !f.built_in);
    let there: Vec<usize> = (0..found.len()).filter(|i| !shut(&found[*i])).collect();
    let on: Vec<usize> = there.iter().copied().filter(|i| m.of(&found[*i].id).how != How::Off).collect();
    // never all of them off
    let on = if on.is_empty() { there.first().map(|i| vec![*i]).unwrap_or_default() } else { on };
    let named = on.iter().find(|i| Some(&found[**i].id) == m.main.as_ref());
    let Some(main) = named.or(on.iter().find(|i| found[**i].built_in)).or(on.first()).copied() else { return vec![] };
    let mode = |i: usize| m.of(&found[i].id).mode.filter(|k| found[i].modes.contains(k)).unwrap_or(found[i].own);
    let first = Pick { at: main, mode: mode(main), same: false, side: Side::Right };
    let mut v = vec![first.clone()];
    for i in on.into_iter().filter(|i| *i != main) {
        let k = m.of(&found[i].id);
        let same = k.how == How::Same;
        // without any stretching, if it can
        let alike = found[i].modes.iter().find(|o| same && (o.w, o.h) == (first.mode.w, first.mode.h));
        v.push(Pick { at: i, mode: alike.copied().unwrap_or(mode(i)), same, side: k.side.unwrap_or(Side::Right) });
    }
    v
}

/// Two of the same kind are common on desks, and need names of their own.
fn number(found: &mut [Found]) {
    let all: Vec<(String, String)> = found.iter().map(|f| (f.name.clone(), f.id.clone())).collect();
    for f in found {
        // by who they are, so that it does not depend on who was plugged in first
        let mut same: Vec<&String> = all.iter().filter(|a| a.0 == f.name).map(|a| &a.1).collect();
        same.sort();
        if same.len() > 1 {
            f.name = format!("{} {}", f.name, same.iter().position(|i| **i == f.id).unwrap() + 1);
        }
    }
}

/// Where each lies on the desktop, which begins at 0, 0. The first is the main one.
fn arrange(sizes: &[(i32, i32, Side)]) -> Vec<Rect> {
    let Some(&(w, h, _)) = sizes.first() else { return vec![] };
    let mut all = rect(0, 0, w, h);
    let mut v = vec![all];
    for &(sw, sh, side) in &sizes[1..] {
        // beside the middle of the main one, or people would lose the mouse
        let r = match side {
            Side::Left => rect(all.x - sw, (h - sh) / 2, sw, sh),
            Side::Right => rect(all.right(), (h - sh) / 2, sw, sh),
            Side::Above => rect((w - sw) / 2, all.y - sh, sw, sh),
            Side::Below => rect((w - sw) / 2, all.bottom(), sw, sh),
        };
        all = all.union(&r);
        v.push(r);
    }
    v.iter().map(|r| r.translate(-all.x, -all.y)).collect()
}

/// Where the pointer ends up on its way from one place to another. It never
/// gets stuck in a corner that the next screen does not reach.
fn land(screens: &[Spot], from: (f32, f32), to: (f32, f32)) -> (f32, f32) {
    let on = |p: (f32, f32)| screens.iter().position(|s| s.r.contains(p.0.floor() as i32, p.1.floor() as i32));
    if on(to).is_some() {
        return to;
    }
    let into = |r: &Rect| (to.0.clamp(r.x as f32, r.right() as f32 - 1.0), to.1.clamp(r.y as f32, r.bottom() as f32 - 1.0));
    let Some(here) = on(from).map(|i| screens[i].r) else {
        // from nowhere: to whatever is nearest
        let far = |r: &Rect| {
            let p = into(r);
            (p.0 - to.0).hypot(p.1 - to.1)
        };
        return screens.iter().map(|s| s.r).min_by(|a, b| far(a).total_cmp(&far(b))).map_or(from, |r| into(&r));
    };
    let next = |ok: &dyn Fn(&Rect) -> bool| screens.iter().map(|s| s.r).find(|r| ok(r));
    let beside = if to.0 < here.x as f32 {
        next(&|r| r.right() == here.x)
    } else if to.0 >= here.right() as f32 {
        next(&|r| r.x == here.right())
    } else {
        None
    };
    let over = if to.1 < here.y as f32 {
        next(&|r| r.bottom() == here.y)
    } else if to.1 >= here.bottom() as f32 {
        next(&|r| r.y == here.bottom())
    } else {
        None
    };
    into(&beside.or(over).unwrap_or(here))
}

/// Something about a screen that is good to know.
fn remark(f: &Found, now: Option<Mode>) -> Option<String> {
    let now = now?;
    let Some(best) = f.best else {
        return (!f.built_in).then(|| "It does not say what it can show, so this is a guess. Old cables, adapters and switches often keep that to themselves.".into());
    };
    // the cable, the port or the graphics card cannot carry it
    let most = f.modes.iter().filter(|m| (m.w, m.h) == (best.w, best.h)).map(|m| m.hz()).max();
    if most.is_none() && best.w * best.h > f.own.w * f.own.h {
        return Some(format!("It could show {}, but not over this connection. Try another cable or another socket: {} is all that gets through this one.", best.size(), f.own.size()));
    }
    if (now.w, now.h) == (best.w, best.h) && most.is_some_and(|m| m + 1 < best.hz()) {
        return Some(format!("It could show {} pictures a second, but not over this connection. Try another cable or another socket.", best.hz()));
    }
    if now.w * now.h < best.w * best.h {
        return Some(format!("It is made for {}. Everything looks less sharp in another size.", best.size()));
    }
    let more = f.modes.iter().filter(|m| (m.w, m.h) == (now.w, now.h)).map(|m| m.hz()).max()?;
    (more > now.hz() + 5).then(|| format!("It can show up to {more} pictures a second. That looks smoother, and is more work for the PC."))
}

/// What can be asked for in the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    How(String, How),
    /// Only this one stays on.
    Only(String),
    Side(String, Side),
    Main(String),
    Mode(String, Mode),
    /// The new size can be read, or not.
    Keep(bool),
}

/// What the desktop knows about its screens.
#[derive(Default)]
pub struct Screens {
    pub found: Vec<Found>,
    pub memory: Memory,
    /// As told to the others, the main one first.
    pub now: Vec<Screen>,
    /// The laptop is closed.
    pub lid: bool,
    /// Something was chosen, and has to be done.
    pub changed: bool,
    /// Something may have been plugged in, and since when.
    pub plugged: Option<Instant>,
    /// A new size, the one before, and until when that returns by itself.
    pub trial: Option<(String, Option<Mode>, Instant)>,
    /// How far the mouse was pushed against an edge, and when last.
    pub push: Option<(Side, f32, Instant)>,
    pub were_several: bool,
}

impl Screens {
    pub fn several(&self) -> bool {
        self.found.len() > 1
    }

    /// One beside the main one of which nobody has said where it stands.
    fn unsure(&self) -> Option<&Screen> {
        self.now.iter().find(|s| !s.main && s.mode.is_some() && s.how == How::Beside && self.memory.of(&s.id).side.is_none())
    }
}

impl Desktop {
    /// Look what is connected, switch on what is to be on, and move everything
    /// to where it belongs now.
    pub fn use_screens(&mut self, out: &mut dyn Output, look: bool) {
        if look {
            let outside = |l: &[Found]| l.iter().any(|f| !f.built_in);
            let before = std::mem::replace(&mut self.scr.found, out.look());
            if self.scr.lid && outside(&before) && !outside(&self.scr.found) {
                // closed, and pulled off the desk: it is on its way into a bag
                self.sleep();
            }
            number(&mut self.scr.found);
        }
        self.scr.changed = false;
        let found = self.scr.found.clone();
        // one more does not take the taskbar away from where it is
        let first = self.screens.first().map(|s| s.id.clone()).filter(|id| found.iter().any(|f| f.id == *id));
        if self.scr.memory.main.is_none() {
            self.scr.memory.main = first;
        }
        let mut picks = choose(&found, &self.scr.memory, self.scr.lid);
        if picks.is_empty() {
            // The only screen has gone, or was switched off at its button. Nothing
            // moves, so that all is as it was when it is back.
            return self.report(&[], &[]);
        }
        let want: Vec<(String, Mode)> = picks.iter().map(|p| (found[p.at].id.clone(), p.mode)).collect();
        let done = out.light(&want);
        let dark: Vec<(usize, String)> = picks.iter().zip(&done).filter_map(|(p, d)| Some((p.at, d.as_ref().err()?.clone()))).collect();
        for (p, d) in picks.iter_mut().zip(&done) {
            p.mode = d.clone().unwrap_or(p.mode);
        }
        picks.retain(|p| !dark.iter().any(|d| d.0 == p.at));
        let Some(first) = picks.first_mut() else { return self.report(&[], &dark) };
        first.same = false;
        let own: Vec<&Pick> = picks.iter().filter(|p| !p.same).collect();
        let places = arrange(&own.iter().map(|p| (p.mode.w, p.mode.h, p.side)).collect::<Vec<_>>());
        let spots: Vec<Spot> = own.iter().zip(&places).map(|(p, r)| Spot { id: found[p.at].id.clone(), r: *r, mhz: p.mode.mhz }).collect();
        let what: Vec<(String, Rect)> = picks
            .iter()
            .map(|p| {
                let id = &found[p.at].id;
                (id.clone(), spots.iter().find(|s| s.id == *id).unwrap_or(&spots[0]).r)
            })
            .collect();
        out.show(&what);
        self.move_in(spots);
        self.report(&picks, &dark);
    }

    /// Tell everybody how it is now, and say what is new.
    fn report(&mut self, picks: &[Pick], dark: &[(usize, String)]) {
        let s = &mut self.scr;
        let was = std::mem::take(&mut s.now);
        for (i, f) in s.found.iter().enumerate() {
            let p = picks.iter().position(|p| p.at == i);
            let mode = p.map(|p| picks[p].mode);
            let mut remark = remark(f, mode);
            if let Some((_, why)) = dark.iter().find(|d| d.0 == i) {
                remark = Some(why.clone());
            } else if mode.is_none() && s.lid && f.built_in {
                remark = Some("It is off because the laptop is closed.".into());
            }
            let at = self.screens.iter().find(|s| s.id == f.id).map_or((0, 0), |s| (s.r.x, s.r.y));
            let how = if mode.is_none() { How::Off } else if p.is_some_and(|p| picks[p].same) { How::Same } else { How::Beside };
            s.now.push(Screen { id: f.id.clone(), name: f.name.clone(), port: f.port.clone(), built_in: f.built_in, main: p == Some(0), how, mode, at, remark });
        }
        s.now.sort_by_key(|n| !n.main);
        if was != s.now {
            let m = ToSteward::Screens(s.now.clone());
            self.tell(m);
        }
        let several = self.scr.several();
        let before = std::mem::replace(&mut self.scr.were_several, several);
        // the first time that somebody plugs one in: ask how it is meant
        let ids: Vec<String> = self.scr.found.iter().map(|f| f.id.clone()).collect();
        let strange = ids.iter().any(|id| !self.scr.memory.known.contains_key(id));
        if several && strange && !picks.is_empty() {
            // next time they may come in another order
            let first = self.scr.now[0].id.clone();
            self.scr.memory.main.get_or_insert(first);
            ids.iter().for_each(|id| self.scr.memory.change(id, |_| {}));
            self.scr.memory.save();
            self.open_panel(PanelId::Screens, true);
            self.data.arrange.asked = false;
        } else if before && !several && self.panels[&PanelId::Screens].open {
            self.open_panel(PanelId::Screens, false);
        }
        self.panel_changed(PanelId::Bar);
        self.panel_changed(PanelId::Screens);
    }

    /// The desktop has another shape now. Whatever is on it moves along with
    /// its screen, or to the main one until its own is back.
    pub fn move_in(&mut self, spots: Vec<Spot>) {
        if spots == self.screens {
            return self.hurt_all();
        }
        let old = std::mem::replace(&mut self.screens, spots);
        let all = self.screens.iter().fold(rect(0, 0, 0, 0), |a, s| a.union(&s.r));
        (self.w, self.h) = (all.w, all.h);
        self.let_go();
        self.dismiss_popups();
        let at = (self.px as i32, self.py as i32);
        let (mut left, mut back) = (vec![], 0);
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            let id = w.id;
            let from = nearest(&old, &w.frame());
            let from = &old[from];
            let home = w.home.as_ref().filter(|h| self.screens.iter().any(|s| s.id == h.0)).cloned();
            let (now, r, place) = if let Some((s, r, p)) = home {
                // where it was before that screen went
                back += 1;
                self.wins[i].home = None;
                (self.screens.iter().position(|n| n.id == s).unwrap(), r, p)
            } else {
                let r = if w.place == Place::Normal { w.r } else { w.back_to }.translate(-from.r.x, -from.r.y);
                let place = w.place;
                match self.screens.iter().position(|s| s.id == from.id) {
                    Some(n) if (self.screens[n].r, n == 0) == (from.r, from.id == old[0].id) => continue,
                    Some(n) => (n, r, place),
                    None => {
                        if w.mapped {
                            left.push(from.id.clone());
                        }
                        self.wins[i].home.get_or_insert((from.id.clone(), r, place));
                        (0, r, place)
                    }
                }
            };
            self.put_on(id, now, r, place);
        }
        // the pointer stays with its screen, too
        let on = old.iter().find(|s| s.r.contains(at.0, at.1)).and_then(|s| Some((s.r, self.screens.iter().find(|n| n.id == s.id)?.r)));
        let to = match on {
            Some((o, n)) => ((at.0 - o.x).min(n.w - 1) + n.x, (at.1 - o.y).min(n.h - 1) + n.y),
            None => (self.main().x + self.main().w / 2, self.main().y + self.main().h / 2),
        };
        self.jump(to.0 as f32, to.1 as f32);
        self.tell_outputs();
        for id in PanelId::TOP_DOWN {
            if self.panels[&id].open {
                self.open_panel(id, true);
            }
        }
        self.hurt_all();
        self.repoint();
        self.tell_focus();
        // whoever switched it off knows that already
        left.retain(|l| !self.scr.found.iter().any(|f| f.id == *l));
        if let Some(gone) = left.first() {
            let name = self.scr.now.iter().find(|s| s.id == *gone).map_or("The other screen".to_string(), |s| s.name.clone());
            let n = left.iter().filter(|l| *l == gone).count();
            let what = if n == 1 { "The window from there is here now. It returns when the screen does.".into() } else { format!("The {n} windows from there are here now. They return when the screen does.") };
            self.toast(Entry { time: 0, level: Level::Good, title: format!("{name} is off"), text: what, fix: None, show: true });
        } else if back > 0 {
            self.data.toasts.retain(|t| !t.0.text.contains("when the screen does"));
            self.show_toasts();
        }
    }

    // ---- where is what ----

    /// The screen with the taskbar.
    pub fn main(&self) -> Rect {
        self.screens[0].r
    }

    /// The screen at this place, or else the nearest one.
    pub fn screen_at(&self, x: i32, y: i32) -> usize {
        nearest(&self.screens, &rect(x, y, 1, 1))
    }

    /// The screen that shows most of this.
    pub fn screen_of(&self, r: &Rect) -> usize {
        nearest(&self.screens, r)
    }

    /// Where the pointer is, and with it most likely the eyes.
    pub fn here(&self) -> usize {
        self.screen_at(self.px as i32, self.py as i32)
    }

    pub fn land(&self, to: (f32, f32)) -> (f32, f32) {
        land(&self.screens, (self.px, self.py), to)
    }

    /// Pushing the mouse towards a new screen says where it stands. True if
    /// that was so just now.
    pub fn shove(&mut self, to: (f32, f32)) -> bool {
        let Some(id) = self.scr.unsure().map(|s| s.id.clone()) else { return false };
        let m = self.main();
        let (x, y) = (self.px as i32, self.py as i32);
        if !m.contains(x, y) || !self.idle() {
            return false;
        }
        let over = |d: f32| d.max(0.0);
        let far = [over(m.x as f32 - to.0), over(to.0 - m.right() as f32), over(m.y as f32 - to.1), over(to.1 - m.bottom() as f32)];
        let (i, by) = far.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        // people throw the mouse into corners all the time
        let along = if i < 2 { (y - m.y).min(m.bottom() - y) } else { (x - m.x).min(m.right() - x) };
        if by <= 0.0 || along < 70 {
            return false;
        }
        let side = Side::ALL[i];
        let so_far = self.scr.push.filter(|p| p.0 == side && p.2.elapsed() < Duration::from_millis(500)).map_or(0.0, |p| p.1);
        self.scr.push = Some((side, so_far + by, Instant::now()));
        if so_far + by < PUSH || self.screens.iter().any(|s| s.id == id && touches(&m, &s.r) == Some(side)) {
            return false;
        }
        self.scr.push = None;
        self.wish(Wish::Side(id.clone(), side));
        self.scr.memory.save();
        self.data.arrange.enter = Some(id);
        true
    }

    /// After a push the pointer goes on where it was heading.
    pub fn step_over(&mut self) {
        let Some(id) = self.data.arrange.enter.take() else { return };
        let Some(r) = self.screens.iter().find(|s| s.id == id).map(|s| s.r) else { return };
        let m = self.main();
        let to = match touches(&m, &r) {
            Some(Side::Left) => (r.right() as f32 - 3.0, self.py),
            Some(Side::Right) => (r.x as f32 + 2.0, self.py),
            Some(Side::Above) => (self.px, r.bottom() as f32 - 3.0),
            Some(Side::Below) => (self.px, r.y as f32 + 2.0),
            None => return,
        };
        self.jump(to.0.clamp(r.x as f32, r.right() as f32 - 1.0), to.1.clamp(r.y as f32, r.bottom() as f32 - 1.0));
        self.repoint();
    }

    pub fn wish(&mut self, w: Wish) {
        let s = &mut self.scr;
        match w {
            Wish::How(id, how) => {
                s.memory.change(&id, |k| k.how = how);
                if how != How::Off {
                    // it is no use next to one that is off
                    if let Some(m) = s.memory.main.clone().filter(|m| *m != id) {
                        s.memory.change(&m, |k| k.how = How::Beside);
                    }
                }
            }
            Wish::Only(id) => {
                for f in &s.found {
                    s.memory.change(&f.id, |k| k.how = if f.id == id { How::Beside } else { How::Off });
                }
            }
            Wish::Side(id, side) => s.memory.change(&id, |k| k.side = Some(side)),
            Wish::Main(id) => {
                if let Some(old) = s.now.iter().find(|n| n.main).map(|n| n.id.clone()).filter(|o| *o != id) {
                    // seen from the other one, it stands on the other side
                    let side = s.memory.of(&id).side;
                    s.memory.change(&old, |k| (k.side, k.how) = (side.map(Side::opposite), How::Beside));
                }
                s.memory.change(&id, |k| k.how = How::Beside);
                s.memory.main = Some(id);
            }
            Wish::Mode(id, mode) => {
                let before = s.memory.of(&id).mode;
                s.memory.change(&id, |k| k.mode = Some(mode));
                s.trial = Some((id, before, Instant::now() + TRIAL));
            }
            Wish::Keep(yes) => {
                if let Some((id, before, _)) = s.trial.take().filter(|_| !yes) {
                    s.memory.change(&id, |k| k.mode = before);
                }
            }
        }
        // a size that nobody can read must not survive a restart
        if s.trial.is_none() {
            s.memory.save();
        }
        s.changed = true;
        self.panel_changed(PanelId::Screens);
    }

    /// Nobody said that the new size can be read.
    pub fn age_trial(&mut self) {
        if let Some(t) = &self.scr.trial {
            if Instant::now() >= t.2 {
                self.wish(Wish::Keep(false));
            }
            self.panel_changed(PanelId::Screens);
        }
    }

    /// The next of the usual ways to use two screens.
    pub fn next_way(&mut self) {
        if !self.panels[&PanelId::Screens].open {
            return self.open_panel(PanelId::Screens, true);
        }
        self.data.arrange.asked = true;
        if let [a, b] = &self.scr.now[..] {
            let (ways, at) = ways(&self.scr, a, b);
            let w = ways[(at + 1) % 4].clone();
            self.wish(w);
        }
    }

    /// The laptop was closed or opened. True if it may go to sleep for that.
    pub fn lid(&mut self, shut: bool) -> bool {
        self.scr.lid = shut;
        self.scr.changed = true;
        shut && !self.scr.found.iter().any(|f| !f.built_in)
    }
}

/// On which side of `m` this one lies, if they touch.
fn touches(m: &Rect, r: &Rect) -> Option<Side> {
    match () {
        _ if r.right() == m.x => Some(Side::Left),
        _ if r.x == m.right() => Some(Side::Right),
        _ if r.bottom() == m.y => Some(Side::Above),
        _ if r.y == m.bottom() => Some(Side::Below),
        _ => None,
    }
}

fn nearest(screens: &[Spot], r: &Rect) -> usize {
    let share = |s: &Rect| {
        let i = s.intersect(r);
        if i.is_empty() { 0 } else { i.w as i64 * i.h as i64 }
    };
    let c = (r.x + r.w / 2, r.y + r.h / 2);
    let far = |s: &Rect| {
        let (dx, dy) = ((s.x - c.0).max(c.0 - s.right() + 1).max(0) as i64, (s.y - c.1).max(c.1 - s.bottom() + 1).max(0) as i64);
        dx * dx + dy * dy
    };
    (0..screens.len()).min_by_key(|i| (-share(&screens[*i].r), far(&screens[*i].r), *i)).unwrap_or(0)
}

// ---- the panel ----

/// What the panel remembers while it is open.
#[derive(Default)]
pub struct View {
    /// The screen whose sizes are shown.
    sizes: Option<String>,
    pub want: i32,
    /// The screen that the pointer enters once it is where it stands.
    enter: Option<String>,
    /// Somebody opened it or clicked into it, so keys are meant for it.
    pub asked: bool,
}

impl View {
    pub fn new() -> View {
        View { want: 420, asked: true, ..Default::default() }
    }
}

/// The four ways to use two screens, and the present one.
fn ways(s: &Screens, a: &Screen, b: &Screen) -> ([Wish; 4], usize) {
    // named by the one that has the taskbar when both are on
    let (a, b) = if s.memory.main.as_ref() == Some(&b.id) { (b, a) } else { (a, b) };
    let w = [Wish::How(b.id.clone(), How::Beside), Wish::How(b.id.clone(), How::Same), Wish::Only(a.id.clone()), Wish::Only(b.id.clone())];
    let at = match (a.how, b.how) {
        (How::Off, _) => 3,
        (_, How::Off) => 2,
        (_, How::Same) | (How::Same, _) => 1,
        _ => 0,
    };
    (w, at)
}

/// "This PC's own screen" in the middle of a sentence.
fn only(name: &str) -> String {
    name.strip_prefix("This").map_or(name.into(), |n| format!("this{n}"))
}

/// For the taskbar.
pub fn symbol(ui: &mut Ui, r: Rect) {
    ui.icon(r, "monitor", 17, bar::DIM);
}

pub fn draw(s: &Screens, ui: &mut Ui, v: &mut View, out: &mut Vec<Do>) {
    let th = ui.th;
    let full = ui.full();
    ui.cv.round_rect(full, 12, th.back);
    ui.cv.round_border(full, 12, 1.0, th.line);
    let mut wish = |w: Wish| out.push(Do::Screens(w));
    ui.scroll("screens", full.inset2(0, 1), v.want - 2, |ui, a| {
        let mut r = a.inset2(16, 0);
        r.h = 20000;
        let top = r.y;
        r.cut_top(12);
        ui.heading(r.cut_top(30), if s.several() { "Screens" } else { "Screen" });
        r.cut_top(8);
        if let Some((id, _, until)) = &s.trial {
            let name = s.now.iter().find(|n| n.id == *id).map_or("", |n| &n.name);
            let left = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            let c = r.cut_top(104);
            r.cut_top(12);
            ui.cv.round_rect(c, 10, th.soft);
            let mut c = c.inset2(14, 12);
            ui.para(c.cut_top(46), &format!("Is everything there on {name}, and sharp? In {left} s it goes back to how it was."), 14.0, th.text);
            let mut row = c.cut_top(34);
            if ui.button(row.cut_right(Ui::button_width("Keep it")), "Keep it", Kind::Main) {
                wish(Wish::Keep(true));
            }
            row.cut_right(8);
            if ui.button(row.cut_right(Ui::button_width("Go back")), "Go back", Kind::Normal) {
                wish(Wish::Keep(false));
            }
        }
        if let [a, b] = &s.now[..] {
            let (list, at) = ways(s, a, b);
            let name = |w: &Wish| if let Wish::Only(id) = w { s.now.iter().find(|n| n.id == *id).map_or("", |n| &n.name) } else { "" };
            let says = ["Both, for more room".to_string(), "The same picture on both".into(), format!("Only {}", only(name(&list[2]))), format!("Only {}", only(name(&list[3])))];
            for (i, (t, w)) in says.iter().zip(&list).enumerate() {
                let c = r.cut_top(32);
                if ui.item(id_of(("way", i)), c, i == at).click && i != at {
                    wish(w.clone());
                }
                let mut c = c.inset2(10, 0);
                ui.icon(c.cut_left(18), ["columns-2", "copy", "monitor", "monitor"][i], 16, if i == at { th.accent } else { th.dim });
                c.cut_left(10);
                ui.label(c, t);
            }
            r.cut_top(4);
            ui.dim(r.cut_top(22), "Windows+P goes from one to the next.");
            r.cut_top(8);
        }
        if s.now.iter().filter(|n| n.how == How::Beside).count() > 1 {
            map(s, ui, r.cut_top(120));
            r.cut_top(12);
        }
        for n in &s.now {
            one(s, n, ui, v, &mut r, &mut wish);
        }
        r.cut_top(4);
        let want = r.y - top + 2;
        // it may shrink when the list of sizes is folded
        v.want = want;
    });
    if ui.key().is_some_and(|k| k.key == candor_core::keys::Key::Escape) {
        out.push(Do::Hide(PanelId::Screens));
    }
}

/// How they stand next to one another, drawn to scale.
fn map(s: &Screens, ui: &mut Ui, r: Rect) {
    let th = ui.th;
    ui.cv.round_rect(r, 10, th.soft);
    let on: Vec<(&Screen, Rect)> = s.now.iter().filter(|n| n.how == How::Beside).filter_map(|n| Some((n, rect(n.at.0, n.at.1, n.mode?.w, n.mode?.h)))).collect();
    let all = on.iter().fold(rect(0, 0, 0, 0), |a, o| a.union(&o.1));
    let k = ((r.w - 28) as f32 / all.w.max(1) as f32).min((r.h - 24) as f32 / all.h.max(1) as f32);
    let o = r.centered((all.w as f32 * k) as i32, (all.h as f32 * k) as i32);
    for (n, p) in on {
        let f = |v: i32| (v as f32 * k) as i32;
        let c = rect(o.x + f(p.x), o.y + f(p.y), f(p.w), f(p.h)).inset(2);
        ui.cv.round_rect(c, 4, if n.main { th.accent } else { scale(th.dim, 190) });
        if n.main {
            // where the taskbar is
            ui.cv.fill(rect(c.x + 4, c.bottom() - 7, c.w - 8, 3), candor_ui::canvas::rgba(0xffffff, 170));
        }
        // half a name would say nothing
        let size = [12.5, 11.0, 9.5].into_iter().find(|s| text::measure(Font::Bold, *s, &n.name) <= (c.w - 6) as f32);
        if let Some(size) = size {
            ui.text(c, &n.name, Font::Bold, size, candor_ui::canvas::rgb(0xffffff), Align::Center);
        }
    }
}

fn one(s: &Screens, n: &Screen, ui: &mut Ui, v: &mut View, r: &mut Rect, wish: &mut dyn FnMut(Wish)) {
    let th = ui.th;
    let w = r.w;
    let mut head = r.cut_top(24);
    ui.text(head.cut_right(90), &n.port, Font::Ui, 13.0, th.dim, Align::Right);
    ui.text(head, &n.name, Font::Bold, 14.5, th.text, Align::Left);
    let is = match n.mode {
        Some(m) if n.how == How::Same => format!("The same picture, {} at {} a second", m.size(), m.hz()),
        Some(m) => format!("{}, {} pictures a second", m.size(), m.hz()),
        None => "Off".into(),
    };
    ui.text(r.cut_top(22), &is, Font::Ui, 13.5, th.text, Align::Left);
    if let Some(t) = &n.remark {
        let h = ui.para(rect(r.x, r.y + 2, w, 200), t, 13.0, th.dim);
        r.cut_top(h + 4);
    }
    r.cut_top(8);
    if n.how == How::Beside && !n.main {
        let kept = s.memory.of(&n.id).side;
        ui.text(r.cut_top(24), if s.now.len() > 2 { "Seen from the main screen, it stands" } else { "It stands" }, Font::Ui, 13.5, th.dim, Align::Left);
        let mut at = kept.and_then(|k| Side::ALL.iter().position(|a| *a == k)).unwrap_or(9);
        if ui.choice(r.cut_top(36), &["Left", "Right", "Above", "Below"], &mut at) && at < 4 {
            wish(Wish::Side(n.id.clone(), Side::ALL[at]));
        }
        r.cut_top(8);
        if kept.is_none() {
            let h = ui.para(rect(r.x, r.y, w, 200), "Or push the mouse towards it, against the edge of this screen, and keep pushing. It comes out over there.", 13.5, th.text);
            r.cut_top(h + 8);
        }
    }
    // three or more: each on its own
    if s.now.len() > 2 && !n.main {
        let mut at = [How::Beside, How::Same, How::Off].iter().position(|h| *h == n.how).unwrap();
        let was = at;
        if ui.choice(r.cut_top(36), &["More room", "Same picture", "Off"], &mut at) && at != was {
            wish(Wish::How(n.id.clone(), [How::Beside, How::Same, How::Off][at]));
        }
        r.cut_top(8);
    }
    let mut row = r.cut_top(34);
    let open = v.sizes.as_ref() == Some(&n.id);
    let modes = s.found.iter().find(|f| f.id == n.id).map_or(&[][..], |f| &f.modes);
    let mut any = false;
    if n.mode.is_some() && n.how != How::Same && modes.len() > 1 {
        any = true;
        let label = if open { "Leave the size" } else { "Another size" };
        if ui.button(row.cut_left(Ui::button_width(label)), label, Kind::Normal) {
            v.sizes = (!open).then(|| n.id.clone());
        }
        row.cut_left(8);
    }
    if n.how == How::Beside && !n.main {
        any = true;
        if ui.button(row.cut_left(Ui::button_width("Taskbar over there")), "Taskbar over there", Kind::Normal) {
            wish(Wish::Main(n.id.clone()));
        }
    }
    if !any {
        r.y -= 34;
    }
    r.cut_top(6);
    if open {
        let own = s.found.iter().find(|f| f.id == n.id).map(|f| f.own);
        let mut list = modes.to_vec();
        list.sort_by_key(|m| std::cmp::Reverse((m.w * m.h, m.w, m.mhz)));
        for m in list.iter().take(30) {
            let c = r.cut_top(30);
            let on = n.mode == Some(*m);
            if ui.item(id_of(("size", &n.id, m.w, m.h, m.mhz)), c, on).click && !on {
                v.sizes = None;
                wish(Wish::Mode(n.id.clone(), *m));
            }
            let mut c = c.inset2(12, 0);
            ui.text(c.cut_right(110), &format!("{} a second", m.hz()), Font::Ui, 13.0, th.dim, Align::Right);
            let name = if own == Some(*m) { format!("{}, what it is made for", m.size()) } else { m.size() };
            ui.text(c, &text::ellipsize(Font::Ui, 13.5, &name, c.w as f32), Font::Ui, 13.5, th.text, Align::Left);
        }
    }
    r.cut_top(12);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(id: &str, w: i32, h: i32, built_in: bool) -> Found {
        let own = Mode { w, h, mhz: 60_000 };
        Found { id: id.into(), name: id.into(), port: "HDMI".into(), built_in, modes: vec![own, Mode { w: 1024, h: 768, mhz: 60_000 }], own, best: Some(own) }
    }

    fn spot(id: &str, r: Rect) -> Spot {
        Spot { id: id.into(), r, mhz: 60_000 }
    }

    fn ids(p: &[Pick]) -> Vec<usize> {
        p.iter().map(|p| p.at).collect()
    }

    #[test]
    fn two_of_the_same_kind_are_told_apart() {
        let mut f = [found("b", 1920, 1080, false), found("c", 1920, 1080, false), found("a", 1920, 1080, false)];
        (f[0].name, f[1].name, f[2].name) = ("Dell".into(), "Sony".into(), "Dell".into());
        number(&mut f);
        assert_eq!(f.map(|f| f.name), ["Dell 2", "Sony", "Dell 1"]);
    }

    #[test]
    fn a_new_screen_gives_more_room_and_the_laptop_stays_the_main_one() {
        let f = [found("tv", 1920, 1080, false), found("own", 1366, 768, true)];
        let m = Memory::default();
        assert_eq!(ids(&choose(&f, &m, false)), [1, 0]);
        // closed: only the other one, and nothing at all if there is no other
        assert_eq!(ids(&choose(&f, &m, true)), [0]);
        assert_eq!(ids(&choose(&f[1..], &m, true)), [0]);
        assert!(choose(&[], &m, false).is_empty());
    }

    #[test]
    fn never_all_of_them_dark() {
        let f = [found("a", 1920, 1080, false), found("b", 1366, 768, false)];
        let mut m = Memory::default();
        m.change("a", |k| k.how = How::Off);
        assert_eq!(ids(&choose(&f, &m, false)), [1]);
        // the one that was left on is not there today
        assert_eq!(ids(&choose(&f[..1], &m, false)), [0]);
    }

    #[test]
    fn the_same_picture_is_shown_unstretched_if_possible() {
        let mut m = Memory { main: Some("a".into()), ..Default::default() };
        m.change("b", |k| k.how = How::Same);
        let mut f = [found("a", 1024, 768, false), found("b", 1920, 1080, false)];
        assert_eq!(choose(&f, &m, false)[1].mode.w, 1024);
        f[0] = found("a", 1366, 768, false);
        assert_eq!(choose(&f, &m, false)[1].mode.w, 1920);
    }

    #[test]
    fn screens_lie_where_they_stand() {
        let a = arrange(&[(1366, 768, Side::Right), (1920, 1080, Side::Left)]);
        assert_eq!(a, [rect(1920, 156, 1366, 768), rect(0, 0, 1920, 1080)]);
        let a = arrange(&[(1000, 800, Side::Right), (1000, 800, Side::Right), (500, 400, Side::Right), (1000, 800, Side::Above)]);
        assert_eq!(a, [rect(0, 800, 1000, 800), rect(1000, 800, 1000, 800), rect(2000, 1000, 500, 400), rect(0, 0, 1000, 800)]);
    }

    #[test]
    fn the_pointer_never_gets_stuck_beside_a_smaller_screen() {
        let s = [spot("a", rect(0, 0, 1920, 1080)), spot("b", rect(1920, 156, 1366, 768))];
        // straight across, and from above where the other one begins
        assert_eq!(land(&s, (1915.0, 500.0), (1930.0, 505.0)), (1930.0, 505.0));
        assert_eq!(land(&s, (1915.0, 20.0), (1930.0, 20.0)), (1930.0, 156.0));
        // but not out of the picture
        assert_eq!(land(&s, (5.0, 500.0), (-30.0, 500.0)), (0.0, 500.0));
        assert_eq!(land(&s, (3000.0, 500.0), (3300.0, 1200.0)), (3285.0, 923.0));
    }

    #[test]
    fn windows_belong_to_the_screen_that_shows_most_of_them() {
        let s = [spot("a", rect(0, 0, 1000, 800)), spot("b", rect(1000, 0, 1000, 800))];
        assert_eq!(nearest(&s, &rect(700, 100, 400, 300)), 0);
        assert_eq!(nearest(&s, &rect(900, 100, 400, 300)), 1);
        assert_eq!(nearest(&s, &rect(2500, 100, 400, 300)), 1);
    }

    #[test]
    fn a_cable_that_cannot_carry_everything_is_found_out() {
        let mut f = found("a", 1920, 1080, false);
        assert_eq!(remark(&f, Some(f.own)), None);
        f.best = Some(Mode { w: 3840, h: 2160, mhz: 60_000 });
        assert!(remark(&f, Some(f.own)).unwrap().contains("3840 × 2160, but not over this connection"));
        f.best = Some(f.own);
        f.modes.push(Mode { mhz: 144_000, ..f.own });
        assert!(remark(&f, Some(f.own)).unwrap().contains("up to 144"));
        assert!(remark(&f, Some(Mode { w: 1024, h: 768, mhz: 60_000 })).unwrap().contains("made for 1920 × 1080"));
        f.best = None;
        assert!(remark(&f, Some(f.own)).unwrap().contains("guess"));
        assert_eq!(remark(&f, None), None);
    }
}
