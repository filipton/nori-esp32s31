//! The ring of records in PSRAM: each a head (kind, payload length, frames, frames skipped, start)
//! and its payload, a record never split across the ring's end.

use alloc::vec;
use alloc::vec::Vec;

/// The ring's bytes.
pub const DEPTH: usize = 12 * 1024 * 1024;

/// A record's head: kind, payload length, frames, frames skipped, start.
pub const HEAD: usize = 24;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Pcm,
    Encoded,
    Format,
    Gain,
    Now,
    /// The rest of the ring is unused; the next record is at its start.
    Wrap,
}

impl Kind {
    fn of(b: u8) -> Kind {
        [
            Kind::Pcm,
            Kind::Encoded,
            Kind::Format,
            Kind::Gain,
            Kind::Now,
        ]
        .get(b as usize)
        .copied()
        .unwrap_or(Kind::Wrap)
    }

    fn code(self) -> u8 {
        self as u8
    }

    pub fn is_audio(self) -> bool {
        matches!(self, Kind::Pcm | Kind::Encoded)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Record {
    pub kind: Kind,
    pub len: u32,
    /// The frames it plays (a flush may shorten it).
    pub frames: u32,
    /// Encoded: frames its decoding starts with that are not played.
    pub skip: u32,
    /// The stream frame its first played frame is.
    pub start: u64,
}

pub struct Ring {
    pub bytes: Vec<u8>,
    pub read: usize,
    write: usize,
    /// Bytes in use, the unused end before a wrap included.
    used: usize,
}

impl Ring {
    pub fn new() -> Ring {
        // Larger than the internal heap, so it is allocated in PSRAM.
        Ring {
            bytes: vec![0; DEPTH],
            read: 0,
            write: 0,
            used: 0,
        }
    }

    pub fn head_at(&self, at: usize) -> Record {
        let b = &self.bytes[at..at + HEAD];
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Record {
            kind: Kind::of(b[0]),
            len: u32_at(4),
            frames: u32_at(8),
            skip: u32_at(12),
            start: u32_at(16) as u64 | (u32_at(20) as u64) << 32,
        }
    }

    pub fn set_head(&mut self, at: usize, r: &Record) {
        let b = &mut self.bytes[at..at + HEAD];
        b[0] = r.kind.code();
        b[4..8].copy_from_slice(&r.len.to_le_bytes());
        b[8..12].copy_from_slice(&r.frames.to_le_bytes());
        b[12..16].copy_from_slice(&r.skip.to_le_bytes());
        b[16..24].copy_from_slice(&r.start.to_le_bytes());
    }

    /// Where the record at `at` is: past an end too short for a head, or a wrap, the ring's start.
    fn settle(&self, at: usize) -> usize {
        if DEPTH - at < HEAD || self.head_at(at).kind == Kind::Wrap {
            0
        } else {
            at
        }
    }

    /// The record at the read place, if any.
    pub fn first(&self) -> Option<(usize, Record)> {
        if self.used == 0 {
            return None;
        }
        let at = self.settle(self.read);
        Some((at, self.head_at(at)))
    }

    /// Where the record after the one at `at` is, or none at the writer's place.
    pub fn after(&self, at: usize, r: &Record) -> Option<usize> {
        let next = at + HEAD + r.len as usize;
        if next == self.write {
            return None;
        }
        Some(self.settle(next))
    }

    /// Drops the first record.
    pub fn pop(&mut self) {
        let Some((at, r)) = self.first() else { return };
        let skipped = if at < self.read { DEPTH - self.read } else { 0 };
        self.used -= skipped + HEAD + r.len as usize;
        self.read = at + HEAD + r.len as usize;
        if self.used == 0 {
            self.read = 0;
            self.write = 0;
        }
    }

    /// Puts a record in, if it fits.
    pub fn put(&mut self, r: &Record, payload: &[u8]) -> bool {
        let n = HEAD + payload.len();
        if self.used == 0 {
            self.read = 0;
            self.write = 0;
        }
        let at = if self.used == 0 || self.write > self.read {
            if DEPTH - self.write >= n {
                self.write
            } else if self.read >= n {
                if DEPTH - self.write >= HEAD {
                    let wrap = Record {
                        kind: Kind::Wrap,
                        len: 0,
                        frames: 0,
                        skip: 0,
                        start: 0,
                    };
                    self.set_head(self.write, &wrap);
                }
                self.used += DEPTH - self.write;
                0
            } else {
                return false;
            }
        } else if self.read - self.write >= n {
            self.write
        } else {
            return false;
        };
        self.set_head(at, r);
        self.bytes[at + HEAD..at + n].copy_from_slice(payload);
        self.write = at + n;
        self.used += n;
        true
    }

    /// Ends the ring at `at`: what is there and after it is dropped.
    pub fn cut(&mut self, at: usize) {
        self.write = at;
        self.used = if at >= self.read {
            at - self.read
        } else {
            DEPTH - self.read + at
        };
        if self.used == 0 {
            self.read = 0;
            self.write = 0;
        }
    }

    pub fn free(&self) -> usize {
        DEPTH - self.used
    }
}
