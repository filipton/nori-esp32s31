//! The ESP32-S31-Function-CoreBoard-1 as wired in the README, one co-simulation device: the round
//! screen on SPI2, the OLED and the codec on their I2C buses, the speaker on I2S, and the knob
//! and BOOT button, which the page drives at emulated times.

use std::sync::Arc;

use anyhow::Result;
use tokio::sync::mpsc;

use crate::cosim::Link;
use crate::cosim::proto::bus_request::Op;
use crate::cosim::proto::claim::What;
use crate::cosim::proto::emulator_message::Payload;
use crate::cosim::proto::{
    BusOp, BusReply, Claim, GpioClaim, GpioDrive, I2cClaim, I2cTransaction, I2sClaim, SpiClaim,
    SpiTransfer,
};
use crate::devices::es8311::Es8311;
use crate::devices::gc9a01::Gc9a01;
use crate::devices::ssd1306::Ssd1306;
use crate::hub::Hub;

const SCREEN_CLK: u32 = 20;
const SCREEN_MOSI: u32 = 21;
const SCREEN_DC: u32 = 22;
const SCREEN_CS: u32 = 23;
const OLED: (u32, u32, u32) = (0x3C, 44, 43);
const CODEC: (u32, u32, u32) = (0x18, 50, 51);
const SPEAKER: u32 = 56;
const KNOB_A: u32 = 47;
const KNOB_B: u32 = 48;
const KNOB_SWITCH: u32 = 49;
const BOOT: u32 = 61;
const INPUTS: [u32; 4] = [KNOB_A, KNOB_B, KNOB_SWITCH, BOOT];

/// The time between the knob's contacts changing in a turn, and between a button's edges: a fast
/// hand's pace (40 detents a second), however quickly the page or a scenario sends them.
const STEP_NS: u64 = 6_000_000;

/// How far ahead of the emulated time last heard an input is scheduled. The emulator does not wait
/// for its parts, so that time is behind its own by however long messages take: an input meant for
/// a time already passed comes at once, with the next, and two edges of the knob seem one.
const LEAD_NS: u64 = 50_000_000;
const PRESS_NS: u64 = 40_000_000;

/// The emulated time shown on the page moves on in steps of this, ms.
const CLOCK_MS: u64 = 100;

/// The quadrature states (B, A) of one detent clockwise, from the rest state where both are high:
/// the firmware reads clockwise as volume up.
const CLOCKWISE: [(bool, bool); 4] = [(false, true), (false, false), (true, false), (true, true)];

/// What the page or a scenario does to the board.
pub enum Input {
    /// One detent: clockwise if true.
    Turn(bool),
    /// The knob's switch pressed or let go.
    Knob(bool),
    /// A button pressed, held this long (ms of the chip's time), and let go.
    Press(Button, u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Knob,
    Boot,
}

impl Button {
    fn pin(self) -> u32 {
        match self {
            Button::Knob => KNOB_SWITCH,
            Button::Boot => BOOT,
        }
    }
}

pub fn claims() -> Vec<Claim> {
    let bit = |pin: u32| 1u64 << pin;
    let i2c = |(addr, scl, sda): (u32, u32, u32)| {
        What::I2c(I2cClaim {
            addr,
            scl_pin: Some(scl),
            sda_pin: Some(sda),
        })
    };
    [
        // The firmware drives the screen's chip select as a GPIO: its clock and data pads say which bus.
        What::Spi(SpiClaim {
            cs_pin: Some(SCREEN_CS),
            clk_pin: Some(SCREEN_CLK),
            mosi_pin: Some(SCREEN_MOSI),
            ..Default::default()
        }),
        i2c(OLED),
        i2c(CODEC),
        What::I2s(I2sClaim {
            dout_pin: Some(SPEAKER),
            ..Default::default()
        }),
        What::Gpio(GpioClaim {
            drive_pins: INPUTS.iter().map(|&p| bit(p)).sum(),
            ..Default::default()
        }),
    ]
    .into_iter()
    .map(|what| Claim { what: Some(what) })
    .collect()
}

struct Board {
    link: Link,
    hub: Arc<Hub>,
    screen: Gc9a01,
    oled: Ssd1306,
    codec: Es8311,
    /// The emulated time, and the earliest an input may be scheduled (they go in order).
    now_ns: u64,
    next_input_ns: u64,
    shown_ms: u64,
    rate: u32,
}

/// Plays the board until the emulator goes.
pub async fn run(link: Link, hub: Arc<Hub>, mut inputs: mpsc::Receiver<Input>) -> Result<()> {
    let mut board = Board {
        link,
        hub,
        screen: Gc9a01::new(),
        oled: Ssd1306::new(),
        codec: Es8311::new(),
        now_ns: 0,
        next_input_ns: 0,
        shown_ms: 0,
        rate: 44_100,
    };
    // Nothing pressed: the inputs are pulled up.
    for pin in INPUTS {
        board.drive(pin, true, 0).await?;
    }
    loop {
        tokio::select! {
            message = board.link.next() => {
                let Some(message) = message? else { return Ok(()) };
                board.now_ns = board.now_ns.max(message.sim_time_ns);
                if let Some(payload) = message.payload {
                    board.handle(payload).await?;
                }
                board.show_clock();
            }
            Some(input) = inputs.recv() => board.input(input).await?,
        }
    }
}

impl Board {
    async fn handle(&mut self, payload: Payload) -> Result<()> {
        match payload {
            Payload::BusRequest(request) => {
                let reply = match request.op {
                    Some(Op::I2c(t)) => Some(self.i2c(t)),
                    Some(Op::Spi(t)) => self.spi(t),
                    None => None,
                };
                if let Some(reply) = reply {
                    self.link
                        .send(
                            Payload::BusReply(BusReply {
                                correlation_id: request.correlation_id,
                                ..reply
                            }),
                            0,
                        )
                        .await?;
                }
            }
            Payload::I2sFormat(format) if !format.receive => self.rate = format.sample_rate_hz,
            Payload::I2sOut(out) => self.speaker(&out.pcm),
            _ => {}
        }
        Ok(())
    }

