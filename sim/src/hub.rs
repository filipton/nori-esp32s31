//! What the board shows and plays: kept for a page that opens late and for the scenarios, and each
//! change as it happens, encoded the way the page reads it: binary frames tagged with a byte, text
//! frames JSON. The firmware's `@state` lines, its panics and how much it has sounded are kept too.

use std::sync::Mutex;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::sync::{broadcast, watch};

use crate::devices::gc9a01::{Rows, SIZE};
use crate::devices::ssd1306::Ssd1306;
use crate::state::{self, State};

/// A sample this far from silence (16-bit, after the codec's volume) is heard.
const LOUD: i16 = 200;

#[derive(Clone)]
pub enum Event {
    Binary(Bytes),
    Text(String),
}

pub struct Hub {
    screen: Mutex<Vec<u16>>,
    oled: Mutex<Bytes>,
    events: broadcast::Sender<Event>,
    /// The firmware's last `@state`.
    state: watch::Sender<State>,
    /// Samples the speaker has played loud enough to hear, since the start.
    loud: watch::Sender<u64>,
    /// The first line of a panic, once the firmware has had one.
    panic: watch::Sender<Option<String>>,
    /// Every line of the firmware's and the emulator's output.
    lines: Mutex<Vec<String>>,
    /// Bumped whenever either screen changes.
    drawn: watch::Sender<u64>,
    /// The emulated time, ms.
    chip_ms: watch::Sender<u64>,
    /// The page's nori, as it last said.
    nori: Mutex<Option<String>>,
}

impl Hub {
    pub fn new() -> Hub {
        Hub {
            screen: Mutex::new(vec![0; SIZE * SIZE]),
            oled: Mutex::new(Bytes::new()),
            events: broadcast::channel(1024).0,
            state: watch::channel(State::new()).0,
            loud: watch::channel(0).0,
            panic: watch::channel(None).0,
            lines: Mutex::new(Vec::new()),
            drawn: watch::channel(0).0,
            chip_ms: watch::channel(0).0,
            nori: Mutex::new(None),
        }
    }

    pub fn chip_ms(&self) -> watch::Receiver<u64> {
        self.chip_ms.subscribe()
    }

    pub fn drawn(&self) -> watch::Receiver<u64> {
        self.drawn.subscribe()
    }

    pub fn state(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    pub fn loud(&self) -> watch::Receiver<u64> {
        self.loud.subscribe()
    }

    pub fn panic(&self) -> watch::Receiver<Option<String>> {
        self.panic.subscribe()
    }

    /// The round screen as it is, RGB565 by rows.
    pub fn screen_pixels(&self) -> Vec<u16> {
        self.screen.lock().unwrap().clone()
    }

    /// The OLED as it is: its frame as the page gets it (`O`, on, inverted, its RAM), if drawn yet.
    pub fn oled_frame(&self) -> Bytes {
        self.oled.lock().unwrap().clone()
    }

    /// Every line of output so far.
    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// The whole screen and the OLED as they are.
    pub fn snapshot(&self) -> Vec<Event> {
        let screen = self.screen.lock().unwrap();
        let whole = Rows {
            x0: 0,
            x1: SIZE - 1,
            y0: 0,
            y1: SIZE - 1,
        };
        let oled = self.oled.lock().unwrap().clone();
        let nori = self.nori.lock().unwrap().clone();
        [
            Some(Event::Binary(screen_frame(&screen, &whole))),
            (!oled.is_empty()).then_some(Event::Binary(oled)),
            nori.map(Event::Text),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Rows of the round screen changed: `S`, x, y, width, height (u16 LE), then RGB565 pixels (LE).
    pub fn screen(&self, pixels: &[u16], rows: &Rows) {
        let mut screen = self.screen.lock().unwrap();
        for y in rows.y0..=rows.y1 {
            let row = y * SIZE + rows.x0..=y * SIZE + rows.x1;
            screen[row.clone()].copy_from_slice(&pixels[row]);
        }
        self.send(Event::Binary(screen_frame(&screen, rows)));
        self.drawn.send_modify(|n| *n += 1);
    }

    /// The OLED changed: `O`, on, inverted, then its 512 bytes of RAM, page-major.
    pub fn oled(&self, oled: &Ssd1306) {
        let mut frame = BytesMut::with_capacity(3 + oled.ram.len());
        frame.put_u8(b'O');
        frame.put_u8(oled.on as u8);
        frame.put_u8(oled.inverted as u8);
        frame.put_slice(&oled.ram);
        let frame = frame.freeze();
        *self.oled.lock().unwrap() = frame.clone();
        self.send(Event::Binary(frame));
        self.drawn.send_modify(|n| *n += 1);
    }

    /// Sound the speaker plays: `A`, the sample rate (u32 LE), then 16-bit stereo samples (LE).
    pub fn audio(&self, rate: u32, samples: &[i16]) {
        let loud = samples
            .iter()
            .filter(|s| s.unsigned_abs() >= LOUD as u16)
            .count() as u64;
        if loud > 0 {
            self.loud.send_modify(|n| *n += loud);
        }
        let mut frame = BytesMut::with_capacity(5 + 2 * samples.len());
        frame.put_u8(b'A');
        frame.put_u32_le(rate);
        samples.iter().for_each(|&s| frame.put_i16_le(s));
        self.send(Event::Binary(frame.freeze()));
    }

    /// A line of the firmware's or the emulator's output.
    pub fn log(&self, line: &str) {
        if let Some(state) = state::parse(line) {
            self.state.send_replace(state);
        }
        // esp-backtrace's panic handler, or esp-emu's own end.
        if line.contains("panicked at") || line.contains("PANIC") {
            self.panic.send_if_modified(|first| {
                if first.is_some() {
                    return false;
                }
                *first = Some(line.to_string());
                true
            });
        }
        self.lines.lock().unwrap().push(line.to_string());
        self.send(Event::Text(serde_json::json!({ "log": line }).to_string()));
    }

    /// The page's nori: whether it is connected, what it plays, paused, its volume.
    pub fn nori(&self, status: serde_json::Value) {
        let text = serde_json::json!({ "nori": status }).to_string();
        *self.nori.lock().unwrap() = Some(text.clone());
        self.send(Event::Text(text));
    }

    /// The emulated time, ms.
    pub fn clock(&self, ms: u64) {
        self.chip_ms.send_replace(ms);
        self.send(Event::Text(serde_json::json!({ "clock": ms }).to_string()));
    }

    fn send(&self, event: Event) {
        // Nobody listening is fine: the page may not be open.
        let _ = self.events.send(event);
    }
}

fn screen_frame(screen: &[u16], rows: &Rows) -> Bytes {
    let (width, height) = (rows.x1 - rows.x0 + 1, rows.y1 - rows.y0 + 1);
    let mut frame = BytesMut::with_capacity(9 + 2 * width * height);
    frame.put_u8(b'S');
    for v in [rows.x0, rows.y0, width, height] {
        frame.put_u16_le(v as u16);
    }
    for y in rows.y0..=rows.y1 {
        screen[y * SIZE + rows.x0..=y * SIZE + rows.x1]
            .iter()
            .for_each(|&p| frame.put_u16_le(p));
    }
    frame.freeze()
}
