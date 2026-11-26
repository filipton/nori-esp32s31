//! What the page shows, kept for a page that opens late, and each change as it happens, encoded
//! the way the page reads it: binary frames tagged with a byte, text frames JSON.

use std::sync::Mutex;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::sync::broadcast;

use crate::devices::gc9a01::{Rows, SIZE};
use crate::devices::ssd1306::Ssd1306;

#[derive(Clone)]
pub enum Event {
    Binary(Bytes),
    Text(String),
}

pub struct Hub {
    screen: Mutex<Vec<u16>>,
    oled: Mutex<Bytes>,
    events: broadcast::Sender<Event>,
}

impl Hub {
    pub fn new() -> Hub {
        Hub {
            screen: Mutex::new(vec![0; SIZE * SIZE]),
            oled: Mutex::new(Bytes::new()),
            events: broadcast::channel(1024).0,
        }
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
        [
            Some(Event::Binary(screen_frame(&screen, &whole))),
            (!oled.is_empty()).then_some(Event::Binary(oled)),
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
    }

    /// Sound the speaker plays: `A`, the sample rate (u32 LE), then 16-bit stereo samples (LE).
    pub fn audio(&self, rate: u32, samples: &[i16]) {
        let mut frame = BytesMut::with_capacity(5 + 2 * samples.len());
        frame.put_u8(b'A');
        frame.put_u32_le(rate);
        samples.iter().for_each(|&s| frame.put_i16_le(s));
        self.send(Event::Binary(frame.freeze()));
    }

    /// A line of the firmware's or the emulator's output.
    pub fn log(&self, line: &str) {
        self.send(Event::Text(serde_json::json!({ "log": line }).to_string()));
    }

    /// The emulated time, ms.
    pub fn clock(&self, ms: u64) {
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