    fn i2c(&mut self, t: I2cTransaction) -> BusReply {
        let data = match (t.addr, t.read_len as usize) {
            (addr, read) if addr == OLED.0 => {
                if self.oled.write(&t.write) {
                    self.hub.oled(&self.oled);
                }
                vec![0; read]
            }
            (addr, read) if addr == CODEC.0 => self.codec.transfer(&t.write, read),
            _ => {
                return BusReply {
                    ack: false,
                    op: BusOp::I2c.into(),
                    ..Default::default()
                };
            }
        };
        BusReply {
            ack: true,
            data,
            op: BusOp::I2c.into(),
            ..Default::default()
        }
    }

    /// The answer to a read: a write has none.
    fn spi(&mut self, t: SpiTransfer) -> Option<BusReply> {
        if let Some(command) = t.cmd.filter(|c| !c.data.is_empty()) {
            self.screen.transfer(&command.data, false);
        }
        let data = t.pin_levels >> SCREEN_DC & 1 == 1;
        if let Some(rows) = self.screen.transfer(&t.tx, data) {
            self.hub.screen(&self.screen.pixels, &rows);
        }
        // Nothing reads the screen back: a read gets zeros.
        (t.rx_len > 0).then(|| BusReply {
            ack: true,
            data: vec![0; t.rx_len as usize],
            op: BusOp::Spi.into(),
            ..Default::default()
        })
    }

    /// 32-bit stereo from the chip, at the codec's volume, to 16-bit for the page.
    fn speaker(&self, pcm: &[u8]) {
        let gain = self.codec.gain();
        let samples: Vec<i16> = pcm
            .as_chunks::<4>()
            .0
            .iter()
            .map(|s| ((i32::from_le_bytes(*s) >> 16) as f32 * gain) as i16)
            .collect();
        self.hub.audio(self.rate, &samples);
    }

    async fn input(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Turn(clockwise) => {
                // Anticlockwise, A and B swap roles.
                for &(first, second) in &CLOCKWISE {
                    let (b, a) = if clockwise {
                        (first, second)
                    } else {
                        (second, first)
                    };
                    let at = self.schedule(STEP_NS);
                    self.drive(KNOB_B, b, at).await?;
                    self.drive(KNOB_A, a, at).await?;
                }
            }
            Input::Knob(pressed) => {
                let at = self.schedule(PRESS_NS);
                self.drive(KNOB_SWITCH, !pressed, at).await?;
            }
            Input::Press(button, ms) => {
                let down = self.schedule(PRESS_NS);
                self.drive(button.pin(), false, down).await?;
                let up = self.schedule(ms * 1_000_000);
                self.drive(button.pin(), true, up).await?;
            }
        }
        Ok(())
    }

    /// The emulated time for the next input: `after` the input before it, and `LEAD_NS` after now.
    fn schedule(&mut self, after: u64) -> u64 {
        self.next_input_ns = (self.next_input_ns + after).max(self.now_ns + LEAD_NS);
        self.next_input_ns
    }

    async fn drive(&mut self, pin: u32, level: bool, at_ns: u64) -> Result<()> {
        self.link
            .send(Payload::GpioDrive(GpioDrive { pin, level }), at_ns)
            .await
    }

    fn show_clock(&mut self) {
        let ms = self.now_ns / 1_000_000;
        if ms >= self.shown_ms + CLOCK_MS {
            self.shown_ms = ms;
            self.hub.clock(ms);
        }
    }
}
