//! The volume ring round the edge: it grows in when the volume changes, its level glides to it, and it
//! thins away a moment after.

use alloc::vec::Vec;

use embassy_time::{Duration, Instant};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;

use super::draw::block_rects;
use super::lcd::Lcd;
use super::{SIZE, mix, sqrt};
use crate::psram;

/// Its radii, px from the center, and its sweep, from the bottom left round through the top to the
/// bottom right.
pub const OUTER: f32 = 120.0;
const WIDTH: f32 = 9.0;
const SWEEP: f32 = 270.0;

/// What may change when it is drawn, px from the center.
const BAND_INNER: f32 = OUTER - WIDTH - 2.0;
const BAND_OUTER: f32 = OUTER + 2.0;

/// How long it takes to grow in, and its level to catch up with the volume, ms.
const GROW_MS: f32 = 220.0;
const GLIDE_MS: f32 = 90.0;
/// How long it stays after the volume last changed.
const STAYS_MS: u64 = 1500;

/// Its filled part: nori's Autumn accent, kaki persimmon (#E8743B, crates/look's dark palette).
const KAKI: Rgb565 = Rgb565::new(0xe8 >> 3, 0x74 >> 2, 0x3b >> 3);

pub struct Ring {
    /// How much of it is shown, 0 to 1: it grows in from the edge and thins away.
    shown: f32,
    /// The volume it shows, gliding to `target`.
    level: f32,
    target: f32,
    /// When it starts going.
    pub until: Option<Instant>,
    /// When it last moved.
    at: Instant,
}

/// The ring as drawn: its width, px, and the volume it shows.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub width: f32,
    level: f32,
}

impl Ring {
    pub fn new() -> Ring {
        Ring {
            shown: 0.0,
            level: 0.0,
            target: 0.0,
            until: None,
            at: Instant::now(),
        }
    }

    /// The volume changed: it shows, and glides to it.
    pub fn show(&mut self, volume: f32) {
        if self.shown == 0.0 {
            self.level = volume;
        }
        self.target = volume;
        self.until = Some(Instant::now() + Duration::from_millis(STAYS_MS));
    }

    /// Moves it a frame on; whether it still moves.
    pub fn step(&mut self) -> bool {
        let now = Instant::now();
        let ms = (now - self.at).as_millis().min(100) as f32;
        self.at = now;
        if self.until.is_some_and(|u| now >= u) {
            self.until = None;
        }
        let goal = if self.until.is_some() { 1.0 } else { 0.0 };
        // In and away over GROW_MS, eased both ways (`look`).
        let by = ms / GROW_MS;
        self.shown = if (goal - self.shown).abs() <= by {
            goal
        } else {
            self.shown + by * (goal - self.shown).signum()
        };
        // The level closes most of the way to the volume in GLIDE_MS.
        let left = libm::expf(-ms / GLIDE_MS * 3.0);
        self.level = if (self.target - self.level).abs() < 0.003 {
            self.target
        } else {
            self.target + (self.level - self.target) * left
        };
        self.shown != goal || self.level != self.target
    }

    pub fn look(&self) -> Look {
        let s = self.shown;
        Look {
            width: WIDTH * s * s * (3.0 - 2.0 * s),
            level: self.level,
        }
    }
}

/// A pixel's place from the center: its offset, its radius and its degrees along the ring's sweep
/// (from the bottom left round through the top; none away from the ring, where it is not needed).
#[derive(Clone, Copy)]
pub struct Polar {
    dx: f32,
    dy: f32,
    r: f32,
    along: f32,
}

impl Polar {
    pub fn of(x: usize, y: usize) -> Polar {
        let c = SIZE as f32 / 2.0;
        let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
        let r = sqrt(dx * dx + dy * dy);
        let along = if r >= BAND_INNER {
            libm::atan2f(dx, -dy).to_degrees() + SWEEP / 2.0
        } else {
            0.0
        };
        Polar { dx, dy, r, along }
    }
}

