//! One stream of a program: sound on its way to the mix, or from the
//! microphone to it.

use crate::queue::{Attr, Queue};
use crate::resample::Resampler;
use candor_core::pulse::*;
use std::time::Instant;

pub struct Playback {
    /// What the program calls it, and what everybody else does.
    pub index: u32,
    pub input: u32,
    pub spec: Spec,
    pub map: Map,
    pub props: Props,
    pub queue: Queue,
    pub corked: bool,
    /// As the program has set them.
    pub volumes: Vec<u32>,
    pub muted: bool,
    resampler: Resampler,
    /// Shares of each channel for the left and the right ear.
    sides: Vec<(f32, f32)>,
    /// What was applied last, so that changes glide.
    gain: f32,
    /// It ran dry, or has not begun.
    pub dry: bool,
    /// Bytes played since it last began.
    pub played: u64,
    /// The program waits until everything has been heard: its question, and
    /// when that will be.
    pub drain: Option<(u32, Option<Instant>)>,
    /// When it last was more than silence. None: not since it began.
    pub loud: Option<Instant>,
    pub began: Instant,
    /// The loudest it has been since somebody looked, after all volumes.
    pub peak: f32,
    bytes: Vec<u8>,
    pairs: Vec<f32>,
}

impl Playback {
    #[allow(clippy::too_many_arguments)]
    pub fn new(index: u32, input: u32, spec: Spec, map: Map, props: Props, attr: Attr, volumes: Vec<u32>, corked: bool, muted: bool) -> Playback {
        let mut p = Playback {
            index,
            input,
            spec,
            queue: Queue::new(&spec, attr),
            props,
            corked,
            volumes,
            muted,
            resampler: Resampler::new(spec.rate, spec.rate),
            sides: vec![],
            gain: 0.0,
            dry: true,
            played: 0,
            drain: None,
            loud: None,
            began: Instant::now(),
            peak: 0.0,
            bytes: vec![],
            pairs: vec![],
            map,
        };
        p.weigh();
        p
    }

    /// How loud the program has made itself, 0 to 1.
    pub fn own(&self) -> f32 {
        let v = self.volumes.iter().copied().max().unwrap_or(NORM) as f32 / NORM as f32;
        // programs may go above full volume, but not without end
        if self.muted { 0.0 } else { v.powi(3).min(4.0) }
    }

    /// The same as the person using it would see it, 0 to 100.
    pub fn own_percent(&self) -> u8 {
        let v = self.volumes.iter().copied().max().unwrap_or(NORM) as u64;
        if self.muted { 0 } else { (v * 100 / NORM as u64).min(100) as u8 }
    }

    /// Work out the shares again after the volumes have changed.
    pub fn weigh(&mut self) {
        let top = self.volumes.iter().copied().max().unwrap_or(NORM).max(1) as f32;
        let share = |i: usize| (self.volumes.get(i).copied().unwrap_or(NORM) as f32 / top).powi(3);
        self.sides = self.map.iter().map(|p| sides(*p)).enumerate().map(|(i, (l, r))| (l * share(i), r * share(i))).collect();
        // Six channels into two would be too loud when all of them are, and
        // too quiet if we planned for that. Meet in the middle.
        let sum = |f: fn(&(f32, f32)) -> f32| self.sides.iter().map(f).sum::<f32>();
        let most = sum(|s| s.0).max(sum(|s| s.1)).max(1.0).sqrt();
        self.sides.iter_mut().for_each(|s| *s = (s.0 / most, s.1 / most));
    }

    pub fn set_rate(&mut self, rate: u32) {
        self.spec.rate = rate;
    }

    /// Has something to play right now.
    pub fn wants(&mut self) -> bool {
        !self.corked && self.queue.ready() >= self.spec.frame()
    }

    /// Pairs at this rate that it could add now without a gap. None if it
    /// does not matter: it is not playing, or this is the end.
    pub fn supply(&mut self, rate: u32) -> Option<usize> {
        self.convert_to(rate);
        let ready = self.queue.ready() / self.spec.frame();
        let matters = !self.corked && self.drain.is_none() && (!self.dry || ready > 0);
        matters.then(|| self.resampler.can(ready))
    }

