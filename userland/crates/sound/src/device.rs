//! What sound is written to and read from: a device, or nothing at all.
//! Programs that play a film need a clock that ticks even on a PC without
//! any sound hardware, and so do tests.

use crate::air::{Call, Music};
use crate::alsa::Pcm;
use crate::cards::Place;
use std::cell::RefCell;
use std::io::{Result, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub enum Device {
    Real(Pcm),
    /// Headphones that are connected through the air, for music or for a call.
    /// The connection outlives the device.
    Music(Rc<RefCell<Music>>),
    Call(Rc<RefCell<Call>>),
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
            Self::Music(m) => m.borrow().rate(),
            Self::Call(c) => c.borrow().rate(),
            Nowhere { rate, .. } => *rate,
        }
    }

    /// Frames that fit.
    pub fn buffer(&self) -> usize {
        match self {
            Real(p) => p.buffer,
            _ => self.rate() as usize / 2,
        }
    }

    pub fn start(&mut self) -> Result<()> {
        match self {
            Real(p) => p.start(),
            Self::Music(m) => {
                m.borrow_mut().start();
                Ok(())
            }
            Self::Call(c) => {
                c.borrow_mut().start();
                Ok(())
            }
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
            Self::Music(m) => m.borrow_mut().stop(),
            Self::Call(c) => c.borrow_mut().stop(),
            Nowhere { moved, .. } => *moved = 0,
        }
    }

    /// Written and not yet played. An error if it ran dry.
    pub fn queued(&self) -> Result<usize> {
        match self {
            Real(p) => p.queued(),
            Self::Music(m) => m.borrow().queued(),
            Self::Call(c) => c.borrow().queued(),
            Nowhere { rate, began, moved, .. } => {
                moved.checked_sub(since(began, *rate)).map(|n| n as usize).ok_or(std::io::Error::from_raw_os_error(libc::EPIPE))
            }
        }
    }

    pub fn delay(&self) -> usize {
        match self {
            Real(p) => p.delay(),
            Self::Music(m) => m.borrow().delay(),
            _ => self.queued().unwrap_or(0),
        }
    }

    pub fn write(&mut self, pairs: &[f32]) -> Result<()> {
        match self {
            Real(p) => p.write(pairs),
            Self::Music(m) => {
                m.borrow_mut().write(pairs);
                Ok(())
            }
            Self::Call(c) => {
                c.borrow_mut().write(pairs);
                Ok(())
            }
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

    /// Hand over what is due, where somebody has to. Returns when to come back.
    pub fn pump(&mut self) -> Result<Duration> {
        match self {
            Self::Music(m) => m.borrow_mut().pump(),
            _ => Ok(Duration::from_secs(3600)),
        }
    }

    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<()> {
        match self {
            Self::Music(_) => Ok(()),
            Self::Call(c) => {
                c.borrow_mut().read(out);
                Ok(())
            }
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
