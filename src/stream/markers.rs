//! The `Now` and `Format` frames as the ring keeps them, in their place in the stream.

use alloc::vec::Vec;

use nori_sink_protocol::{Codec, Format};

/// The song whose audio follows, as nori names it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Now<'a> {
    pub id: u32,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration_ms: u32,
    pub cover: Option<u32>,
    /// Where in the song the audio after it starts, ms.
    pub at_ms: u32,
}

const NOW_HEAD: usize = 17;

/// A `Now` as a record keeps it.
pub fn encode_now(now: &Now) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(NOW_HEAD + now.title.len() + now.artist.len() + now.album.len() + 2);
    out.extend_from_slice(&now.id.to_le_bytes());
    out.extend_from_slice(&now.duration_ms.to_le_bytes());
    out.push(now.cover.is_some() as u8);
    out.extend_from_slice(&now.cover.unwrap_or(0).to_le_bytes());
    out.extend_from_slice(&now.at_ms.to_le_bytes());
    for (i, text) in [now.title, now.artist, now.album].iter().enumerate() {
        if i > 0 {
            out.push(0);
        }
        out.extend_from_slice(text.as_bytes());
    }
    out
}

pub fn decode_now(b: &[u8]) -> Option<Now<'_>> {
    let (head, text) = b.split_at_checked(NOW_HEAD)?;
    let u32_at = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let mut text = core::str::from_utf8(text).ok()?.split('\0');
    Some(Now {
        id: u32_at(0),
        duration_ms: u32_at(4),
        cover: (head[8] != 0).then(|| u32_at(9)),
        at_ms: u32_at(13),
        title: text.next()?,
        artist: text.next()?,
        album: text.next()?,
    })
}

/// A `Format` as a record keeps it.
pub fn encode_format(f: &Format) -> [u8; 7] {
    let r = f.rate.to_le_bytes();
    let codec = match f.codec {
        Codec::Pcm => 0,
        Codec::Flac => 1,
        Codec::Mp3 => 2,
    };
    [r[0], r[1], r[2], r[3], f.channels, f.bits, codec]
}

pub fn decode_format(b: &[u8]) -> Option<Format> {
    let codec = match b.get(6)? {
        0 => Codec::Pcm,
        1 => Codec::Flac,
        2 => Codec::Mp3,
        _ => return None,
    };
    Some(Format {
        rate: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        channels: b[4],
        bits: b[5],
        codec,
    })
}
