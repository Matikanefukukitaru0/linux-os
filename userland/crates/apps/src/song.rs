//! Sound files: what they say about themselves, and what is in them.

use candor_core::pulse::{sides, usual_map};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::Error;
use symphonia::core::formats::{probe::Hint, FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataRevision, StandardTag};
use symphonia::core::units::{Time, Timestamp};

pub const KINDS: &[&str] = &["mp3", "flac", "ogg", "oga", "wav", "m4a", "aac", "aif", "aiff"];

/// What a file says about itself.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct About {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Which one on the album, and on which disc.
    pub number: Option<(u32, u32)>,
    pub seconds: Option<f64>,
}

pub struct Song {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    /// Seconds in one unit of the file's own clock.
    unit: f64,
    pub about: About,
    pub cover: Option<Box<[u8]>>,
    pub rate: u32,
    /// Decoded, but not asked for yet: left, right, left, right…
    ready: VecDeque<f32>,
    /// After a jump: everything before this moment is not wanted.
    from: Option<f64>,
    ended: bool,
}

/// Something in the words of whoever wants to hear it.
fn words(e: Error, path: &Path) -> String {
    let head = std::fs::File::open(path).ok().and_then(|f| {
        use std::io::Read;
        let mut b = vec![];
        f.take(200).read_to_end(&mut b).ok().map(|_| b)
    });
    match (e, head) {
        (_, Some(b)) if b.is_empty() => "The file is empty.".into(),
        (Error::IoError(e), None) => format!("The file could not be read: {e}"),
        (_, Some(b)) if b.windows(8).any(|w| w == b"OpusHead") => "It is in the Opus format, which this player does not know. A browser plays it.".into(),
        (_, Some(b)) if b.starts_with(&[0x30, 0x26, 0xb2, 0x75]) => "It is in the Windows Media format, which this player does not know.".into(),
        (Error::Unsupported(_), _) => "This player does not know what is in it. It plays MP3, FLAC, Ogg Vorbis, WAV, AIFF, and M4A with AAC or Apple Lossless.".into(),
        (Error::IoError(e), _) if e.kind() != std::io::ErrorKind::UnexpectedEof => format!("The file could not be read: {e}"),
        _ => "The file is damaged, or is no sound file.".into(),
    }
}

fn collect(m: &MetadataRevision, a: &mut About, cover: &mut Option<Box<[u8]>>) {
    let all = m.media.tags.iter().chain(m.per_track.iter().flat_map(|t| &t.metadata.tags));
    let (mut number, mut disc, mut whose) = (None, 1, None);
    for t in all.filter_map(|t| t.std.as_ref()) {
        let text = |s: &std::sync::Arc<String>| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        match t {
            StandardTag::TrackTitle(s) => a.title = text(s).or(a.title.take()),
            StandardTag::Artist(s) => a.artist = text(s).or(a.artist.take()),
            StandardTag::AlbumArtist(s) => whose = text(s),
            StandardTag::Album(s) => a.album = text(s).or(a.album.take()),
            StandardTag::TrackNumber(n) => number = Some(*n as u32),
            StandardTag::DiscNumber(n) => disc = *n as u32,
            _ => {}
        }
    }
    a.artist = a.artist.take().or(whose);
    a.number = number.map(|n| (disc, n)).or(a.number);
    if let Some(v) = m.media.visuals.first().or(m.per_track.iter().find_map(|t| t.metadata.visuals.first())) {
        *cover = Some(v.data.clone());
    }
}

fn length(t: &Track, rate: Option<u32>) -> Option<f64> {
    let by_clock = t.time_base.zip(t.duration).and_then(|(b, d)| b.calc_duration(d)).map(|t| t.as_secs_f64());
    by_clock.or(t.num_frames.zip(rate).map(|(n, r)| n as f64 / r as f64)).filter(|s| *s > 0.0)
}

