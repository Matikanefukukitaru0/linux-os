//! SBC, the way music travels to every pair of Bluetooth headphones: cut into
//! narrow bands, each written down only as exactly as it needs to be. And its
//! small brother mSBC, for speech in both directions.

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Mono,
    /// Two channels that have nothing to do with each other.
    Dual,
    Stereo,
    /// Sum and difference where that saves something.
    Joint,
}

/// What both sides have agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub rate: u32,
    pub mode: Mode,
    pub blocks: usize,
    pub bands: usize,
    /// Otherwise by signal to noise ratio alone.
    pub loudness: bool,
    /// The bits that the bands of one block share: the quality.
    pub pool: usize,
    /// mSBC, whose frames look a little different.
    pub speech: bool,
}

const RATES: [u32; 4] = [16_000, 32_000, 44_100, 48_000];
const MODES: [Mode; 4] = [Mode::Mono, Mode::Dual, Mode::Stereo, Mode::Joint];

/// Speech at 16 kHz.
pub const SPEECH: Setup = Setup { rate: 16_000, mode: Mode::Mono, blocks: 15, bands: 8, loudness: true, pool: 26, speech: true };

/// What we can do, in the words of the standard: 44.1 and 48 kHz, joint stereo
/// and everything else a device might insist on.
pub const ABILITIES: [u8; 4] = [0x3f, 0xff, 2, 53];

impl Setup {
    /// The best that a device can do, as it is written into the setup that
    /// is sent to it. None if it offers nothing we know.
    pub fn choose(theirs: &[u8]) -> Option<[u8; 4]> {
        let [a, b, low, high] = *theirs.first_chunk::<4>()?;
        // 44.1 kHz first, as most music is made that way and needs no change then
        let rate = [0x20, 0x10].into_iter().find(|r| a & r != 0)?;
        let mode = [0x01, 0x02, 0x04, 0x08].into_iter().find(|m| a & m != 0)?;
        let blocks = [0x10, 0x20, 0x40, 0x80].into_iter().find(|n| b & n != 0)?;
        let bands = [0x04, 0x08].into_iter().find(|n| b & n != 0)?;
        let by = [0x01, 0x02].into_iter().find(|n| b & n != 0)?;
        // what the standard calls high quality
        let best = match (rate, mode) {
            (0x20, 0x01 | 0x02) => 53,
            (_, 0x01 | 0x02) => 51,
            (0x20, _) => 31,
            _ => 29,
        };
        let high = high.min(best);
        (low <= high).then_some([rate | mode, blocks | bands | by, low.max(2), high])
    }

    /// Back from what was agreed on.
    pub fn from_config(c: &[u8]) -> Option<Setup> {
        let [a, b, _, high] = *c.first_chunk::<4>()?;
        Some(Setup {
            rate: match a & 0xf0 {
                0x20 => 44_100,
                0x10 => 48_000,
                0x40 => 32_000,
                0x80 => 16_000,
                _ => return None,
            },
            mode: match a & 0x0f {
                1 => Mode::Joint,
                2 => Mode::Stereo,
                4 => Mode::Dual,
                8 => Mode::Mono,
                _ => return None,
            },
            blocks: match b & 0xf0 {
                0x10 => 16,
                0x20 => 12,
                0x40 => 8,
                0x80 => 4,
                _ => return None,
            },
            bands: match b & 0x0c {
                4 => 8,
                8 => 4,
                _ => return None,
            },
            loudness: match b & 0x03 {
                1 => true,
                2 => false,
                _ => return None,
            },
            pool: high as usize,
            speech: false,
        })
    }

    pub fn channels(&self) -> usize {
        if self.mode == Mode::Mono { 1 } else { 2 }
    }

    /// Moments of sound in one frame.
    pub fn moments(&self) -> usize {
        self.blocks * self.bands
    }

    /// Bytes of one frame.
    pub fn bytes(&self) -> usize {
        let (n, c) = (self.bands, self.channels());
        let samples = match self.mode {
            Mode::Mono | Mode::Dual => self.blocks * c * self.pool,
            Mode::Stereo => self.blocks * self.pool,
            Mode::Joint => n + self.blocks * self.pool,
        };
        4 + (4 * n * c) / 8 + samples.div_ceil(8)
    }

