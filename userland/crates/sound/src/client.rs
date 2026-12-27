//! A program that talks to us, and what it can ask for. A program sees one
//! output and one input, whatever hardware there is, and nothing of what
//! other programs are playing.

use crate::queue::Attr;
use crate::stream::{Playback, Recording};
use crate::{Server, INPUT, OUTPUT};
use candor_core::pulse::{command as c, error, *};
use std::time::Instant;

pub struct Client {
    pub wire: Wire,
    pub index: u32,
    /// The running app it belongs to.
    pub app: String,
    pub version: u32,
    pub props: Props,
    /// What it wants to be told about.
    pub mask: u32,
    pub playing: Vec<Playback>,
    pub recording: Vec<Recording>,
    streams: u32,
    /// It has talked so much that others come first until then.
    pub rest: Option<Instant>,
}

/// Kinds of things that change, as programs subscribe to them.
pub mod about {
    pub const SINK: u32 = 0;
    pub const SOURCE: u32 = 1;
    pub const SINK_INPUT: u32 = 2;
    pub const SOURCE_OUTPUT: u32 = 3;
    pub const CLIENT: u32 = 5;
    pub const SERVER: u32 = 7;
    pub const NEW: u32 = 0;
    pub const CHANGE: u32 = 0x10;
    pub const REMOVE: u32 = 0x20;
}

/// Streams one program may have, so that it cannot keep the processor busy.
const MOST_STREAMS: usize = 32;

type Answer = Result<Option<Out>, u32>;

fn none() -> Answer {
    Ok(None)
}

impl Client {
    pub fn new(wire: Wire, index: u32, app: String) -> Client {
        Client { wire, index, app, version: 0, props: vec![], mask: 0, playing: vec![], recording: vec![], streams: 0, rest: None }
    }

    fn play(&mut self, index: u32) -> Result<&mut Playback, u32> {
        self.playing.iter_mut().find(|s| s.index == index).ok_or(error::NOENTITY)
    }

    fn record(&mut self, index: u32) -> Result<&mut Recording, u32> {
        self.recording.iter_mut().find(|s| s.index == index).ok_or(error::NOENTITY)
    }

    pub fn event(&mut self, command: u32, stream: u32, f: impl FnOnce(Out) -> Out) {
        self.wire.send(f(Out::new(command, NONE).u32(stream)));
    }

    /// Ask for more where something is missing.
    pub fn request(&mut self) {
        for i in 0..self.playing.len() {
            if let Some(n) = self.playing[i].queue.ask() {
                let s = self.playing[i].index;
                self.event(c::REQUEST, s, |o| o.u32(n));
            }
        }
    }

    pub fn sound(&mut self, stream: u32, offset: i64, seek: u8, data: &[u8]) {
        let Ok(s) = self.play(stream) else { return };
        if data.len() % s.spec.frame() != 0 {
            return;
        }
        if seek != 0 || offset != 0 {
            s.queue.seek(offset, seek);
        }
        if !s.queue.push(data) {
            self.event(c::OVERFLOW, stream, |o| o);
        }
    }
}

/// Names that programs use for the output they mean.
fn is_output(name: &Option<String>) -> bool {
    name.as_deref().is_none_or(|n| n == OUTPUT || n == "@DEFAULT_SINK@")
}

fn is_input(name: &Option<String>) -> bool {
    name.as_deref().is_none_or(|n| n == INPUT || n == "@DEFAULT_SOURCE@")
}

/// The kinds of sound a program offers. The first plain one we know wins.
fn negotiate(i: &mut In, n: u8, spec: &mut Spec, map: &mut Map) -> Option<bool> {
    let mut found = n == 0;
    for _ in 0..n {
        let (kind, p) = i.format()?;
        if found || kind != 1 {
            continue;
        }
        // values are JSON: numbers as they are, words in quotes
        let v = |k: &str| prop(&p, k).map(|v| v.trim_matches('"').to_string());
        let format = v("format.sample_format").and_then(|f| Format::from_name(&f));
        let number = |k: &str| v(k).and_then(|v| v.parse::<u32>().ok());
        let s = Spec {
            format: format.unwrap_or(spec.format),
            channels: number("format.channels").map_or(spec.channels, |c| c.min(255) as u8),
            rate: number("format.rate").unwrap_or(spec.rate),
        };
        if s.valid() {
            if map.len() != s.channels as usize {
                *map = usual_map(s.channels);
            }
            *spec = s;
            found = true;
        }
    }
    Some(found)
}

