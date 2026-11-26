//! The picture under the ring: nori's wordmark, or the song's cover, and how it is shown smaller
//! while paused.

use embassy_time::Instant;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::pixelcolor::raw::RawU16;
use embedded_graphics::prelude::*;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use super::{SIZE, mix, sqrt};
use crate::psram;
use crate::stream::Stream;

/// nori's wordmark in its dark colors (`tools/logo.py`).
const LOGO: &[u8] = include_bytes!("../../assets/logo.rgb565");
const LOGO_W: usize = 180;
const LOGO_H: usize = 75;

/// The largest cover side decoded; bigger ones are skipped.
const COVER_MAX: usize = 1024;

/// The wordmark, centered on black.
pub fn logo(base: &mut [Rgb565]) {
    base.fill(Rgb565::BLACK);
    let (x0, y0) = ((SIZE - LOGO_W) / 2, (SIZE - LOGO_H) / 2);
    for (i, px) in LOGO.as_chunks::<2>().0.iter().enumerate() {
        let (x, y) = (i % LOGO_W, i / LOGO_W);
        base[(y0 + y) * SIZE + x0 + x] = RawU16::new(u16::from_le_bytes(*px)).into();
    }
}

/// Cover `id`, its middle square scaled to fill the screen, into `base`; none if it is not held or
/// does not decode.
pub fn cover(stream: &Stream, id: u32, base: &mut [Rgb565]) -> Option<()> {
    let jpeg = stream.with(|s| {
        let held = s.covers.get(id)?;
        let mut copy = psram::try_vec(0u8, held.len())?;
        copy.copy_from_slice(held);
        Some(copy)
    });
    let Some(jpeg) = jpeg else {
        log::warn!("screen: cover {id} is not held");
        return None;
    };
    let started = Instant::now();
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(COVER_MAX)
        .set_max_height(COVER_MAX);
    // On the heap (PSRAM): it is 29 KB, most of what this core's stack could hold.
    let mut decoder = alloc::boxed::Box::new(JpegDecoder::new_with_options(
        ZCursor::new(&jpeg[..]),
        options,
    ));
    if let Err(e) = decoder.decode_headers() {
        log::warn!("screen: cover {id}: {e:?}");
        return None;
    }
    let info = decoder.info()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let Some(mut rgb) = psram::try_vec(0u8, w * h * 3) else {
        log::warn!("screen: cover {id}: no room to decode {w}×{h}");
        return None;
    };
    if let Err(e) = decoder.decode_into(&mut rgb) {
        log::warn!("screen: cover {id}: {e:?}");
        return None;
    }
    fill(&rgb, w, h, base);
    log::info!(
        "screen: cover {id}, {w}×{h}, shown in {} ms",
        started.elapsed().as_millis()
    );
    Some(())
}

/// The middle square of a `w`×`h` RGB image, scaled to the screen: each pixel the average of the
/// pixels it covers when smaller, the nearest when larger.
fn fill(rgb: &[u8], w: usize, h: usize, base: &mut [Rgb565]) {
    let side = w.min(h);
    let (ox, oy) = ((w - side) / 2, (h - side) / 2);
    let span = |i: usize| {
        let start = i * side / SIZE;
        (start, ((i + 1) * side / SIZE).max(start + 1))
    };
    for y in 0..SIZE {
        let (y0, y1) = span(y);
        for x in 0..SIZE {
            let (x0, x1) = span(x);
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                let row = &rgb[((oy + sy) * w + ox + x0) * 3..((oy + sy) * w + ox + x1) * 3];
                for px in row.as_chunks::<3>().0 {
                    for (s, c) in sum.iter_mut().zip(px) {
                        *s += *c as u32;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let [r, g, b] = sum.map(|s| s / n);
            base[y * SIZE + x] = Rgb565::new((r >> 3) as u8, (g >> 2) as u8, (b >> 3) as u8);
        }
    }
}

/// The picture at `x`, `y` when it is shown at `scale` of its size: a circle in the middle, black
/// round it, its edge smoothed.
pub fn place(base: &[Rgb565], scale: f32, x: usize, y: usize) -> Rgb565 {
    if scale >= 1.0 {
        return base[y * SIZE + x];
    }
    let c = SIZE as f32 / 2.0;
    let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
    let edge = scale * c - sqrt(dx * dx + dy * dy) + 0.5;
    if edge <= 0.0 {
        return Rgb565::BLACK;
    }
    let (sx, sy) = ((c + dx / scale) as usize, (c + dy / scale) as usize);
    let px = base[sy.min(SIZE - 1) * SIZE + sx.min(SIZE - 1)];
    if edge >= 1.0 {
        px
    } else {
        mix(Rgb565::BLACK, px, edge)
    }
}