    /// How many bits each band of each channel gets.
    fn shares(&self, scale: &[[u32; 8]; 2]) -> [[u32; 8]; 2] {
        let mut bits = [[0; 8]; 2];
        if matches!(self.mode, Mode::Mono | Mode::Dual) {
            for c in 0..self.channels() {
                self.share(&scale[c..=c], &mut bits[c..=c]);
            }
        } else {
            self.share(scale, &mut bits);
        }
        bits
    }

    fn share(&self, scale: &[[u32; 8]], bits: &mut [[u32; 8]]) {
        const SMALL: [[i32; 4]; 4] = [[-1, 0, 0, 0], [-2, 0, 0, 1], [-2, 0, 0, 1], [-2, 0, 0, 1]];
        const LARGE: [[i32; 8]; 4] = [[-2, 0, 0, 0, 0, 0, 0, 1], [-3, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2]];
        let r = RATES.iter().position(|r| *r == self.rate).unwrap_or(2);
        let (n, pool) = (self.bands, self.pool as i32);
        let mut need = [[0i32; 8]; 2];
        for (need, scale) in need.iter_mut().zip(scale) {
            for b in 0..n {
                let s = scale[b] as i32;
                need[b] = if !self.loudness {
                    s
                } else if s == 0 {
                    -5
                } else {
                    let l = s - if n == 4 { SMALL[r][b] } else { LARGE[r][b] };
                    if l > 0 { l / 2 } else { l }
                };
            }
        }
        // band by band, and within a band the left channel first
        let places: Vec<(usize, usize)> = (0..n).flat_map(|b| (0..scale.len()).map(move |c| (c, b))).collect();
        let most = places.iter().map(|(c, b)| need[*c][*b]).max().unwrap_or(0);
        let (mut count, mut more, mut slice) = (0, 0, most + 1);
        loop {
            slice -= 1;
            count += more;
            more = 0;
            for (c, b) in &places {
                let x = need[*c][*b];
                if x > slice + 1 && x < slice + 16 {
                    more += 1;
                } else if x == slice + 1 {
                    more += 2;
                }
            }
            if count + more >= pool {
                break;
            }
        }
        if count + more == pool {
            count += more;
            slice -= 1;
        }
        for (c, b) in &places {
            let x = need[*c][*b];
            bits[*c][*b] = if x < slice + 2 { 0 } else { (x - slice).min(16) as u32 };
        }
        for (c, b) in &places {
            if count >= pool {
                return;
            }
            let g = &mut bits[*c][*b];
            if (2..16).contains(g) {
                *g += 1;
                count += 1;
            } else if need[*c][*b] == slice + 1 && pool > count + 1 {
                *g = 2;
                count += 2;
            }
        }
        for (c, b) in &places {
            if count >= pool {
                return;
            }
            if bits[*c][*b] < 16 {
                bits[*c][*b] += 1;
                count += 1;
            }
        }
    }
}