    fn convert_to(&mut self, rate: u32) {
        if self.resampler.from() != self.spec.rate || self.resampler.to() != rate {
            self.resampler = Resampler::new(self.spec.rate, rate);
        }
    }

    /// Seconds of its sound that wait on the way out.
    pub fn held(&self) -> f64 {
        self.resampler.held()
    }

    /// Add `out.len() / 2` pairs at this rate to the mix. `volume` is what
    /// the user has set for the program.
    pub fn mix(&mut self, rate: u32, volume: f32, out: &mut [f32]) {
        self.convert_to(rate);
        let n = out.len() / 2;
        let frame = self.spec.frame();
        let need = self.resampler.need(n);
        let take = need.min(self.queue.ready() / frame);
        self.bytes.clear();
        self.bytes.extend(self.queue.pop(take * frame));
        let (size, format) = (self.spec.format.bytes(), self.spec.format);
        let mut peak = 0f32;
        for f in self.bytes.chunks_exact(frame) {
            let (mut l, mut r) = (0f32, 0f32);
            for (c, s) in f.chunks_exact(size).zip(&self.sides) {
                let v = format.read(c);
                l += v * s.0;
                r += v * s.1;
            }
            peak = peak.max(l.abs()).max(r.abs());
            self.resampler.push(l, r);
        }
        for _ in take..need {
            self.resampler.push(0.0, 0.0);
        }
        self.pairs.clear();
        self.resampler.pull(n, &mut self.pairs);
        let to = self.own() * volume;
        if self.dry {
            // nothing to glide from
            self.gain = to;
            self.played = 0;
        }
        glide(self.gain, to, rate, &self.pairs, out);
        self.gain = to;
        self.played += (take * frame) as u64;
        // about -54 dB
        if peak * self.own() > 0.002 {
            self.loud = Some(Instant::now());
        }
        self.peak = self.peak.max(peak * to);
        self.dry = false;
    }
}

/// Add `from` to `to`, with the volume moving from `a` to `b` within a
/// hundredth of a second, so that it does not click.
pub fn glide(a: f32, b: f32, rate: u32, from: &[f32], to: &mut [f32]) {
    let steps = (rate as usize / 100).min(from.len() / 2);
    for (i, (d, s)) in to.chunks_exact_mut(2).zip(from.chunks_exact(2)).enumerate() {
        let g = if i < steps { a + (b - a) * i as f32 / steps as f32 } else { b };
        d[0] += s[0] * g;
        d[1] += s[1] * g;
    }
}

pub struct Recording {
    pub index: u32,
    pub output: u32,
    pub spec: Spec,
    pub map: Map,
    pub props: Props,
    pub corked: bool,
    /// Bytes per delivery.
    pub piece: u32,
    pub most: u32,
    pub volumes: Vec<u32>,
    pub muted: bool,
    pub since: i64,
    /// Bytes the program has got.
    pub sent: i64,
    resampler: Resampler,
    pub ready: Vec<u8>,
    pairs: Vec<f32>,
}

impl Recording {
    #[allow(clippy::too_many_arguments)]
    pub fn new(index: u32, output: u32, spec: Spec, map: Map, props: Props, (most, piece): (u32, u32), corked: bool) -> Recording {
        let mut r = Recording {
            index,
            output,
            volumes: vec![NORM; spec.channels as usize],
            spec,
            map,
            props,
            corked,
            piece: 0,
            most: 0,
            muted: false,
            since: candor_core::clock::now(),
            sent: 0,
            resampler: Resampler::new(spec.rate, spec.rate),
            ready: vec![],
            pairs: vec![],
        };
        r.set_attr(most, piece);
        r
    }

    pub fn set_attr(&mut self, most: u32, piece: u32) {
        let f = self.spec.frame() as u32;
        let usual = self.spec.bytes_for(100.0) as u32;
        self.most = (if most == u32::MAX { 4 << 20 } else { most.min(4 << 20) } / f * f).max(f);
        self.piece = (if piece == u32::MAX { usual } else { piece.min(self.most) } / f * f).max(f);
    }