impl Server {
    /// Answer one message. False if this is not somebody who speaks the
    /// language.
    pub fn message(&mut self, who: usize, m: &[u8]) -> bool {
        let mut i = In(m);
        let (Some(command), Some(tag)) = (i.u32(), i.u32()) else { return false };
        // who it is comes first
        let known = self.clients[who].version > 0;
        if !known && command != c::AUTH {
            return false;
        }
        match self.carry_out(who, command, tag, &mut i) {
            Ok(Some(o)) => self.clients[who].wire.send(o),
            Ok(None) => self.clients[who].wire.send(Out::new(c::REPLY, tag)),
            Err(NO_ANSWER) => {}
            Err(error::PROTOCOL) => return false,
            Err(e) => self.clients[who].wire.send(Out::new(c::ERROR, tag).u32(e)),
        }
        // changing a stream can leave room in it
        self.clients[who].request();
        true
    }

    /// Whether a program may see and change what belongs to that one. You can
    /// look at everything from the terminal.
    fn reaches(&self, who: usize, app: &str) -> bool {
        let me = &self.clients[who].app;
        me == app || me.starts_with("terminal-")
    }

    fn carry_out(&mut self, who: usize, command: u32, tag: u32, i: &mut In) -> Answer {
        const BAD: u32 = error::PROTOCOL;
        let answer = || Out::new(c::REPLY, tag);
        let version = self.clients[who].version;
        match command {
            c::AUTH => {
                let v = i.u32().ok_or(BAD)? & 0xFFFF;
                i.arbitrary().ok_or(BAD)?;
                if v < 13 {
                    return Err(BAD);
                }
                self.clients[who].version = v.min(VERSION);
                Ok(Some(answer().u32(VERSION)))
            }
            c::SET_CLIENT_NAME | c::UPDATE_CLIENT_PROPLIST => {
                let mode = if command == c::UPDATE_CLIENT_PROPLIST { i.u32().ok_or(BAD)? } else { 1 };
                let p = i.props().ok_or(BAD)?;
                let me = &mut self.clients[who];
                update(&mut me.props, p, mode);
                let index = me.index;
                if command == c::UPDATE_CLIENT_PROPLIST {
                    return none();
                }
                self.tell(about::CLIENT | about::NEW, index, Some(who));
                Ok(Some(answer().u32(index)))
            }
            c::CREATE_PLAYBACK_STREAM => self.create_playback(who, tag, i),
            c::CREATE_RECORD_STREAM => self.create_recording(who, tag, i),
            c::DELETE_PLAYBACK_STREAM => {
                let s = i.u32().ok_or(BAD)?;
                let me = &mut self.clients[who];
                let at = me.playing.iter().position(|p| p.index == s).ok_or(error::NOENTITY)?;
                let input = me.playing.remove(at).input;
                self.tell(about::SINK_INPUT | about::REMOVE, input, Some(who));
                none()
            }
            c::DELETE_RECORD_STREAM => {
                let s = i.u32().ok_or(BAD)?;
                let me = &mut self.clients[who];
                let at = me.recording.iter().position(|p| p.index == s).ok_or(error::NOENTITY)?;
                let output = me.recording.remove(at).output;
                self.tell(about::SOURCE_OUTPUT | about::REMOVE, output, Some(who));
                none()
            }
            c::DRAIN_PLAYBACK_STREAM => {
                let s = self.clients[who].play(i.u32().ok_or(BAD)?)?;
                s.queue.begin();
                s.drain = Some((tag, None));
                Err(NO_ANSWER)
            }
            c::CORK_PLAYBACK_STREAM => {
                let (s, on) = (i.u32().ok_or(BAD)?, i.bool().ok_or(BAD)?);
                let s = self.clients[who].play(s)?;
                if s.corked && !on {
                    s.began = Instant::now();
                    s.loud = None;
                }
                s.corked = on;
                s.dry = true;
                let input = s.input;
                self.tell(about::SINK_INPUT | about::CHANGE, input, Some(who));
                none()
            }
            c::FLUSH_PLAYBACK_STREAM => {
                self.clients[who].play(i.u32().ok_or(BAD)?)?.queue.flush();
                none()
            }
            c::TRIGGER_PLAYBACK_STREAM => {
                self.clients[who].play(i.u32().ok_or(BAD)?)?.queue.begin();
                none()
            }
            c::PREBUF_PLAYBACK_STREAM => {
                self.clients[who].play(i.u32().ok_or(BAD)?)?.queue.collect();
                none()
            }
            c::CORK_RECORD_STREAM => {
                let (s, on) = (i.u32().ok_or(BAD)?, i.bool().ok_or(BAD)?);
                self.clients[who].record(s)?.corked = on;
                none()
            }
            c::FLUSH_RECORD_STREAM => {
                self.clients[who].record(i.u32().ok_or(BAD)?)?.ready.clear();
                none()
            }
            c::GET_PLAYBACK_LATENCY => {
                let (s, t) = (i.u32().ok_or(BAD)?, i.time().ok_or(BAD)?);
                let (running, late) = (self.running, self.late());
                let s = self.clients[who].play(s)?;
                let usec = ((late + s.held()) * 1e6) as u64;
                let o = answer().usec(usec).usec(0).bool(running && !s.dry && !s.corked).time(t).time(now()).s64(s.queue.write).s64(s.queue.read);
                Ok(Some(o.u64(if s.dry { 1 } else { 0 }).u64(if s.dry { 0 } else { s.played })))
            }
            c::GET_RECORD_LATENCY => {
                let (s, t) = (i.u32().ok_or(BAD)?, i.time().ok_or(BAD)?);
                let r = self.clients[who].record(s)?;
                let usec = r.spec.usec(r.ready.len() as i64);
                Ok(Some(answer().usec(0).usec(usec).bool(!r.corked).time(t).time(now()).s64(r.sent).s64(r.sent)))
            }
            c::SET_PLAYBACK_STREAM_BUFFER_ATTR => {
                let s = i.u32().ok_or(BAD)?;
                let mut n = || i.u32().ok_or(BAD);
                let a = Attr { most: n()?, target: n()?, first: n()?, least: n()? };
                let s = self.clients[who].play(s)?;
                let a = a.settle(&s.spec);
                s.queue.change(a);
                let usec = s.spec.usec(a.target as i64);
                Ok(Some(answer().u32(a.most).u32(a.target).u32(a.first).u32(a.least).usec(usec)))
            }
            c::SET_RECORD_STREAM_BUFFER_ATTR => {
                let (s, most, piece) = (i.u32().ok_or(BAD)?, i.u32().ok_or(BAD)?, i.u32().ok_or(BAD)?);
                let r = self.clients[who].record(s)?;
                r.set_attr(most, piece);
                Ok(Some(answer().u32(r.most).u32(r.piece).usec(r.spec.usec(r.piece as i64))))
            }
            c::UPDATE_PLAYBACK_STREAM_SAMPLE_RATE => {
                let (s, rate) = (i.u32().ok_or(BAD)?, i.u32().ok_or(BAD)?);
                let s = self.clients[who].play(s)?;
                if !(Spec { rate, ..s.spec }).valid() {
                    return Err(error::INVALID);
                }
                s.set_rate(rate);
                none()
            }
            c::UPDATE_RECORD_STREAM_SAMPLE_RATE => Err(error::NOTSUPPORTED),
            c::SET_PLAYBACK_STREAM_NAME | c::SET_RECORD_STREAM_NAME => {
                let (s, name) = (i.u32().ok_or(BAD)?, i.str().ok_or(BAD)?.ok_or(error::INVALID)?);
                let me = &mut self.clients[who];
                let p = if command == c::SET_PLAYBACK_STREAM_NAME { &mut me.play(s)?.props } else { &mut me.record(s)?.props };
                update(p, props(&[("media.name", &name)]), 2);
                none()
            }
            c::UPDATE_PLAYBACK_STREAM_PROPLIST | c::UPDATE_RECORD_STREAM_PROPLIST => {
                let (s, mode, p) = (i.u32().ok_or(BAD)?, i.u32().ok_or(BAD)?, i.props().ok_or(BAD)?);
                let me = &mut self.clients[who];
                update(if command == c::UPDATE_PLAYBACK_STREAM_PROPLIST { &mut me.play(s)?.props } else { &mut me.record(s)?.props }, p, mode);
                none()
            }
            c::REMOVE_CLIENT_PROPLIST | c::REMOVE_PLAYBACK_STREAM_PROPLIST | c::REMOVE_RECORD_STREAM_PROPLIST => none(),
            c::LOOKUP_SINK => if is_output(&i.str().ok_or(BAD)?) { Ok(Some(answer().u32(0))) } else { Err(error::NOENTITY) },
            c::LOOKUP_SOURCE => if is_input(&i.str().ok_or(BAD)?) && self.can_listen() { Ok(Some(answer().u32(0))) } else { Err(error::NOENTITY) },
            c::STAT => Ok(Some((0..5).fold(answer(), |o, _| o.u32(0)))),
            c::GET_SERVER_INFO => {
                let input = self.can_listen().then_some(INPUT);
                let o = answer().str("pulseaudio").str("17.0 (Candor)").str("you").str("candor").spec(&self.shape()).str(OUTPUT).opt_str(input).u32(1);
                Ok(Some(o.map(&[1, 2])))
            }
            c::GET_SINK_INFO | c::GET_SOURCE_INFO => {
                let (index, name) = (i.u32().ok_or(BAD)?, i.str().ok_or(BAD)?);
                let out = command == c::GET_SINK_INFO;
                let right = if index != NONE { index == 0 } else if out { is_output(&name) } else { is_input(&name) };
                if !right || (!out && !self.can_listen()) {
                    return Err(error::NOENTITY);
                }
                Ok(Some(self.describe(answer(), out, version)))
            }
            c::GET_SINK_INFO_LIST => Ok(Some(self.describe(answer(), true, version))),
            c::GET_SOURCE_INFO_LIST => Ok(Some(if self.can_listen() { self.describe(answer(), false, version) } else { answer() })),
            c::GET_MODULE_INFO_LIST | c::GET_SAMPLE_INFO_LIST | c::GET_CARD_INFO_LIST => none(),
            c::GET_CLIENT_INFO | c::GET_CLIENT_INFO_LIST => {
                let one = if command == c::GET_CLIENT_INFO { Some(i.u32().ok_or(BAD)?) } else { None };
                let mut o = answer();
                let mut any = false;
                for k in 0..self.clients.len() {
                    let x = &self.clients[k];
                    if one.is_none_or(|n| n == x.index) && self.reaches(who, &x.app) {
                        o = o.u32(x.index).str(prop(&x.props, "application.name").unwrap_or("")).u32(NONE).str("native").props(&x.props);
                        any = true;
                    }
                }
                if one.is_some() && !any { Err(error::NOENTITY) } else { Ok(Some(o)) }
            }
            c::GET_SINK_INPUT_INFO | c::GET_SINK_INPUT_INFO_LIST | c::GET_SOURCE_OUTPUT_INFO | c::GET_SOURCE_OUTPUT_INFO_LIST => {
                let one = if matches!(command, c::GET_SINK_INPUT_INFO | c::GET_SOURCE_OUTPUT_INFO) { Some(i.u32().ok_or(BAD)?) } else { None };
                let inputs = matches!(command, c::GET_SINK_INPUT_INFO | c::GET_SINK_INPUT_INFO_LIST);
                let late = (self.late() * 1e6) as u64;
                let (mut o, start) = (answer(), answer().0.len());
                for k in 0..self.clients.len() {
                    let x = &self.clients[k];
                    if !self.reaches(who, &x.app) {
                        continue;
                    }
                    if inputs {
                        for s in x.playing.iter().filter(|s| one.is_none_or(|n| n == s.input)) {
                            o = o.u32(s.input).str(prop(&s.props, "media.name").unwrap_or("")).u32(NONE).u32(x.index).u32(0).spec(&s.spec).map(&s.map).volumes(&s.volumes);
                            o = o.usec(s.spec.usec(s.queue.len() as i64)).usec(late).str("candor").str("native").bool(s.muted).props(&s.props);
                            o = later(o, version, 19, |o| o.bool(s.corked));
                            o = later(o, version, 20, |o| o.bool(true).bool(true));
                            o = later(o, version, 21, |o| o.pcm());
                        }
                    } else {
                        for r in x.recording.iter().filter(|s| one.is_none_or(|n| n == s.output)) {
                            o = o.u32(r.output).str(prop(&r.props, "media.name").unwrap_or("")).u32(NONE).u32(x.index).u32(0).spec(&r.spec).map(&r.map);
                            o = o.usec(0).usec(0).str("candor").str("native").props(&r.props);
                            o = later(o, version, 19, |o| o.bool(r.corked));
                            o = later(o, version, 22, |o| o.volumes(&r.volumes).bool(r.muted).bool(true).bool(true).pcm());
                        }
                    }
                }
                if one.is_some() && o.0.len() == start { Err(error::NOENTITY) } else { Ok(Some(o)) }
            }
            c::SUBSCRIBE => {
                self.clients[who].mask = i.u32().ok_or(BAD)?;
                none()
            }
            c::SET_SINK_INPUT_VOLUME | c::SET_SINK_INPUT_MUTE => {
                let n = i.u32().ok_or(BAD)?;
                let volumes = if command == c::SET_SINK_INPUT_VOLUME { Some(i.volumes().ok_or(BAD)?) } else { None };
                let muted = if volumes.is_none() { i.bool().ok_or(BAD)? } else { false };
                self.on_stream(who, |x| x.playing.iter_mut().find(|s| s.input == n).map(|s| {
                    match &volumes {
                        Some(v) => {
                            s.volumes = spread(v.clone(), s.spec.channels);
                            s.weigh();
                        }
                        None => s.muted = muted,
                    }
                }))?;
                self.tell(about::SINK_INPUT | about::CHANGE, n, Some(who));
                none()
            }
            c::SET_SOURCE_OUTPUT_VOLUME | c::SET_SOURCE_OUTPUT_MUTE => {
                let n = i.u32().ok_or(BAD)?;
                let volumes = if command == c::SET_SOURCE_OUTPUT_VOLUME { Some(i.volumes().ok_or(BAD)?) } else { None };
                let muted = if volumes.is_none() { i.bool().ok_or(BAD)? } else { false };
                self.on_stream(who, |x| x.recording.iter_mut().find(|s| s.output == n).map(|s| match &volumes {
                    Some(v) => s.volumes = spread(v.clone(), s.spec.channels),
                    None => s.muted = muted,
                }))?;
                self.tell(about::SOURCE_OUTPUT | about::CHANGE, n, Some(who));
                none()
            }
            c::KILL_SINK_INPUT | c::KILL_SOURCE_OUTPUT => {
                let n = i.u32().ok_or(BAD)?;
                let out = command == c::KILL_SINK_INPUT;
                let mut gone = None;
                self.on_stream(who, |x| {
                    gone = if out {
                        x.playing.iter().position(|s| s.input == n).map(|k| x.playing.remove(k).index)
                    } else {
                        x.recording.iter().position(|s| s.output == n).map(|k| x.recording.remove(k).index)
                    };
                    let g = gone?;
                    x.event(if out { c::PLAYBACK_STREAM_KILLED } else { c::RECORD_STREAM_KILLED }, g, |o| o);
                    Some(())
                })?;
                none()
            }
            // The volume belongs to the person at the PC, not to programs that
            // think they know better. From the terminal, that person asks.
            c::SET_SINK_VOLUME | c::SET_SOURCE_VOLUME | c::SET_SINK_MUTE | c::SET_SOURCE_MUTE => {
                if !self.clients[who].app.starts_with("terminal-") {
                    return Err(error::ACCESS);
                }
                i.u32().ok_or(BAD)?;
                i.str().ok_or(BAD)?;
                use candor_core::sound::Ask;
                let ask = match command {
                    c::SET_SINK_MUTE => Ask::Mute(i.bool().ok_or(BAD)?),
                    c::SET_SOURCE_MUTE => Ask::MicMute(i.bool().ok_or(BAD)?),
                    _ => {
                        let v = i.volumes().ok_or(BAD)?.into_iter().max().unwrap_or(0) as u64;
                        let v = ((v * 100 + NORM as u64 / 2) / NORM as u64).min(100) as u8;
                        if command == c::SET_SINK_VOLUME { Ask::Volume(v) } else { Ask::MicVolume(v) }
                    }
                };
                self.asked(ask);
                none()
            }
            c::MOVE_SINK_INPUT | c::MOVE_SOURCE_OUTPUT | c::SET_DEFAULT_SINK | c::SET_DEFAULT_SOURCE => none(),
            c::EXTENSION => Err(error::NOEXTENSION),
            c::EXIT | c::KILL_CLIENT | c::LOAD_MODULE | c::UNLOAD_MODULE => Err(error::ACCESS),
            _ => Err(error::NOTSUPPORTED),
        }
    }