/// The filter that cuts sound into bands, from the standard.
#[rustfmt::skip]
const WINDOW4: [f32; 40] = [
    0.0, 5.36548976e-4, 1.49188357e-3, 2.73370904e-3, 3.83720193e-3, 3.89205149e-3, 1.86581691e-3, -3.06012286e-3,
    1.09137620e-2, 2.04385087e-2, 2.88757392e-2, 3.21939290e-2, 2.58767811e-2, 6.13245186e-3, -2.88217274e-2, -7.76463494e-2,
    1.35593274e-1, 1.94987841e-1, 2.46636662e-1, 2.81828203e-1, 2.94315332e-1, 2.81828203e-1, 2.46636662e-1, 1.94987841e-1,
    -1.35593274e-1, -7.76463494e-2, -2.88217274e-2, 6.13245186e-3, 2.58767811e-2, 3.21939290e-2, 2.88757392e-2, 2.04385087e-2,
    -1.09137620e-2, -3.06012286e-3, 1.86581691e-3, 3.89205149e-3, 3.83720193e-3, 2.73370904e-3, 1.49188357e-3, 5.36548976e-4,
];
#[rustfmt::skip]
const WINDOW8: [f32; 80] = [
    0.0, 1.56575398e-4, 3.43256425e-4, 5.54620202e-4, 8.23919506e-4, 1.13992507e-3, 1.47640169e-3, 1.78371725e-3,
    2.01182542e-3, 2.10371989e-3, 1.99454554e-3, 1.61656283e-3, 9.02154502e-4, -1.78805361e-4, -1.64973098e-3, -3.49717454e-3,
    5.65949473e-3, 8.02941163e-3, 1.04584443e-2, 1.27472335e-2, 1.46525263e-2, 1.59045603e-2, 1.62208471e-2, 1.53184106e-2,
    1.29371806e-2, 8.85757540e-3, 2.92408442e-3, -4.91578024e-3, -1.46404076e-2, -2.61098752e-2, -3.90751381e-2, -5.31873032e-2,
    6.79989431e-2, 8.29847578e-2, 9.75753918e-2, 1.11196689e-1, 1.23264548e-1, 1.33264415e-1, 1.40753505e-1, 1.45389847e-1,
    1.46955068e-1, 1.45389847e-1, 1.40753505e-1, 1.33264415e-1, 1.23264548e-1, 1.11196689e-1, 9.75753918e-2, 8.29847578e-2,
    -6.79989431e-2, -5.31873032e-2, -3.90751381e-2, -2.61098752e-2, -1.46404076e-2, -4.91578024e-3, 2.92408442e-3, 8.85757540e-3,
    1.29371806e-2, 1.53184106e-2, 1.62208471e-2, 1.59045603e-2, 1.46525263e-2, 1.27472335e-2, 1.04584443e-2, 8.02941163e-3,
    -5.65949473e-3, -3.49717454e-3, -1.64973098e-3, -1.78805361e-4, 9.02154502e-4, 1.61656283e-3, 1.99454554e-3, 2.10371989e-3,
    2.01182542e-3, 1.78371725e-3, 1.47640169e-3, 1.13992507e-3, 8.23919506e-4, 5.54620202e-4, 3.43256425e-4, 1.56575398e-4,
];

fn window(bands: usize) -> &'static [f32] {
    if bands == 4 { &WINDOW4 } else { &WINDOW8 }
}

/// The cosines, for one band after the other.
fn cosines(bands: usize, shift: f32) -> Vec<f32> {
    let m = bands as f32;
    (0..bands).flat_map(|k| (0..2 * bands).map(move |i| ((k as f32 + 0.5) * (i as f32 + shift * m / 2.0) * PI / m).cos())).collect()
}

/// The check over the frame's head: not over all of it, and not always whole
/// bytes.
fn check(b: &[u8], bits: usize) -> u8 {
    let mut c = 0x0fu8;
    for i in 0..bits {
        let bit = b[i / 8] >> (7 - i % 8) & 1;
        let top = c >> 7 ^ bit;
        c <<= 1;
        if top == 1 {
            c ^= 0x1d;
        }
    }
    c
}

struct Pen<'a> {
    out: &'a mut Vec<u8>,
    held: u32,
    bits: u32,
}

impl Pen<'_> {
    fn put(&mut self, value: u32, bits: u32) {
        self.held = self.held << bits | value;
        self.bits += bits;
        while self.bits >= 8 {
            self.bits -= 8;
            self.out.push((self.held >> self.bits) as u8);
        }
    }

    fn end(self) {
        if self.bits > 0 {
            self.out.push((self.held << (8 - self.bits)) as u8);
        }
    }
}

pub struct Encoder {
    pub setup: Setup,
    cos: Vec<f32>,
    /// The latest sound of each channel, newest first, from `at` on. Longer
    /// than it needs to be, so that it seldom has to be moved.
    past: [Vec<f32>; 2],
    at: usize,
}

const ROOM: usize = 1024;

impl Encoder {
    pub fn new(setup: Setup) -> Encoder {
        Encoder { setup, cos: cosines(setup.bands, -1.0), past: [vec![0.0; ROOM], vec![0.0; ROOM]], at: ROOM - 10 * setup.bands }
    }

