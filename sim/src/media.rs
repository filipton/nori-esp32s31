//! Songs and covers for the scenarios, made with ffmpeg and kept in `target/sim/media`: a tone as
//! PCM, FLAC or MP3, cut into what nori sends (PCM in chunks, an encoded file in its own frames),
//! and a cover of one colour.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail, ensure};
use nori_sink_protocol::{Codec, Format};

/// A song as nori sends it.
pub struct Song {
    pub format: Format,
    /// What goes in `Audio` (PCM) or `Encoded` frames, and the frames each plays.
    pub packets: Vec<(Vec<u8>, u32)>,
    pub duration_ms: u32,
}

/// What a song is made of.
#[derive(Debug, Clone, PartialEq)]
pub struct Tone {
    pub codec: Codec,
    pub rate: u32,
    /// PCM's sample width, 16 or 24; encoded songs are 16-bit.
    pub bits: u8,
    pub seconds: f32,
    pub hz: u32,
}

/// PCM frames per `Audio` frame, as nori sends them.
const PCM_CHUNK: usize = 4096;

/// The song `tone` is, made once.
pub fn song(cache: &Path, tone: &Tone) -> Result<Song> {
    let (extension, args): (_, &[&str]) = match tone.codec {
        Codec::Pcm if tone.bits == 24 => ("s24le", &["-f", "s24le"]),
        Codec::Pcm => ("s16le", &["-f", "s16le"]),
        Codec::Flac => (
            "flac",
            &["-c:a", "flac", "-sample_fmt", "s16", "-f", "flac"],
        ),
        Codec::Mp3 => (
            "mp3",
            &[
                "-c:a",
                "libmp3lame",
                "-b:a",
                "128k",
                "-write_xing",
                "0",
                "-id3v2_version",
                "0",
                "-f",
                "mp3",
            ],
        ),
    };
    let name = format!(
        "tone-{}hz-{}-{}s.{extension}",
        tone.hz, tone.rate, tone.seconds
    );
    let source = format!(
        "aevalsrc=0.3*sin(2*PI*{hz}*t)|0.3*sin(2*PI*{hz}*1.5*t):s={rate}:d={seconds}",
        hz = tone.hz,
        rate = tone.rate,
        seconds = tone.seconds,
    );
    let file = make(cache, &name, &["-f", "lavfi", "-i", &source], args)?;
    let bytes = fs::read(&file)?;
    let packets = match tone.codec {
        Codec::Pcm => {
            let frame = 2 * tone.bits as usize / 8;
            bytes
                .chunks(PCM_CHUNK * frame)
                .map(|c| (c.to_vec(), (c.len() / frame) as u32))
                .collect()
        }
        Codec::Flac => flac_packets(&bytes)?,
        Codec::Mp3 => mp3_packets(&bytes)?,
    };
    Ok(Song {
        format: Format {
            rate: tone.rate,
            channels: 2,
            bits: if tone.codec == Codec::Pcm {
                tone.bits
            } else {
                0
            },
            codec: tone.codec,
        },
        packets,
        duration_ms: (tone.seconds * 1000.0) as u32,
    })
}

/// An MP3 file of 44.1 kHz stereo without tags, as nori sends it.
pub fn mp3(file: &Path) -> Result<Song> {
    let bytes = fs::read(file).with_context(|| format!("no {}", file.display()))?;
    let packets =
        mp3_packets(&bytes).with_context(|| format!("{} is not a plain MP3", file.display()))?;
    let frames: u64 = packets.iter().map(|(_, n)| *n as u64).sum();
    Ok(Song {
        format: Format {
            rate: 44_100,
            channels: 2,
            bits: 0,
            codec: Codec::Mp3,
        },
        packets,
        duration_ms: (frames * 1000 / 44_100) as u32,
    })
}

/// A 240 px square JPEG of one colour, `rgb` as `rrggbb`.
pub fn cover(cache: &Path, rgb: &str) -> Result<Vec<u8>> {
    let source = format!("color=c=0x{rgb}:s=240x240");
    let file = make(
        cache,
        &format!("cover-{rgb}.jpg"),
        &["-f", "lavfi", "-i", &source],
        &["-frames:v", "1", "-q:v", "2", "-f", "mjpeg"],
    )?;
    Ok(fs::read(file)?)
}

/// `cache/name`, made by ffmpeg from `input` with `output` options if it is not there yet.
fn make(cache: &Path, name: &str, input: &[&str], output: &[&str]) -> Result<PathBuf> {
    let file = cache.join(name);
    if file.exists() {
        return Ok(file);
    }
    fs::create_dir_all(cache)?;
    // Scenarios running at once may make the same file: each its own partial one.
    static MADE: AtomicU64 = AtomicU64::new(0);
    let partial = cache.join(format!(
        "{name}.{}.part",
        MADE.fetch_add(1, Ordering::Relaxed)
    ));
    let status = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y"])
        .args(input)
        .args(output)
        .arg(&partial)
        .status()
        .context("ffmpeg is not installed")?;
    ensure!(status.success(), "ffmpeg could not make {name}");
    fs::rename(&partial, &file)?;
    Ok(file)
}