    /// Do something with a stream, if this program may.
    fn on_stream(&mut self, who: usize, mut f: impl FnMut(&mut Client) -> Option<()>) -> Result<(), u32> {
        for k in 0..self.clients.len() {
            let app = self.clients[k].app.clone();
            if self.reaches(who, &app) && f(&mut self.clients[k]).is_some() {
                return Ok(());
            }
        }
        Err(error::NOENTITY)
    }

    /// The output or the input, the way programs are told about it.
    fn describe(&self, o: Out, output: bool, version: u32) -> Out {
        let (port, volume, muted) = if output { (self.output(), self.volume(), self.muted()) } else { (self.input(), self.mic_volume(), self.mic_muted()) };
        let name = port.map_or("No sound hardware", |w| &w.port.name);
        let volume = (volume as u32 * NORM).div_ceil(100);
        let late = (self.late() * 1e6) as u64;
        let p = props(&[("device.description", name), ("device.class", "sound"), ("device.icon_name", if output { "audio-card" } else { "audio-input-microphone" })]);
        // what the flags say: it keeps time, and volumes are honest
        let (id, flags) = if output { (OUTPUT, 0x02 | 0x20 | if port.is_some() { 4 } else { 0 }) } else { (INPUT, 0x02 | 0x20 | 4) };
        let o = o.u32(0).str(id).str(name).spec(&self.shape()).map(&[1, 2]).u32(NONE).volumes(&[volume, volume]).bool(muted);
        let o = o.u32(NONE).no_str().usec(late).str("candor").u32(flags).props(&p).usec(late);
        // running or idle; a hundred steps; no card
        let o = o.volume(NORM).u32(if output && self.running { 0 } else { 1 }).u32(101).u32(NONE).u32(0).no_str();
        later(o, version, if output { 21 } else { 22 }, |o| o.u8(1).pcm())
    }

