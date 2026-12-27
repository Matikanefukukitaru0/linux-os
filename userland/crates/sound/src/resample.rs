//! From one sampling rate to another. Every sample that comes out is a
//! weighted sum of the ones around it that went in; the weights are a sinc
//! under a Kaiser window, worked out once for 256 positions between two
//! samples and blended for what lies between those.

const PHASES: usize = 256;
const TAPS: usize = 48;

pub struct Resampler {
    from: u32,
    to: u32,
    taps: usize,
    /// `PHASES + 1` rows of `taps` weights. Empty if there is nothing to do.
    table: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
    /// How far past `left[0]` the next sample lies, in units of 1/`to`.
    at: u64,
}

fn bessel(x: f64) -> f64 {
    let (mut sum, mut term, q) = (1.0, 1.0, x * x / 4.0);
    for k in 1..40 {
        term *= q / (k * k) as f64;
        sum += term;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        let mut r = Resampler { from, to, taps: 0, table: vec![], left: vec![], right: vec![], at: 0 };
        if from == to {
            return r;
        }
        // Going down, more of the high end has to go, and that takes longer.
        let ratio = (from as f64 / to as f64).max(1.0);
        r.taps = ((TAPS as f64 * ratio).ceil() as usize).next_multiple_of(8).min(1024);
        let cut = 0.93 / ratio;
        let (half, beta) = (r.taps as f64 / 2.0, 7.0);
        r.table.reserve((PHASES + 1) * r.taps);
        for p in 0..=PHASES {
            let shift = p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..r.taps)
                .map(|i| {
                    // the point in question lies `shift` after sample taps/2 - 1
                    let x = i as f64 - (half - 1.0) - shift;
                    let w = 1.0 - (x / half).powi(2);
                    let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x * cut).sin() / (std::f64::consts::PI * x * cut) };
                    if w <= 0.0 { 0.0 } else { sinc * cut * bessel(beta * w.sqrt()) / bessel(beta) }
                })
                .collect();
            // so that a steady level stays exactly that
            let sum: f64 = row.iter().sum();
            r.table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        r.reset();
        r
    }

    /// Start afresh, as if there had been silence before.
    pub fn reset(&mut self) {
        self.at = 0;
        for side in [&mut self.left, &mut self.right] {
            side.clear();
            side.resize((self.taps / 2).saturating_sub(1), 0.0);
        }
    }

    pub fn from(&self) -> u32 {
        self.from
    }

    pub fn to(&self) -> u32 {
        self.to
    }

    /// How many more samples have to go in before `n` can come out.
    pub fn need(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let all = if self.table.is_empty() { n } else { ((self.at + (n as u64 - 1) * self.from as u64) / self.to as u64) as usize + self.taps };
        all.saturating_sub(self.left.len())
    }

    /// How many can come out if this many more go in.
    pub fn can(&self, more: usize) -> usize {
        let have = self.left.len() + more;
        if self.table.is_empty() || have < self.taps {
            return if self.table.is_empty() { have } else { 0 };
        }
        let end = (have - self.taps + 1) as u64 * self.to as u64;
        end.checked_sub(self.at + 1).map_or(0, |d| (d / self.from as u64) as usize + 1)
    }

    /// Seconds of sound inside.
    pub fn held(&self) -> f64 {
        self.left.len().saturating_sub(self.taps / 2) as f64 / self.from as f64
    }

    pub fn push(&mut self, l: f32, r: f32) {
        self.left.push(l);
        self.right.push(r);
    }

    /// Append `n` pairs of samples. `need(n)` has to have gone in before.
    pub fn pull(&mut self, n: usize, out: &mut Vec<f32>) {
        if self.table.is_empty() {
            for (l, r) in self.left.drain(..n).zip(self.right.drain(..n)) {
                out.extend([l, r]);
            }
            return;
        }
        for _ in 0..n {
            let i = (self.at / self.to as u64) as usize;
            let p = (self.at % self.to as u64) as f32 / self.to as f32 * PHASES as f32;
            let (row, blend) = (p as usize, p.fract());
            let (a, b) = self.table[row * self.taps..(row + 2) * self.taps].split_at(self.taps);
            out.extend([sum(&self.left[i..i + self.taps], a, b, blend), sum(&self.right[i..i + self.taps], a, b, blend)]);
            self.at += self.from as u64;
        }
        let used = ((self.at / self.to as u64) as usize).min(self.left.len());
        self.left.drain(..used);
        self.right.drain(..used);
        self.at -= used as u64 * self.to as u64;
    }
}

/// In steps of eight, which the compiler turns into two vector operations.
#[inline]
fn sum(x: &[f32], a: &[f32], b: &[f32], blend: f32) -> f32 {
    let mut s = [0f32; 8];
    for ((x, a), b) in x.chunks_exact(8).zip(a.chunks_exact(8)).zip(b.chunks_exact(8)) {
        for k in 0..8 {
            s[k] += x[k] * (a[k] + (b[k] - a[k]) * blend);
        }
    }
    s.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Play a sine through and compare with the sine at the new rate.
    /// Returns the error in dB below full scale.
    fn error(from: u32, to: u32, hz: f64) -> f64 {
        let mut r = Resampler::new(from, to);
        let (mut i, mut out) = (0u64, vec![]);
        for n in [1usize, 7, 480, 333, 2000, 64, 4000] {
            for _ in 0..r.need(n) {
                let v = (TAU * hz * i as f64 / from as f64).sin() as f32 * 0.5;
                r.push(v, -v);
                i += 1;
            }
            r.pull(n, &mut out);
        }
        assert_eq!(out.len(), 2 * 6885);
        let worst = out.chunks(2).enumerate().skip(200).map(|(k, p)| {
            assert_eq!(p[0], -p[1]);
            (p[0] as f64 - 0.5 * (TAU * hz * k as f64 / to as f64).sin()).abs()
        });
        20.0 * worst.fold(1e-9, f64::max).log10()
    }

    #[test]
    fn tones_come_out_as_they_went_in() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (8000, 48_000), (96_000, 48_000), (192_000, 44_100), (22_050, 48_000), (48_000, 47_999)] {
            for hz in [60.0, 440.0, 3000.0] {
                let e = error(from, to, hz);
                assert!(e < -72.0, "{from} to {to} at {hz}: {e:.0} dB");
            }
        }
        assert!(error(44_100, 48_000, 15_000.0) < -60.0);
        assert!(error(48_000, 48_000, 440.0) < -120.0);
    }

    #[test]
    fn need_and_can_agree() {
        for (from, to) in [(44_100, 48_000), (96_000, 44_100), (8000, 48_000), (48_000, 48_000)] {
            let mut r = Resampler::new(from, to);
            let mut out = vec![];
            for n in [1usize, 5, 700, 33, 2, 1024] {
                let need = r.need(n);
                assert!(r.can(need) >= n && (need == 0 || r.can(need - 1) < n), "{from} {to} {n}");
                (0..need).for_each(|_| r.push(0.0, 0.0));
                r.pull(n, &mut out);
            }
        }
    }

    #[test]
    fn what_the_new_rate_cannot_hold_is_gone() {
        // 30 kHz would turn into an audible 18 kHz
        let mut r = Resampler::new(96_000, 48_000);
        let mut out = vec![];
        for i in 0..r.need(4000) {
            let v = (TAU * 30_000.0 * i as f64 / 96_000.0).sin() as f32;
            r.push(v, v);
        }
        r.pull(4000, &mut out);
        let peak = out[1000..].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.001, "{peak}");
    }
}