impl Song {
    pub fn open(path: &Path) -> Result<Song, String> {
        let say = |e| words(e, path);
        let file = std::fs::File::open(path).map_err(|e| format!("The file could not be opened: {e}"))?;
        let source = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(e) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(e);
        }
        let mut format = symphonia::default::get_probe().probe(&hint, source, Default::default(), Default::default()).map_err(say)?;
        let mut about = About::default();
        let mut cover = None;
        {
            let mut m = format.metadata();
            while let Some(r) = m.current() {
                collect(r, &mut about, &mut cover);
                if m.pop().is_none() {
                    break;
                }
            }
        }
        let nothing = || Error::Unsupported("no sound");
        let track = format.first_track_known_codec(TrackType::Audio).or(format.first_track(TrackType::Audio)).ok_or_else(nothing).map_err(say)?;
        let p = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(nothing).map_err(say)?;
        let decoder = symphonia::default::get_codecs().make_audio_decoder(p, &Default::default()).map_err(say)?;
        let rate = p.sample_rate;
        about.seconds = length(track, rate);
        let unit = track.time_base.and_then(|b| b.calc_time(Timestamp::new(1_000_000))).map_or(1.0 / rate.unwrap_or(48_000) as f64, |t| t.as_secs_f64() / 1e6);
        let mut s = Song { path: path.into(), track: track.id, unit, format, decoder, about, cover, rate: rate.unwrap_or(0), ready: VecDeque::new(), from: None, ended: false };
        // Only now is it certain that it can be played, and how fast.
        while s.ready.is_empty() && !s.ended {
            s.more().map_err(say)?;
        }
        if s.rate == 0 || s.ready.is_empty() {
            return Err("There is no sound in this file.".into());
        }
        Ok(s)
    }

    /// Decode the next bit.
    fn more(&mut self) -> Result<(), Error> {
        let packet = match self.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.ended = true;
                return Ok(());
            }
            // cut off in the middle: what is there is worth hearing
            Err(e) => {
                self.ended = true;
                return if self.ready.is_empty() && self.rate == 0 { Err(e) } else { Ok(()) };
            }
        };
        if packet.track_id != self.track {
            return Ok(());
        }
        let sound = match self.decoder.decode(&packet) {
            Ok(b) => b,
            Err(Error::DecodeError(_) | Error::IoError(_)) => return Ok(()), // a scratch
            Err(e) => {
                self.ended = true;
                return Err(e);
            }
        };
        let n = sound.num_planes();
        if n == 0 || sound.frames() == 0 {
            return Ok(());
        }
        self.rate = sound.spec().rate();
        let mut samples: Vec<f32> = vec![];
        sound.copy_to_vec_interleaved(&mut samples);
        let mut skip = 0;
        if let Some(from) = self.from {
            let at = packet.pts.get() as f64 * self.unit;
            skip = (((from - at) * self.rate as f64).max(0.0) as usize).min(samples.len() / n);
            if skip * n < samples.len() {
                self.from = None;
            }
        }
        let samples = &samples[skip * n..];
        match n {
            1 => self.ready.extend(samples.iter().flat_map(|v| [*v, *v])),
            2 => self.ready.extend(samples),
            _ => {
                let to: Vec<(f32, f32)> = usual_map(n as u8).into_iter().map(sides).collect();
                // so that all speakers at once are not too loud for two
                let full = to.iter().map(|t| t.0).sum::<f32>().max(1.0);
                for f in samples.chunks_exact(n) {
                    let (l, r) = f.iter().zip(&to).fold((0.0, 0.0), |a, (v, t)| (a.0 + v * t.0, a.1 + v * t.1));
                    self.ready.extend([l / full, r / full]);
                }
            }
        }
        Ok(())
    }

    /// Up to this many frames. Fewer only at the end.
    pub fn read(&mut self, frames: usize) -> Vec<f32> {
        while self.ready.len() < frames * 2 && !self.ended {
            if self.more().is_err() {
                self.ended = true;
            }
        }
        let n = self.ready.len().min(frames * 2);
        self.ready.drain(..n).collect()
    }

    pub fn over(&self) -> bool {
        self.ended && self.ready.is_empty()
    }

    /// Go on from there. Returns where that is, in seconds.
    pub fn jump(&mut self, to: Duration) -> f64 {
        let to = to.as_secs_f64().min(self.about.seconds.map_or(f64::MAX, |s| (s - 0.1).max(0.0)));
        if self.ended {
            self.again(); // some formats do not find back from the end
        }
        if !self.seek(to) {
            // or do not know where anything is, but all of it can be skimmed
            self.again();
            self.ready.clear();
            self.from = Some(to);
        }
        to
    }

    fn again(&mut self) {
        if let Ok(s) = Song::open(&self.path) {
            *self = s;
        }
    }

    fn seek(&mut self, to: f64) -> bool {
        let Some(time) = Time::try_from_secs_f64(to) else { return false };
        if self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) }).is_err() {
            return false;
        }
        self.decoder.reset();
        self.ready.clear();
        self.from = Some(to);
        while self.ready.is_empty() && !self.ended {
            let _ = self.more();
        }
        !self.ready.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV file with a tone.
    fn wav(name: &str, rate: u32, channels: u16, seconds: f32) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("candor-song-{}-{name}.wav", std::process::id()));
        let n = (rate as f32 * seconds) as u32;
        let size = n * channels as u32 * 2;
        let mut b = b"RIFF".to_vec();
        b.extend((36 + size).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0");
        b.extend(channels.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend((rate * channels as u32 * 2).to_le_bytes());
        b.extend((channels * 2).to_le_bytes());
        b.extend(b"\x10\0data");
        b.extend(size.to_le_bytes());
        for i in 0..n {
            // a ramp says exactly where we are
            let v = (i as f32 / n as f32 * 30_000.0) as i16;
            (0..channels).for_each(|_| b.extend(v.to_le_bytes()));
        }
        std::fs::write(&p, b).unwrap();
        p
    }

    #[test]
    fn plays_from_where_it_was_told_to() {
        let p = wav("ramp", 22_050, 1, 4.0);
        let mut s = Song::open(&p).unwrap();
        assert_eq!((s.rate, s.about.seconds), (22_050, Some(4.0)));
        let all = s.read(1 << 20);
        assert_eq!(all.len(), 4 * 22_050 * 2);
        assert!(s.over());
        s.jump(Duration::from_secs(3));
        let v = s.read(10)[0];
        assert!((v - 0.75 * 30_000.0 / 32_768.0).abs() < 0.0005, "{v}");
        assert!((s.read(1 << 20).len() as i32 - (22_050 - 10) * 2).abs() < 4);
        std::fs::remove_file(p).unwrap();
    }

    /// Files from elsewhere: `CANDOR_SONGS=folder cargo test songs_from -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn songs_from_elsewhere() {
        for f in std::fs::read_dir(std::env::var("CANDOR_SONGS").unwrap()).unwrap().flatten() {
            let t = std::time::Instant::now();
            let mut s = match Song::open(&f.path()) {
                Ok(s) => s,
                Err(e) => {
                    println!("{:?}: {e}", f.file_name());
                    continue;
                }
            };
            let opened = t.elapsed();
            let rate = s.rate as f64;
            let tone = |v: &[f32]| v.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64 / (v.len() as f64 / 2.0 / rate);
            let all = s.read(usize::MAX / 4);
            let took = t.elapsed();
            println!("{:?}: {:?}, cover {:?}", f.file_name(), s.about, s.cover.as_ref().map(|c| c.len()));
            println!("   opened in {opened:?}, {} Hz, {:.3} s decoded in {took:?}, {:.1} Hz, peak {:.3}", rate, all.len() as f64 / 2.0 / rate, tone(&all), all.iter().fold(0f32, |a, v| a.max(v.abs())));
            let t = std::time::Instant::now();
            s.jump(Duration::from_secs(20));
            let rest = s.read(usize::MAX / 4);
            println!("   from 20 s on: {:.3} s, in {:?}, {:.1} Hz", rest.len() as f64 / 2.0 / rate, t.elapsed(), tone(&rest));
        }
    }

    #[test]
    fn says_why_something_cannot_be_played() {
        let p = std::env::temp_dir().join(format!("candor-song-{}.mp3", std::process::id()));
        std::fs::write(&p, b"").unwrap();
        assert_eq!(Song::open(&p).err().unwrap(), "The file is empty.");
        std::fs::write(&p, b"This is only text, whatever it is called.").unwrap();
        assert!(Song::open(&p).err().unwrap().contains("does not know what is in it"));
        std::fs::write(&p, b"OggS\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\x13OpusHead\x01\x02").unwrap();
        assert!(Song::open(&p).err().unwrap().contains("Opus"));
        std::fs::remove_file(p).unwrap();
    }
}