    fn create_playback(&mut self, who: usize, tag: u32, i: &mut In) -> Answer {
        let version = self.clients[who].version;
        let parsed = (|| {
            let (mut spec, mut map) = (i.spec()?, i.map()?);
            let (index, name) = (i.u32()?, i.str()?);
            let most = i.u32()?;
            let corked = i.bool()?;
            let attr = Attr { most, target: i.u32()?, first: i.u32()?, least: i.u32()? };
            i.u32()?; // streams that go together
            let volumes = i.volumes()?;
            for _ in 0..7 {
                i.bool()?;
            }
            let mut muted = i.bool()?;
            i.bool()?;
            let props = i.props()?;
            let mut volume_set = true;
            if version >= 14 {
                volume_set = i.bool()?;
                i.bool()?;
            }
            if version >= 15 {
                muted &= i.bool()?;
                i.bool()?;
                i.bool()?;
            }
            if version >= 17 {
                i.bool()?;
            }
            let squeezed = version >= 18 && i.bool()?;
            let mut fits = true;
            if version >= 21 {
                let n = i.u8()?;
                fits = negotiate(i, n, &mut spec, &mut map)?;
            }
            fits &= !squeezed && spec.valid() && map.len() == spec.channels as usize;
            let here = if index != NONE { index == 0 } else { is_output(&name) };
            Some((spec, map, attr, volumes, volume_set, corked, muted, props, fits, here))
        })();
        let (spec, map, attr, volumes, volume_set, corked, muted, props, fits, here) = parsed.ok_or(error::PROTOCOL)?;
        if !fits {
            return Err(error::NOTSUPPORTED);
        }
        if !here {
            return Err(error::NOENTITY);
        }
        let app = self.clients[who].app.clone();
        if self.clients.iter().filter(|x| x.app == app).map(|x| x.playing.len()).sum::<usize>() >= MOST_STREAMS {
            return Err(error::TOOLARGE);
        }
        self.meet(&app);
        let attr = attr.settle(&spec);
        let volumes = if volume_set { spread(volumes, spec.channels) } else { vec![NORM; spec.channels as usize] };
        self.next += 1;
        let input = self.next;
        let me = &mut self.clients[who];
        me.streams += 1;
        let index = me.streams;
        let mut s = Playback::new(index, input, spec, map.clone(), props, attr, volumes, corked, muted);
        let missing = s.queue.ask().unwrap_or(0);
        me.playing.push(s);
        self.tell(about::SINK_INPUT | about::NEW, input, Some(who));
        let o = Out::new(c::REPLY, tag).u32(index).u32(input).u32(missing).u32(attr.most).u32(attr.target).u32(attr.first).u32(attr.least);
        let o = o.spec(&spec).map(&map).u32(0).str(OUTPUT).bool(false).usec(spec.usec(attr.target as i64) + 20_000);
        Ok(Some(later(o, version, 21, |o| o.pcm())))
    }

