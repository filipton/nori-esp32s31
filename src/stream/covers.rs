//! The covers nori sent, kept for `Now` to name.

use alloc::vec;
use alloc::vec::Vec;

/// Covers kept for `Now` to name, oldest going first: as many as nori counts on a device keeping.
const COVERS: usize = 32;

/// The most bytes a cover takes.
const COVER_BYTES: usize = 64 * 1024;

/// The covers nori sent, by id.
pub struct Covers {
    bytes: Vec<u8>,
    /// Each slot's id and length.
    slots: [Option<(u32, usize)>; COVERS],
    next: usize,
}

impl Covers {
    pub fn new() -> Covers {
        // Larger than the internal heap, so it is allocated in PSRAM.
        Covers {
            bytes: vec![0; COVERS * COVER_BYTES],
            slots: [None; COVERS],
            next: 0,
        }
    }

    /// Keeps `jpeg` under `id`; false if it is too big to.
    pub fn keep(&mut self, id: u32, jpeg: &[u8]) -> bool {
        if jpeg.len() > COVER_BYTES {
            return false;
        }
        self.bytes[self.next * COVER_BYTES..][..jpeg.len()].copy_from_slice(jpeg);
        self.slots[self.next] = Some((id, jpeg.len()));
        self.next = (self.next + 1) % COVERS;
        true
    }

    pub fn get(&self, id: u32) -> Option<&[u8]> {
        let slot = self
            .slots
            .iter()
            .position(|s| s.is_some_and(|(held, _)| held == id))?;
        let (_, len) = self.slots[slot]?;
        Some(&self.bytes[slot * COVER_BYTES..][..len])
    }

    pub fn clear(&mut self) {
        self.slots = [None; COVERS];
        self.next = 0;
    }
}
