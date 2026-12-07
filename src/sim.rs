//! What the speaker shows, as one line on the console whenever it changes, for the simulator's
//! scenarios (sim/README.md): `@state` and a JSON object.

use alloc::string::{String, ToString};

use embassy_time::Timer;
use serde_json::json;

use crate::stream::{Net, Stream};

/// How often the state is looked at, ms of the chip's time.
const EVERY_MS: u64 = 20;

#[embassy_executor::task]
pub async fn state(stream: &'static Stream) {
    let mut said = String::new();
    loop {
        let line = stream.with(|s| {
            let now = s.now.as_ref();
            json!({
                "net": match s.net {
                    Net::Joining => "joining",
                    Net::Setup(_) => "setup",
                    Net::Ready(_) => "ready",
                },
                "cast": s.cast as u8,
                "playing": s.playing as u8,
                "paused": s.paused as u8,
                // Whole percent: the knob's steps and nori's volumes are coarser.
                "volume": libm::roundf(s.volume * 100.0) as u32,
                "title": now.map_or("", |n| n.title.as_str()),
                "artist": now.map_or("", |n| n.artist.as_str()),
                "cover": now.and_then(|n| n.cover).map_or(-1, |c| c as i64),
            })
            .to_string()
        });
        if line != said {
            esp_println::println!("@state {line}");
            said = line;
        }
        Timer::after_millis(EVERY_MS).await;
    }
}