    /// One frame. `pairs` holds left and right in turn, between -1 and 1; in
    /// mono only the left counts.
    pub fn frame(&mut self, pairs: &[f32], out: &mut Vec<u8>) {
        let s = self.setup;
        let (n, channels) = (s.bands, s.channels());
        debug_assert_eq!(pairs.len(), s.moments() * 2);
        let mut bands = [[[0f32; 8]; 2]; 16];
        for (block, input) in bands.iter_mut().zip(pairs.chunks_exact(2 * n)) {
            if self.at < n {
                let to = ROOM - 10 * n;
                for p in &mut self.past {
                    p.copy_within(self.at..self.at + 9 * n, to + n);
                }
                self.at = to + n;
            }
            self.at -= n;
            for c in 0..channels {
                let past = &mut self.past[c][self.at..self.at + 10 * n];
                for i in 0..n {
                    past[i] = input[(n - 1 - i) * 2 + c] * 32768.0;
                }
                let mut y = [0f32; 16];
                for (j, (p, w)) in past.chunks_exact(2 * n).zip(window(n).chunks_exact(2 * n)).enumerate() {
                    let _ = j;
                    for i in 0..2 * n {
                        y[i] += p[i] * w[i];
                    }
                }
                for (k, cos) in self.cos.chunks_exact(2 * n).enumerate() {
                    block[c][k] = cos.iter().zip(&y).map(|(a, b)| a * b).sum();
                }
            }
        }
        let bands = &mut bands[..s.blocks];

        // the smallest power of two that all values of a band fit under
        let scale_of = |most: f32| (0..15).find(|s| most < (2u32 << s) as f32).unwrap_or(15);
        let most = |bands: &[[[f32; 8]; 2]], f: &dyn Fn(&[[f32; 8]; 2]) -> f32| bands.iter().map(|b| f(b).abs()).fold(0.0, f32::max);
        let mut scale = [[0u32; 8]; 2];
        for c in 0..channels {
            for k in 0..n {
                scale[c][k] = scale_of(most(bands, &|b| b[c][k]));
            }
        }
        let mut joined = 0u32;
        if s.mode == Mode::Joint {
            // never the last band
            for k in 0..n - 1 {
                let sum = scale_of(most(bands, &|b| (b[0][k] + b[1][k]) / 2.0));
                let difference = scale_of(most(bands, &|b| (b[0][k] - b[1][k]) / 2.0));
                if sum + difference < scale[0][k] + scale[1][k] {
                    joined |= 1 << (n - 1 - k);
                    (scale[0][k], scale[1][k]) = (sum, difference);
                    for b in bands.iter_mut() {
                        (b[0][k], b[1][k]) = ((b[0][k] + b[1][k]) / 2.0, (b[0][k] - b[1][k]) / 2.0);
                    }
                }
            }
        }
        let bits = s.shares(&scale);

        let from = out.len();
        if s.speech {
            out.extend([0xad, 0, 0, 0]);
        } else {
            let place = |v: &[u32], x: u32| v.iter().position(|y| *y == x).unwrap_or(0) as u8;
            let mode = MODES.iter().position(|m| *m == s.mode).unwrap_or(0) as u8;
            let form = place(&RATES, s.rate) << 6 | ((s.blocks / 4 - 1) as u8) << 4 | mode << 2 | (!s.loudness as u8) << 1 | (n == 8) as u8;
            out.extend([0x9c, form, s.pool as u8, 0]);
        }
        let mut pen = Pen { out, held: 0, bits: 0 };
        if s.mode == Mode::Joint {
            pen.put(joined, n as u32);
        }
        for scale in &scale[..channels] {
            scale[..n].iter().for_each(|s| pen.put(*s, 4));
        }
        for b in bands.iter() {
            for c in 0..channels {
                for k in 0..n {
                    let g = bits[c][k];
                    if g > 0 {
                        let levels = ((1u32 << g) - 1) as f32;
                        let v = (b[c][k] / (2u32 << scale[c][k]) as f32 + 1.0) * levels / 2.0;
                        pen.put((v.max(0.0) as u32).min((1 << g) - 1), g);
                    }
                }
            }
        }
        pen.end();
        let covered = if s.mode == Mode::Joint { n } else { 0 } + 4 * n * channels;
        let mut head = vec![out[from + 1], out[from + 2]];
        head.extend(&out[from + 4..from + 4 + covered.div_ceil(8)]);
        out[from + 3] = check(&head, 16 + covered);
        out.resize(from + s.bytes(), 0);
    }
}

