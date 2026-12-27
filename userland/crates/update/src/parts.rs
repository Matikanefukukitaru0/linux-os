//! What a version consists of, and which of it is there already.

use candor_core::net::hex;
use candor_core::update::{Version, FILES};
use ring::digest::{digest, SHA256, SHA512};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

pub const BLOCK: usize = 4096;
/// The first line begins with it.
const HEAD: &str = "candor-update 1";
/// Is part of what is signed, so that a signature made for something else can
/// never pass for one of these.
const PURPOSE: &str = "candor-update";
/// Two versions have to fit next to each other.
const MOST: u64 = 240 << 20;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl Item {
    pub fn blocks(&self) -> usize {
        self.size.div_ceil(BLOCK as u64) as usize
    }
}

/// What the makers say about a version, and sign.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Release {
    pub version: Version,
    pub files: Vec<Item>,
    /// The file with the sums of all blocks.
    pub blocks: Item,
}

/// What `ssh-keygen -Y sign -n candor-update` signs instead of the text itself
/// (PROTOCOL.sshsig of OpenSSH). Windows, Linux and macOS all have that program,
/// so the makers need no other for their key.
fn to_sign(text: &[u8]) -> Vec<u8> {
    let sum = digest(&SHA512, text);
    let mut all = b"SSHSIG".to_vec();
    for part in [PURPOSE.as_bytes(), b"", b"sha512", sum.as_ref()] {
        all.extend((part.len() as u32).to_be_bytes());
        all.extend(part);
    }
    all
}

