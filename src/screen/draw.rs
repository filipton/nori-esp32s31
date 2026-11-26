//! What goes to the display each frame: the whole screen, or only the rows a circle or a band of it
//! covers, the display being slow to start a rectangle.

use alloc::vec::Vec;

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use esp_hal::spi::Error;

use super::lcd::Lcd;
use super::ring::{self, Ends, Look, Polar, compose};
use super::{SIZE, mix, sqrt};

/// Rows sent together: each block of them goes as one or two rectangles; a whole screen goes a block
/// at a time.
pub const BLOCK: usize = 8;

/// Calls `run` with each row's runs of pixels from `inner` to `outer` px from the center: left and
/// right of the hole, or one where the row misses it.
pub fn runs(inner: f32, outer: f32, mut run: impl FnMut(usize, usize, usize)) {
    let c = SIZE as f32 / 2.0;
    let inner = inner.max(0.0);
    for y in 0..SIZE {
        let dy = y as f32 + 0.5 - c;
        if dy.abs() >= outer {
            continue;
        }
        let o = sqrt(outer * outer - dy * dy);
        let i = if dy.abs() < inner {
            sqrt(inner * inner - dy * dy)
        } else {
            0.0
        };
        let clamp = |x: f32| (x.max(0.0) as usize).min(SIZE);
        let (l0, l1, r0, r1) = (clamp(c - o), clamp(c - i), clamp(c + i), clamp(c + o + 1.0));
        if i == 0.0 {
            run(y, l0, r1);
        } else {
            run(y, l0, l1);
            run(y, r0, r1);
        }
    }
}

/// Calls `rect` with rectangles (x and y ranges) of up to [`BLOCK`] rows that hold everything from
/// `inner` to `outer` px from the center, with some pixels either side.
pub fn block_rects(inner: f32, outer: f32, mut rect: impl FnMut(usize, usize, usize, usize)) {
    // Each row's extent left of the middle and right of it.
    let mut rows = [(SIZE, 0, SIZE, 0); SIZE];
    runs(inner, outer, |y, a, b| {
        let r = &mut rows[y];
        if b > a && a < SIZE / 2 {
            (r.0, r.1) = (r.0.min(a), r.1.max(b));
        }
        if b > a && b > SIZE / 2 {
            (r.2, r.3) = (r.2.min(a.max(SIZE / 2)), r.3.max(b));
        }
    });
    for top in (0..SIZE).step_by(BLOCK) {
        let (mut l0, mut l1, mut r0, mut r1) = (SIZE, 0, SIZE, 0);
        let (mut y0, mut y1) = (SIZE, 0);
        for (y, r) in rows.iter().enumerate().skip(top).take(BLOCK) {
            if r.1 > r.0 || r.3 > r.2 {
                (y0, y1) = (y0.min(y), y1.max(y + 1));
                (l0, l1, r0, r1) = (l0.min(r.0), l1.max(r.1), r0.min(r.2), r1.max(r.3));
            }
        }
        if y1 <= y0 {
            continue;
        }
        if l1 >= r0 || l1 <= l0 || r1 <= r0 {
            rect(l0.min(r0), r1.max(l1), y0, y1);
        } else {
            rect(l0, l1, y0, y1);
            rect(r0, r1, y0, y1);
        }
    }
}

/// Sends everything from `inner` to `outer` px from the center, in [`block_rects`]: `front` with the
/// ring over it.
pub async fn blocks(
    lcd: &mut Lcd,
    front: &[Rgb565],
    inner: f32,
    outer: f32,
    ring: Look,
) -> Result<(), Error> {
    let ends = Ends::of(ring);
    let mut rects = Vec::with_capacity(2 * SIZE / BLOCK);
    block_rects(inner, outer, |x0, x1, y0, y1| rects.push((x0, x1, y0, y1)));
    for (x0, x1, y0, y1) in rects {
        lcd.rect(x0, x1, y0, y1, |x, y| {
            compose(Polar::of(x, y), front[y * SIZE + x], ring, &ends)
        })
        .await?;
    }
    Ok(())
}

/// Sends the whole screen: `base` at `scale` (kept in `front`), the ring over it.
pub async fn whole(
    lcd: &mut Lcd,
    base: &[Rgb565],
    front: &mut [Rgb565],
    scale: f32,
    ring: Look,
) -> Result<(), Error> {
    let ends = Ends::of(ring);
    let c = SIZE as f32 / 2.0;
    let scale = scale.min(1.0);
    let radius = scale * c;
    // The picture's row or column each of the screen's shows, worked out once.
    let from: [usize; SIZE] =
        core::array::from_fn(|i| ((c + (i as f32 + 0.5 - c) / scale) as usize).min(SIZE - 1));
    // In quarter pixels squared (offsets doubled, so whole numbers): inside the picture, outside it,
    // and where the ring may be.
    let sq = |r: f32| (4.0 * r * r) as i32;
    let (inside, outside) = (sq((radius - 1.0).max(0.0)), sq(radius + 1.0));
    let (near, far) = (
        sq((ring::OUTER - ring.width - 1.0).max(0.0)),
        sq(ring::OUTER + 1.0),
    );
    let ringed = ring.width > 0.0;
    lcd.rect(0, SIZE, 0, SIZE, |x, y| {
        let (dx, dy) = (
            2 * x as i32 + 1 - SIZE as i32,
            2 * y as i32 + 1 - SIZE as i32,
        );
        let r2 = dx * dx + dy * dy;
        let under = if r2 >= outside {
            Rgb565::BLACK
        } else {
            let px = base[from[y] * SIZE + from[x]];
            if r2 <= inside {
                px
            } else {
                mix(
                    Rgb565::BLACK,
                    px,
                    (radius - sqrt(r2 as f32) / 2.0 + 0.5).clamp(0.0, 1.0),
                )
            }
        };
        front[y * SIZE + x] = under;
        if ringed && r2 >= near && r2 <= far {
            compose(Polar::of(x, y), under, ring, &ends)
        } else {
            under
        }
    })
    .await
}