    fn create_recording(&mut self, who: usize, tag: u32, i: &mut In) -> Answer {
        let version = self.clients[who].version;
        let parsed = (|| {
            let (mut spec, mut map) = (i.spec()?, i.map()?);
            let (index, name) = (i.u32()?, i.str()?);
            let (most, corked, piece) = (i.u32()?, i.bool()?, i.u32()?);
            for _ in 0..7 {
                i.bool()?;
            }
            i.bool()?;
            i.bool()?;
            let props = i.props()?;
            let direct = i.u32()?;
            if version >= 14 {
                i.bool()?;
            }
            if version >= 15 {
                i.bool()?;
                i.bool()?;
            }
            let mut fits = true;
            if version >= 22 {
                let n = i.u8()?;
                fits = negotiate(i, n, &mut spec, &mut map)?;
            }
            fits &= spec.valid() && map.len() == spec.channels as usize;
            let here = direct == NONE && if index != NONE { index == 0 } else { is_input(&name) };
            Some((spec, map, most, piece, corked, props, fits, here))
        })();
        let (spec, map, most, piece, corked, props, fits, here) = parsed.ok_or(error::PROTOCOL)?;
        if !fits {
            return Err(error::NOTSUPPORTED);
        }
        if !here || !self.can_listen() {
            return Err(error::NOENTITY);
        }
        let app = self.clients[who].app.clone();
        if self.clients.iter().filter(|x| x.app == app).map(|x| x.recording.len()).sum::<usize>() >= MOST_STREAMS {
            return Err(error::TOOLARGE);
        }
        self.meet(&app);
        self.next += 1;
        let output = self.next;
        let me = &mut self.clients[who];
        me.streams += 1;
        let index = me.streams;
        let r = Recording::new(index, output, spec, map.clone(), props, (most, piece), corked);
        let (most, piece) = (r.most, r.piece);
        me.recording.push(r);
        self.tell(about::SOURCE_OUTPUT | about::NEW, output, Some(who));
        let o = Out::new(c::REPLY, tag).u32(index).u32(output).u32(most).u32(piece).spec(&spec).map(&map).u32(0).str(INPUT).bool(false);
        let o = o.usec(spec.usec(piece as i64));
        Ok(Some(later(o, version, 22, |o| o.pcm())))
    }

