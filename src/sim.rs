//! What the speaker shows, as one line on the console whenever it changes, for the simulator's
//! scenarios (sim/README.md): `@state` and `key=value` fields, strings quoted as JSON.

use alloc::string::String;
use core::fmt::Write;

use embassy_time::Timer;

use crate::stream::{Net, Stream};

/// How often the state is looked at, ms of the chip's time.
const EVERY_MS: u64 = 20;

#[embassy_executor::task]
pub async fn state(stream: &'static Stream) {
    let mut said = String::new();
    loop {
        let line = stream.with(|s| {
            let mut line = String::new();
            let net = match s.net {
                Net::Joining => "joining",
                Net::Setup(_) => "setup",
                Net::Ready(_) => "ready",
            };
            let (title, artist, cover) = s.now.as_ref().map_or(("", "", None), |n| {
                (n.title.as_str(), n.artist.as_str(), n.cover)
            });
            _ = write!(
                line,
                "@state net={net} cast={} playing={} paused={} volume={} title={} artist={} cover={}",
                s.cast as u8,
                s.playing as u8,
                s.paused as u8,
                // Whole percent: the knob's steps and nori's volumes are coarser.
                libm::roundf(s.volume * 100.0) as u32,
                Quoted(title),
                Quoted(artist),
                cover.map_or(-1, |c| c as i64),
            );
            line
        });
        if line != said {
            esp_println::println!("{line}");
            said = line;
        }
        Timer::after_millis(EVERY_MS).await;
    }
}

/// A string as a JSON string, for a title with spaces or quotes in it.
struct Quoted<'a>(&'a str);

impl core::fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_char('"')?;
        for c in self.0.chars() {
            match c {
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                c if (c as u32) < 0x20 => write!(f, "\\u{:04x}", c as u32)?,
                c => f.write_char(c)?,
            }
        }
        f.write_char('"')
    }
}
