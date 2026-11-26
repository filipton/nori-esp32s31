//! The round 240×240 GC9A01 display on SPI2: SCL (clock) GPIO20, SDA (MOSI) GPIO21, DC GPIO22, CS GPIO23,
//! RST GPIO24. The song's cover while one is heard, nori's wordmark on black otherwise, and for a
//! moment after the volume changes a thin ring of it round the edge. The display only listens (no
//! MISO), so the code cannot tell whether it is there.

mod draw;
mod lcd;
mod picture;
mod ring;

// The FPU's square root: libm's is done in software.
use core::f32::math::sqrt;

use embassy_futures::select::select;
use embassy_time::{Duration, Instant, Timer};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
pub use lcd::Pins;

use crate::psram;
use crate::stream::Stream;
use lcd::Lcd;
use ring::{Band, Ring};

const SIZE: usize = 240;

/// The picture's size while paused, and how quickly it eases to a size (ms for most of the way a third).
const PAUSED_SCALE: f32 = 0.72;
const SCALE_MS: f32 = 110.0;
/// A new picture stays big this long even while paused: a song skipped to plays right after.
const PAUSE_AFTER_MS: u64 = 1500;

/// A new picture opens from the center over this long, out to the corners.
const OPEN_MS: u64 = 450;
const OPEN_RADIUS: f32 = 171.0;

/// A frame while something moves.
const FRAME_MS: u64 = 16;

/// What the screen shows under the ring.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Showing {
    Logo,
    Cover(u32),
}

pub async fn run(p: Pins, stream: &'static Stream) {
    let Some(mut lcd) = Lcd::new(p) else { return };

    // The picture to show, and the one on the screen under the ring (the new one as it opens).
    let mut base = psram::vec(Rgb565::BLACK, SIZE * SIZE);
    let mut front = psram::vec(Rgb565::BLACK, SIZE * SIZE);
    let mut showing = None;
    // A new picture opening from the center: when it began and the radius drawn so far.
    let mut opening: Option<(Instant, f32)> = None;
    let mut ring = Ring::new();
    let mut drawn_ring = ring.look();
    let mut volume_seen: Option<f32> = None;
    let band = Band::new();
    // How big the picture is shown: smaller while paused. What was last drawn, and when it moved.
    let (mut scale, mut drawn_scale, mut scaled_at) = (1.0f32, 1.0f32, Instant::now());
    let mut pause_after = Instant::now();

    loop {
        let (want, cast, volume, paused) = stream.with(|s| {
            let want = match (s.cast, &s.now) {
                (true, Some(now)) => now.cover.map_or(Showing::Logo, Showing::Cover),
                _ => Showing::Logo,
            };
            (
                want,
                s.cast,
                s.volume,
                s.cast && s.now.is_some() && s.paused,
            )
        });

        if showing != Some(want) {
            match want {
                Showing::Cover(id) if picture::cover(stream, id, &mut base).is_some() => {}
                _ => picture::logo(&mut base),
            }
            showing = Some(want);
            opening = Some((Instant::now(), 0.0));
            // A new song opens big: skipped to while paused, it plays a moment later.
            (scale, drawn_scale) = (1.0, 1.0);
            pause_after = Instant::now() + Duration::from_millis(PAUSE_AFTER_MS);
        }

        // The picture eases to its size: smaller while paused (not straight after a new one opens).
        let goal = if paused && Instant::now() >= pause_after {
            PAUSED_SCALE
        } else {
            1.0
        };
        let ms = scaled_at.elapsed().as_millis().min(100) as f32;
        scaled_at = Instant::now();
        scale = if (goal - scale).abs() < 0.002 {
            goal
        } else {
            goal + (scale - goal) * libm::expf(-ms / SCALE_MS)
        };

        // A change of the volume during a cast (from the knob or from nori) shows the ring.
        if cast && volume_seen.is_some_and(|seen| seen != volume) {
            ring.show(volume);
        }
        volume_seen = cast.then_some(volume);

        // A failed draw is logged by `Lcd::rect`; the next frame draws again.
        let moving = ring.step();
        let look = ring.look();
        if let Some((began, radius)) = opening {
            let t = (began.elapsed().as_millis() as f32 / OPEN_MS as f32).min(1.0);
            let to = (1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)) * OPEN_RADIUS;
            draw::runs(radius, to, |y, x0, x1| {
                for x in x0..x1 {
                    front[y * SIZE + x] = picture::place(&base, drawn_scale, x, y);
                }
            });
            _ = draw::blocks(&mut lcd, &front, radius, to, look).await;
            opening = (t < 1.0).then_some((began, to));
        }
        if opening.is_none() && scale != drawn_scale {
            _ = draw::whole(&mut lcd, &base, &mut front, scale, look).await;
            (drawn_scale, drawn_ring) = (scale, look);
        } else if look != drawn_ring {
            _ = band.draw(&mut lcd, &front, look).await;
            drawn_ring = look;
        }

        let holding = paused && scale == 1.0 && Instant::now() < pause_after;
        if opening.is_some() || moving || scale != goal || holding {
            _ = select(stream.screen.wait(), Timer::after_millis(FRAME_MS)).await;
        } else if let Some(until) = ring.until {
            _ = select(stream.screen.wait(), Timer::at(until)).await;
        } else {
            stream.screen.wait().await;
        }
    }
}

/// `a` toward `b` by `t`, 0 to 1.
fn mix(a: Rgb565, b: Rgb565, t: f32) -> Rgb565 {
    let t = (t * 256.0) as i32;
    let m = |a: u8, b: u8| (a as i32 + (((b as i32 - a as i32) * t + 128) >> 8)) as u8;
    Rgb565::new(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}