    /// Tell programs that something has changed. With `about`, only those that
    /// may know of that one's things.
    pub fn tell(&mut self, event: u32, index: u32, about: Option<usize>) {
        let app = about.map(|a| self.clients[a].app.clone());
        for k in 0..self.clients.len() {
            let mine = app.as_ref().is_none_or(|a| self.reaches(k, a));
            if mine && self.clients[k].mask & 1 << (event & 15) != 0 {
                self.clients[k].wire.send(Out::new(c::SUBSCRIBE_EVENT, NONE).u32(event).u32(index));
            }
        }
    }
}

/// The answer comes later.
const NO_ANSWER: u32 = u32::MAX;

/// Something only newer programs expect.
fn later(o: Out, version: u32, from: u32, f: impl FnOnce(Out) -> Out) -> Out {
    if version >= from { f(o) } else { o }
}

/// One volume per channel, whatever was given.
fn spread(v: Vec<u32>, channels: u8) -> Vec<u32> {
    if v.len() == channels as usize { v } else { vec![v.iter().copied().max().unwrap_or(NORM); channels as usize] }
}

/// Mode 0: only these; 1: these where there is nothing yet; 2: these win.
fn update(old: &mut Props, new: Props, mode: u32) {
    if mode == 0 {
        *old = new;
        return;
    }
    for (k, v) in new {
        match old.iter().position(|o| o.0 == k) {
            Some(i) if mode == 2 => old[i].1 = v,
            Some(_) => {}
            // a program cannot fill our memory with these
            None if old.len() < 200 => old.push((k, v)),
            None => {}
        }
    }
}

fn now() -> (u32, u32) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (t.as_secs() as u32, t.subsec_micros())
}