/// A FLAC file as nori sends it: its head (the marker and metadata) playing no frames, then each frame.
fn flac_packets(file: &[u8]) -> Result<Vec<(Vec<u8>, u32)>> {
    ensure!(file.starts_with(b"fLaC"), "not a FLAC file");
    let mut at = 4;
    loop {
        let last = file.get(at).context("FLAC metadata cut short")? & 0x80 != 0;
        let len = u32::from_be_bytes([0, file[at + 1], file[at + 2], file[at + 3]]) as usize;
        at += 4 + len;
        if last {
            break;
        }
    }
    let mut packets = vec![(file[..at].to_vec(), 0)];
    // A frame starts with the sync code and a header whose CRC-8 is right, numbered after the last
    // (the sync code alone also turns up in the audio).
    let mut starts: Vec<(usize, u32)> = Vec::new();
    for i in at..file.len().saturating_sub(16) {
        if file[i] == 0xFF
            && file[i + 1] == 0xF8
            && let Some((block, number)) = flac_header(file, i)
            && number == starts.len() as u64
        {
            starts.push((i, block));
        }
    }
    for (n, &(start, block)) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(file.len(), |&(next, _)| next);
        packets.push((file[start..end].to_vec(), block));
    }
    ensure!(packets.len() > 1, "a FLAC file with no frames");
    Ok(packets)
}

/// The block size and frame number of the FLAC frame header at `i`, if it is one.
fn flac_header(f: &[u8], i: usize) -> Option<(u32, u64)> {
    let code = f[i + 2] >> 4;
    // The frame number, coded like UTF-8: its first byte says how many follow.
    let first = f[i + 4];
    let len = if first < 0x80 {
        1
    } else {
        first.leading_ones() as usize
    };
    let mut number = (first & (0x7F >> len.min(7))) as u64;
    for &b in f.get(i + 5..i + 4 + len)? {
        number = number << 6 | (b & 0x3F) as u64;
    }
    let mut at = i + 4 + len;
    let block = match code {
        1 => 192,
        2..=5 => 576 << (code - 2),
        6 => {
            at += 1;
            *f.get(at - 1)? as u32 + 1
        }
        7 => {
            at += 2;
            u16::from_be_bytes([*f.get(at - 2)?, *f.get(at - 1)?]) as u32 + 1
        }
        8..=15 => 256 << (code - 8),
        _ => return None,
    };
    at += match f[i + 2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    (crc8(f.get(i..at)?) == *f.get(at)?).then_some((block, number))
}

fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |mut crc, &b| {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                crc << 1 ^ 7
            } else {
                crc << 1
            };
        }
        crc
    })
}

/// An MP3 file (no ID3 or Xing frame) as nori sends it: each MPEG audio frame, with the frames it plays.
fn mp3_packets(file: &[u8]) -> Result<Vec<(Vec<u8>, u32)>> {
    let mut packets = Vec::new();
    let mut at = 0;
    while at + 4 <= file.len() {
        let (len, frames) = mp3_frame(&file[at..at + 4])
            .with_context(|| format!("no MPEG audio frame at byte {at}"))?;
        packets.push((file[at..(at + len).min(file.len())].to_vec(), frames));
        at += len;
    }
    Ok(packets)
}

/// The length of the Layer III frame with this header, bytes, and the frames it plays.
fn mp3_frame(h: &[u8]) -> Result<(usize, u32)> {
    if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 || (h[1] >> 1) & 3 != 1 {
        bail!("not an MPEG Layer III header");
    }
    // MPEG-1 has its own bitrates and twice the frames of MPEG-2 and 2.5.
    let mpeg1 = (h[1] >> 3) & 3 == 3;
    let kbps: [u32; 15] = if mpeg1 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ]
    } else {
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    };
    let base: [u32; 3] = match (h[1] >> 3) & 3 {
        3 => [44_100, 48_000, 32_000],
        2 => [22_050, 24_000, 16_000],
        _ => [11_025, 12_000, 8_000],
    };
    let kbps = *kbps
        .get((h[2] >> 4) as usize)
        .context("a free or bad bitrate")?;
    let rate = *base
        .get(((h[2] >> 2) & 3) as usize)
        .context("a bad sample rate")?;
    let padding = ((h[2] >> 1) & 1) as u32;
    let frames = if mpeg1 { 1152 } else { 576 };
    let len = frames / 8 * kbps * 1000 / rate + padding;
    ensure!(kbps > 0 && len > 4, "a frame of no length");
    Ok((len as usize, frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mp3_frame_lengths() {
        // MPEG-1 Layer III, 128 kbps, 44.1 kHz, no padding: 417 bytes.
        assert_eq!(mp3_frame(&[0xFF, 0xFB, 0x90, 0x00]).unwrap(), (417, 1152));
        // The same padded.
        assert_eq!(mp3_frame(&[0xFF, 0xFB, 0x92, 0x00]).unwrap(), (418, 1152));
        // MPEG-2 Layer III, 64 kbps, 22.05 kHz: 208 bytes.
        assert_eq!(mp3_frame(&[0xFF, 0xF3, 0x80, 0x00]).unwrap(), (208, 576));
    }

    #[test]
    fn crc8_of_flac() {
        // The check value of CRC-8 (poly 7, no reflection).
        assert_eq!(crc8(b"123456789"), 0xF4);
    }
}
