//! Songs and covers for the scenarios, made with ffmpeg and kept in `target/sim/media`: a tone as
//! PCM, FLAC or MP3, cut into what nori sends (PCM in chunks, an encoded file in its own frames),
//! and a cover of one colour.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use std::io::Cursor;

use anyhow::{Context, Result, ensure};
use nori_sink_protocol::{Codec, Format};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;

/// A song as nori sends it.
pub struct Song {
    pub format: Format,
    pub packets: Packets,
    pub duration_ms: u32,
}

/// What goes in `Audio` (PCM) or `Encoded` frames, and the frames each plays.
pub type Packets = Vec<(Vec<u8>, u32)>;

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
        Codec::Mp3 => ("mp3", &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"]),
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
        Codec::Flac => packets(&bytes, "flac")?.0,
        Codec::Mp3 => packets(&bytes, "mp3")?.0,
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

/// An MP3 file, stereo, as nori sends it.
pub fn mp3(file: &Path) -> Result<Song> {
    let bytes = fs::read(file).with_context(|| format!("no {}", file.display()))?;
    let (packets, rate) =
        packets(&bytes, "mp3").with_context(|| format!("{} is no MP3", file.display()))?;
    let frames: u64 = packets.iter().map(|(_, n)| *n as u64).sum();
    Ok(Song {
        format: Format {
            rate,
            channels: 2,
            bits: 0,
            codec: Codec::Mp3,
        },
        packets,
        duration_ms: (frames * 1000 / rate as u64) as u32,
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

/// An encoded file as nori sends it: what comes before its first frame (a FLAC file's head, which
/// plays nothing), then each frame; and its sample rate.
fn packets(file: &[u8], extension: &str) -> Result<(Packets, u32)> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(file.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let mut reader = symphonia::default::get_probe().probe(
        &hint,
        source,
        Default::default(),
        Default::default(),
    )?;
    let rate = reader
        .tracks()
        .first()
        .and_then(|t| match &t.codec_params {
            Some(CodecParameters::Audio(audio)) => audio.sample_rate,
            _ => None,
        })
        .context("no sample rate")?;
    let mut packets = Vec::new();
    while let Some(packet) = reader.next_packet()? {
        packets.push((packet.data.into_vec(), packet.dur.get() as u32));
    }
    let frames: usize = packets.iter().map(|(p, _)| p.len()).sum();
    if extension == "flac" {
        packets.insert(0, (file[..file.len() - frames].to_vec(), 0));
    }
    ensure!(!packets.is_empty(), "no audio frames");
    Ok((packets, rate))
}
