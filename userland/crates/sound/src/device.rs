//! What sound is written to and read from: a device, or nothing at all.
//! Programs that play a film need a clock that ticks even on a PC without
//! any sound hardware, and so do tests.

use crate::alsa::Pcm;
use crate::cards::Place;
use std::io::{Result, Write};
use std::time::Instant;

pub enum Device {
    Real(Pcm),
    /// Takes what it is given and forgets it, at the right speed.
    Nowhere { rate: u32, began: Instant, moved: u64, keep: Option<std::fs::File> },
}

use Device::*;

fn since(began: &Instant, rate: u32) -> u64 {
    (began.elapsed().as_secs_f64() * rate as f64) as u64
}

impl Device {
    pub fn open(at: Option<Place>, play: bool, rate: u32) -> Result<Device> {
        match at {
            Some(p) => Pcm::open(p.card, p.device, play, rate).map(Real),
            None => Ok(Device::nowhere(rate, None)),
        }
    }

    /// `keep`: where to write down what would have been played.
    pub fn nowhere(rate: u32, keep: Option<std::fs::File>) -> Device {
        Nowhere { rate, began: Instant::now(), moved: 0, keep }
    }

    pub fn rate(&self) -> u32 {
        match self {
            Real(p) => p.rate,
            Nowhere { rate, .. } => *rate,
        }
    }

    /// Frames that fit.
    pub fn buffer(&self) -> usize {
        match self {
            Real(p) => p.buffer,
            Nowhere { rate, .. } => *rate as usize / 2,
        }
    }

    pub fn start(&mut self) -> Result<()> {
        match self {
            Real(p) => p.start(),
            Nowhere { began, .. } => {
                *began = Instant::now();
                Ok(())
            }
        }
    }

    /// Stop at once, and be ready to start again.
    pub fn stop(&mut self) {
        match self {
            Real(p) => p.stop(),
            Nowhere { moved, .. } => *moved = 0,
        }
    }

    /// Written and not yet played. An error if it ran dry.
    pub fn queued(&self) -> Result<usize> {
        match self {
            Real(p) => p.queued(),
            Nowhere { rate, began, moved, .. } => {
                moved.checked_sub(since(began, *rate)).map(|n| n as usize).ok_or(std::io::Error::from_raw_os_error(libc::EPIPE))
            }
        }
    }

    pub fn delay(&self) -> usize {
        match self {
            Real(p) => p.delay(),
            _ => self.queued().unwrap_or(0),
        }
    }

    pub fn write(&mut self, pairs: &[f32]) -> Result<()> {
        match self {
            Real(p) => p.write(pairs),
            Nowhere { moved, keep, .. } => {
                *moved += (pairs.len() / 2) as u64;
                if let Some(f) = keep {
                    let b: Vec<u8> = pairs.iter().flat_map(|v| v.to_le_bytes()).collect();
                    f.write_all(&b)?;
                }
                Ok(())
            }
        }
    }

    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<()> {
        match self {
            Real(p) => {
                // asking first is what notices that it has stopped
                p.queued()?;
                p.read(out)
            }
            Nowhere { rate, began, moved, .. } => {
                let now = since(began, *rate);
                // after a long sleep there is no point in catching up
                let n = (now - *moved).min(*rate as u64 / 2) as usize;
                *moved = now;
                out.resize(out.len() + n * 2, 0.0);
                Ok(())
            }
        }
    }
}