pub struct Decoder {
    cos: Vec<f32>,
    /// What the filter remembers of each channel, newest first.
    past: [Vec<f32>; 2],
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { cos: vec![], past: [vec![], vec![]] }
    }

    /// Where the first frame in there begins and how it is made. Nothing but
    /// a frame that is whole and passes its check counts.
    pub fn find(b: &[u8]) -> Option<(usize, Setup)> {
        (0..b.len()).find_map(|at| read_head(&b[at..]).map(|s| (at, s)))
    }

    /// Take a frame apart, and append its sound as pairs.
    pub fn frame(&mut self, b: &[u8], out: &mut Vec<f32>) -> Option<usize> {
        let s = read_head(b)?;
        let (n, channels) = (s.bands, s.channels());
        if self.cos.len() != 2 * n * n {
            // the way back looks at the same cosines from the other side
            self.cos = cosines(n, 1.0);
            self.past = [vec![0.0; 20 * n], vec![0.0; 20 * n]];
        }
        let mut at = 32;
        let mut take = |bits: u32| {
            (0..bits).fold(0u32, |v, _| {
                let bit = b[at / 8] >> (7 - at % 8) & 1;
                at += 1;
                v << 1 | bit as u32
            })
        };
        let joined = if s.mode == Mode::Joint { take(n as u32) } else { 0 };
        let mut scale = [[0u32; 8]; 2];
        for scale in &mut scale[..channels] {
            scale[..n].iter_mut().for_each(|s| *s = take(4));
        }
        let bits = s.shares(&scale);
        for _ in 0..s.blocks {
            let mut bands = [[0f32; 8]; 2];
            for c in 0..channels {
                for k in 0..n {
                    let g = bits[c][k];
                    if g > 0 {
                        let levels = ((1u32 << g) - 1) as f32;
                        bands[c][k] = ((take(g) as f32 * 2.0 + 1.0) / levels - 1.0) * (2u32 << scale[c][k]) as f32;
                    }
                }
            }
            for k in 0..n {
                if joined >> (n - 1 - k) & 1 == 1 {
                    (bands[0][k], bands[1][k]) = (bands[0][k] + bands[1][k], bands[0][k] - bands[1][k]);
                }
            }
            let from = out.len();
            out.resize(from + 2 * n, 0.0);
            for c in 0..channels {
                let v = &mut self.past[c];
                v.copy_within(0..18 * n, 2 * n);
                for (i, v) in v[..2 * n].iter_mut().enumerate() {
                    *v = (0..n).map(|k| self.cos[k * 2 * n + i] * bands[c][k]).sum();
                }
                let w = window(n);
                for j in 0..n {
                    let sum: f32 = (0..5).map(|i| v[i * 4 * n + j] * w[i * 2 * n + j] + v[i * 4 * n + 3 * n + j] * w[i * 2 * n + n + j]).sum();
                    out[from + 2 * j + c] = -sum * n as f32 / 32768.0;
                }
            }
            if channels == 1 {
                for p in out[from..].chunks_exact_mut(2) {
                    p[1] = p[0];
                }
            }
        }
        Some(s.bytes())
    }
}