    /// Hand over what the microphone heard.
    pub fn hear(&mut self, rate: u32, heard: &[f32], silent: bool) {
        if self.resampler.from() != rate || self.resampler.to() != self.spec.rate {
            self.resampler = Resampler::new(rate, self.spec.rate);
        }
        let v = self.volumes.iter().copied().max().unwrap_or(NORM) as f32 / NORM as f32;
        let g = if silent || self.muted { 0.0 } else { v.powi(3).min(4.0) };
        for p in heard.chunks_exact(2) {
            self.resampler.push(p[0] * g, p[1] * g);
        }
        self.pairs.clear();
        self.resampler.pull(self.resampler.can(0), &mut self.pairs);
        for p in self.pairs.chunks_exact(2) {
            for pos in &self.map {
                let v = match sides(*pos) {
                    (l, r) if l == r => (p[0] + p[1]) * 0.5,
                    (l, r) if l > r => p[0],
                    _ => p[1],
                };
                self.spec.format.write(v, &mut self.ready);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANY: Attr = Attr { most: u32::MAX, target: u32::MAX, first: 0, least: u32::MAX };

    fn stream(format: Format, channels: u8, rate: u32) -> Playback {
        let spec = Spec { format, channels, rate };
        Playback::new(0, 0, spec, usual_map(channels), vec![], ANY.settle(&spec), vec![NORM; channels as usize], false, false)
    }

    #[test]
    fn channels_go_where_they_belong() {
        let mut p = stream(Format::S16(End::Little), 2, 48_000);
        for _ in 0..1000 {
            p.queue.push(&[0, 0x40, 0, 0xE0]); // 0.5 and -0.25
        }
        assert!(p.wants());
        let mut out = vec![0.0; 1000];
        p.mix(48_000, 1.0, &mut out);
        assert_eq!(out[998..], [0.5, -0.25]);
        // only the left channel turned down, by half of what the ear says
        p.volumes = vec![NORM / 2, NORM];
        p.weigh();
        out.fill(0.0);
        p.mix(48_000, 1.0, &mut out);
        assert_eq!(out[998..], [0.0625, -0.25]);
        assert!(!p.wants());
        // one channel is for both ears; the middle of six as well
        let mut m = stream(Format::U8, 1, 48_000);
        m.queue.push(&[192; 100]);
        let mut out = vec![0.0; 200];
        m.mix(48_000, 0.5, &mut out);
        assert_eq!(out[198..], [0.25, 0.25]);
        let mut six = stream(Format::F32(End::Little), 6, 48_000);
        for _ in 0..100 {
            for c in 0..6 {
                six.queue.push(&(if c == 4 { 0.8f32 } else { 0.0 }).to_le_bytes());
            }
        }
        let mut out = vec![0.0; 200];
        six.mix(48_000, 1.0, &mut out);
        assert!(out[198] > 0.3 && out[198] == out[199], "{}", out[198]);
    }

    #[test]
    fn running_dry_gives_silence_and_volume_does_not_click() {
        let mut p = stream(Format::F32(End::Little), 1, 48_000);
        for _ in 0..960 {
            p.queue.push(&1f32.to_le_bytes());
        }
        let mut out = vec![0.0; 960];
        p.mix(48_000, 1.0, &mut out);
        let mut next = vec![0.0; 1920];
        p.mix(48_000, 0.0, &mut next);
        let jump = out[958..].iter().chain(&next).copied().collect::<Vec<_>>().chunks(2).map(|c| c[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(jump < 0.01, "{jump}");
        assert_eq!(next[1919], 0.0);
        assert_eq!(p.played, 960 * 4);
        assert!(p.loud.is_some());
    }

    #[test]
    fn what_was_heard_arrives_in_the_shape_that_was_asked_for() {
        let spec = Spec { format: Format::S16(End::Little), channels: 1, rate: 16_000 };
        let mut r = Recording::new(0, 0, spec, vec![0], vec![], (u32::MAX, u32::MAX), false);
        assert_eq!(r.piece, 3200);
        for _ in 0..100 {
            r.hear(48_000, &[0.5; 960], false);
        }
        // a second of sound, less what is still inside the resampler
        let n = r.ready.len() as i32 / 2;
        assert!((n - 16_000).abs() < 100, "{n}");
        let last = i16::from_le_bytes(r.ready[r.ready.len() - 2..].try_into().unwrap());
        assert!((last - 16_384).abs() < 10, "{last}");
        r.ready.clear();
        r.hear(48_000, &[0.5; 9600], true);
        assert!(r.ready[1000..].iter().all(|b| *b == 0));
    }
}