/// The ring's band worked out once: the rectangles it goes in and where each of their pixels is.
pub struct Band {
    rects: Vec<(usize, usize, usize, usize)>,
    polar: Vec<Polar>,
}

impl Band {
    pub fn new() -> Band {
        let mut rects = Vec::new();
        block_rects(BAND_INNER, BAND_OUTER, |x0, x1, y0, y1| {
            rects.push((x0, x1, y0, y1))
        });
        let n = rects
            .iter()
            .map(|(x0, x1, y0, y1)| (x1 - x0) * (y1 - y0))
            .sum();
        let mut polar = psram::vec(
            Polar {
                dx: 0.0,
                dy: 0.0,
                r: 0.0,
                along: 0.0,
            },
            n,
        );
        let places = rects.iter().flat_map(|&(x0, x1, y0, y1)| {
            (y0..y1).flat_map(move |y| (x0..x1).map(move |x| Polar::of(x, y)))
        });
        for (p, place) in polar.iter_mut().zip(places) {
            *p = place;
        }
        Band { rects, polar }
    }

    /// Sends the band: `front` with the ring over it.
    pub async fn draw(
        &self,
        lcd: &mut Lcd,
        front: &[Rgb565],
        ring: Look,
    ) -> Result<(), esp_hal::spi::Error> {
        let ends = Ends::of(ring);
        let mut polar = self.polar.iter();
        for &(x0, x1, y0, y1) in &self.rects {
            lcd.rect(x0, x1, y0, y1, |x, y| {
                compose(*polar.next().unwrap(), front[y * SIZE + x], ring, &ends)
            })
            .await?;
        }
        Ok(())
    }
}

/// The ring's round ends this frame: the middle of its band, and where the sweep starts, ends and
/// the level reaches.
pub struct Ends {
    half: f32,
    middle: f32,
    start: (f32, f32),
    end: (f32, f32),
    level: (f32, f32),
    level_along: f32,
}

impl Ends {
    pub fn of(ring: Look) -> Ends {
        let half = ring.width / 2.0;
        let middle = OUTER - half;
        let at = |along: f32| {
            let t = (along - SWEEP / 2.0).to_radians();
            (middle * libm::sinf(t), -middle * libm::cosf(t))
        };
        let level_along = ring.level * SWEEP;
        Ends {
            half,
            middle,
            start: at(0.0),
            end: at(SWEEP),
            level: at(level_along),
            level_along,
        }
    }
}

/// The pixel at `p`: `under`, with the ring over it where it is. The ring is a band with round ends
/// against the edge: a dark track (the picture darkened, dark grey at least, to be seen on black) the
/// whole sweep, and persimmon over it up to its level. Its edges are smoothed.
pub fn compose(p: Polar, under: Rgb565, ring: Look, e: &Ends) -> Rgb565 {
    if ring.width <= 0.0 || p.r < OUTER - ring.width - 1.0 || p.r > OUTER + 1.0 {
        return under;
    }
    let reach = (e.half + 0.5) * (e.half + 0.5);
    let d2 = |(x, y): (f32, f32)| (p.dx - x) * (p.dx - x) + (p.dy - y) * (p.dy - y);
    // How much of the pixel a round-ended arc from the start to `upto` degrees, ending at `end`, covers.
    let cover = |upto: f32, end: (f32, f32)| {
        let d = if (0.0..=upto).contains(&p.along) {
            (p.r - e.middle).abs()
        } else {
            let near = d2(e.start).min(d2(end));
            if near >= reach {
                return 0.0;
            }
            sqrt(near)
        };
        (e.half - d + 0.5).clamp(0.0, 1.0)
    };
    let track = cover(SWEEP, e.end);
    if track <= 0.0 {
        return under;
    }
    let dark = Rgb565::new(
        (under.r() / 4).max(5),
        (under.g() / 4).max(10),
        (under.b() / 4).max(5),
    );
    let fill = cover(e.level_along, e.level);
    let shown = mix(under, dark, track);
    if fill > 0.0 {
        mix(shown, KAKI, fill)
    } else {
        shown
    }
}