fn read_head(b: &[u8]) -> Option<Setup> {
    let h = b.first_chunk::<4>()?;
    let s = match h[0] {
        0xad => SPEECH,
        0x9c => {
            let f = h[1];
            Setup {
                rate: RATES[(f >> 6) as usize],
                blocks: ((f >> 4 & 3) as usize + 1) * 4,
                mode: MODES[(f >> 2 & 3) as usize],
                loudness: f & 2 == 0,
                bands: if f & 1 == 1 { 8 } else { 4 },
                pool: h[2] as usize,
                speech: false,
            }
        }
        _ => return None,
    };
    let most = s.bands * if matches!(s.mode, Mode::Stereo | Mode::Joint) { 32 } else { 16 };
    if s.pool < 2 || s.pool > most || b.len() < s.bytes() {
        return None;
    }
    let covered = if s.mode == Mode::Joint { s.bands } else { 0 } + 4 * s.bands * s.channels();
    let mut head = vec![h[1], h[2]];
    head.extend(&b[4..4 + covered.div_ceil(8)]);
    (check(&head, 16 + covered) == h[3]).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(setup: Setup, seconds: f32) -> Vec<f32> {
        let n = (setup.rate as f32 * seconds) as usize / setup.moments() * setup.moments();
        let wave = |i: usize, hz: f32| (i as f32 * hz * 2.0 * PI / setup.rate as f32).sin();
        (0..n).flat_map(|i| [0.4 * wave(i, 440.0) + 0.2 * wave(i, 3150.0), 0.5 * wave(i, 1000.0)]).collect()
    }

    /// How far what comes back is from what went in, in decibels below it.
    fn quality(setup: Setup) -> f32 {
        let sound = tone(setup, 0.5);
        let mut e = Encoder::new(setup);
        let mut b = vec![];
        for f in sound.chunks_exact(setup.moments() * 2) {
            let from = b.len();
            e.frame(f, &mut b);
            assert_eq!(b.len() - from, setup.bytes());
        }
        let (mut d, mut back, mut at) = (Decoder::new(), vec![], 0);
        while at < b.len() {
            at += d.frame(&b[at..], &mut back).expect("a whole frame");
        }
        assert_eq!(back.len(), sound.len());
        // both filters together are this late
        let late = (9 * setup.bands + 1) * 2;
        let (mut noise, mut signal) = (0f32, 0f32);
        for c in 0..setup.channels() {
            for i in (2000 + c..sound.len() - late).step_by(2) {
                noise += (back[i + late] - sound[i]).powi(2);
                signal += sound[i].powi(2);
            }
        }
        10.0 * (signal / noise).log10()
    }

    #[test]
    fn what_goes_in_comes_out() {
        let music = Setup::from_config(&Setup::choose(&[0xff, 0xff, 2, 53]).unwrap()).unwrap();
        assert_eq!((music.rate, music.mode, music.pool, music.bytes()), (44_100, Mode::Joint, 53, 119));
        assert!(quality(music) > 40.0, "{}", quality(music));
        assert!(quality(SPEECH) > 15.0, "{}", quality(SPEECH));
        assert_eq!((SPEECH.bytes(), SPEECH.moments()), (57, 120));
        for (mode, pool) in [(Mode::Mono, 31), (Mode::Dual, 31), (Mode::Stereo, 53)] {
            for (bands, blocks, loudness) in [(4, 16, true), (8, 12, false), (8, 4, true)] {
                let s = Setup { rate: 48_000, mode, blocks, bands, loudness, pool, speech: false };
                assert!(quality(s) > 25.0, "{s:?}: {}", quality(s));
            }
        }
    }

    #[test]
    fn agreeing_on_something() {
        // cheap ones with less than the best
        let c = Setup::choose(&[0x21, 0x15, 2, 35]).unwrap();
        assert_eq!(c, [0x21, 0x15, 2, 35]);
        // 48 kHz only
        assert_eq!(Setup::choose(&[0x1f, 0xff, 2, 60]).unwrap()[0], 0x11);
        assert_eq!(Setup::choose(&[0x80, 0xff, 2, 53]), None);
        assert_eq!(Setup::choose(&[0xff]), None);
    }

    #[test]
    fn broken_frames_are_noticed() {
        let mut b = vec![];
        let mut e = Encoder::new(SPEECH);
        e.frame(&[0.1; 240], &mut b);
        assert_eq!(Decoder::find(&[&[1, 2, 0xad], &b[..]].concat()).map(|f| f.0), Some(3));
        b[5] ^= 0x10;
        assert!(Decoder::new().frame(&b, &mut vec![]).is_none());
        assert!(Decoder::find(&b[..20]).is_none());
    }
}