/// The first line holds the signature, and the rest is what was signed.
pub fn check(text: &[u8], keys: &[String]) -> Result<Release, String> {
    let bad = |what: &str| Err(format!("What came as a new version of Candor is not one: {what}. Nothing was changed."));
    let Some(at) = text.iter().position(|b| *b == b'\n') else { return bad("it is cut off") };
    let (first, rest) = (String::from_utf8_lossy(&text[..at]).into_owned(), &text[at + 1..]);
    let Some(signature) = first.strip_prefix(HEAD).and_then(|s| unhex(s.trim())) else { return bad("it is something else") };
    let signed = to_sign(rest);
    let fits = |k: &String| unhex(k).is_some_and(|k| UnparsedPublicKey::new(&ED25519, k).verify(&signed, &signature).is_ok());
    if !keys.iter().any(fits) {
        return bad("its signature is not that of Candor's makers");
    }
    let Ok(r) = serde_json::from_slice::<Release>(rest) else { return bad("it cannot be read") };
    // Signed or not, a mistake in there should not do damage.
    let names: Vec<&str> = r.files.iter().map(|f| f.name.as_str()).collect();
    let all: usize = r.files.iter().map(Item::blocks).sum();
    if names != FILES || r.files.iter().any(|f| f.size == 0 || f.size > MOST) || r.files.iter().map(|f| f.size).sum::<u64>() > MOST || r.blocks.size != all as u64 * 8 {
        return bad("its parts do not fit together");
    }
    Ok(r)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

pub fn sha256(d: &[u8]) -> String {
    hex(digest(&SHA256, d).as_ref())
}

/// A short sum tells blocks apart. That all of it is right in the end is for
/// the long sum of the whole file to say.
pub type Sum = u64;

/// `b` is as long as a block, with zeros at the end of the last one.
pub fn sum(b: &[u8]) -> Sum {
    debug_assert_eq!(b.len(), BLOCK);
    u64::from_le_bytes(digest(&SHA256, b).as_ref()[..8].try_into().unwrap())
}

pub fn table(b: &[u8]) -> Vec<Sum> {
    b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
}

/// The blocks that this PC has, and where.
#[derive(Default)]
pub struct Have {
    files: Vec<File>,
    at: HashMap<Sum, (u8, u32)>,
}

impl Have {
    /// Look through a file. One that cannot be read has nothing to offer.
    pub fn add(&mut self, mut f: File) {
        let which = self.files.len() as u8;
        let mut b = vec![0; BLOCK * 64];
        let mut n = 0u32;
        while let Ok(got) = fill(&mut f, &mut b) {
            if got == 0 {
                break;
            }
            b[got..].fill(0);
            for c in b.chunks_exact(BLOCK).take(got.div_ceil(BLOCK)) {
                self.at.entry(sum(c)).or_insert((which, n));
                n += 1;
            }
        }
        self.files.push(f);
    }

    pub fn has(&self, s: Sum) -> bool {
        self.at.contains_key(&s)
    }

    /// Read a block again. False if it is no longer what it was.
    pub fn read(&mut self, s: Sum, b: &mut [u8]) -> bool {
        let Some((f, n)) = self.at.get(&s) else { return false };
        let f = &mut self.files[*f as usize];
        let got = f.seek(SeekFrom::Start(*n as u64 * BLOCK as u64)).and_then(|_| fill(f, b));
        let Ok(got) = got else { return false };
        b[got..].fill(0);
        sum(b) == s
    }
}

/// As much as fits, or as there is.
pub fn fill(f: &mut impl Read, b: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < b.len() {
        match f.read(&mut b[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// A stretch of blocks to fetch from one of the files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub file: usize,
    pub from: usize,
    pub to: usize,
}

/// Asking for a piece takes about as long as this many blocks take to come.
const GAP: usize = 32;

/// What is missing. `has` says which blocks are there.
pub fn missing(files: &[Item], table: &[Sum], has: impl Fn(Sum) -> bool) -> Vec<Run> {
    let mut runs: Vec<Run> = vec![];
    let mut coming = std::collections::HashSet::new();
    let mut first = 0;
    for (file, f) in files.iter().enumerate() {
        let its = &table[first..first + f.blocks()];
        first += f.blocks();
        for (i, s) in its.iter().enumerate() {
            if has(*s) || !coming.insert(*s) {
                continue;
            }
            match runs.last_mut() {
                Some(r) if r.file == file && i - r.to <= GAP => r.to = i + 1,
                _ => runs.push(Run { file, from: i, to: i + 1 }),
            }
        }
    }
    runs
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    pub fn signed(r: &impl Serialize) -> (Vec<u8>, String) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let body = serde_json::to_vec(r).unwrap();
        let s = pair.sign(&to_sign(&body));
        ([format!("{HEAD} {}\n", hex(s.as_ref())).as_bytes(), &body].concat(), hex(pair.public_key().as_ref()))
    }

    pub fn release(sizes: [u64; 4]) -> Release {
        let files: Vec<Item> = FILES.iter().zip(sizes).map(|(n, size)| Item { name: n.to_string(), size, sha256: String::new() }).collect();
        let all: usize = files.iter().map(Item::blocks).sum();
        Release { version: Version { name: "0.2".into(), ..Default::default() }, files, blocks: Item { name: "blocks".into(), size: all as u64 * 8, sha256: String::new() } }
    }

    #[test]
    fn only_what_is_signed_counts() {
        let r = release([5000, 1, 9000, 10]);
        let (text, key) = signed(&r);
        let keys = ["00".repeat(32), key.clone()];
        assert_eq!(check(&text, &keys), Ok(r.clone()));
        assert!(check(&text, &keys[..1]).unwrap_err().contains("signature"));
        assert!(check(&text, &[]).is_err());
        // one bit, anywhere
        for i in [0, 20, 60, text.len() - 3] {
            let mut t = text.clone();
            t[i] ^= 1;
            assert!(check(&t, &keys).is_err(), "{i}");
        }
        for cut in [0, 10, 150, text.len() - 1] {
            assert!(check(&text[..cut], &keys).is_err());
        }
        // a signature over the same words for another purpose
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let body = serde_json::to_vec(&r).unwrap();
        let other = [format!("{HEAD} {}\n", hex(pair.sign(&body).as_ref())).as_bytes(), &body].concat();
        assert!(check(&other, &keys).is_err());
    }

    #[test]
    fn mistakes_of_the_makers_do_no_damage() {
        let good = release([5000, 1, 9000, 10]);
        let mut all = vec![good.clone(); 5];
        all[0].files[0].name = "../../etc/passwd".into();
        all[1].files.pop();
        all[2].files[2].size = 1 << 40;
        all[3].files[1].size = 0;
        all[4].blocks.size += 8;
        for r in all {
            let (text, key) = signed(&r);
            assert!(check(&text, &[key]).unwrap_err().contains("do not fit"), "{r:?}");
        }
    }

    #[test]
    fn only_what_is_missing_is_fetched() {
        let files = release([10 * 4096, 4096, 200 * 4096 - 100, 5]).files;
        let table: Vec<Sum> = (0..212).collect();
        assert_eq!(missing(&files, &table, |_| true), []);
        let all = missing(&files, &table, |_| false);
        assert_eq!(all, [(0, 10), (0, 1), (0, 200), (0, 1)].iter().enumerate().map(|(file, r)| Run { file, from: r.0, to: r.1 }).collect::<Vec<_>>());
        // close ones together, far ones on their own
        let runs = missing(&files, &table, |s| ![3, 7, 11, 20, 100].contains(&s));
        assert_eq!(runs, [Run { file: 0, from: 3, to: 8 }, Run { file: 2, from: 0, to: 10 }, Run { file: 2, from: 89, to: 90 }]);
        // the same block twice is fetched once
        assert_eq!(missing(&files, &[9; 212], |_| false), [Run { file: 0, from: 0, to: 1 }]);
    }

    #[test]
    fn blocks_are_found_again() {
        let p = std::env::temp_dir().join(format!("candor-parts-{}", std::process::id()));
        let d: Vec<u8> = (0..BLOCK * 70 + 5).map(|i| (i / 1000) as u8).collect();
        std::fs::write(&p, &d).unwrap();
        let mut h = Have::default();
        h.add(File::open(&p).unwrap());
        let mut last = d[BLOCK * 70..].to_vec();
        last.resize(BLOCK, 0);
        let mut b = vec![0; BLOCK];
        for want in [&d[..BLOCK], &d[BLOCK * 69..BLOCK * 70], &last] {
            assert!(h.read(sum(want), &mut b) && b == want);
        }
        // the disk forgets
        std::fs::write(&p, vec![1; d.len()]).unwrap();
        assert!(h.has(sum(&d[..BLOCK])) && !h.read(sum(&d[..BLOCK]), &mut b));
        std::fs::remove_file(&p).unwrap();
    }
}
