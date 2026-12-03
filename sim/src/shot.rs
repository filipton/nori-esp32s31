//! The screens as a picture, laid out as on the board: the round screen with the OLED under it.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::Result;

use crate::devices::gc9a01::SIZE;
use crate::hub::Hub;

/// The OLED's size, px, and how much bigger it is drawn.
const OLED: (usize, usize) = (128, 32);
const OLED_SCALE: usize = 2;
const MARGIN: usize = 16;

const BACKGROUND: [u8; 3] = [0x1b, 0x1d, 0x21];
/// A lit OLED pixel, as the page draws it.
const OLED_LIT: [u8; 3] = [0x9f, 0xd8, 0xff];

/// Saves the screens as a PNG at `path`.
pub fn save(hub: &Hub, path: &Path) -> Result<()> {
    let width = SIZE.max(OLED.0 * OLED_SCALE) + 2 * MARGIN;
    let height = MARGIN + SIZE + MARGIN + OLED.1 * OLED_SCALE + MARGIN;
    let mut image = vec![BACKGROUND; width * height];

    // The round screen, what is outside its circle not there.
    let screen = hub.screen_pixels();
    let left = (width - SIZE) / 2;
    let radius = SIZE as f32 / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 + 0.5 - radius, y as f32 + 0.5 - radius);
            if dx * dx + dy * dy <= radius * radius {
                image[(MARGIN + y) * width + left + x] = rgb(screen[y * SIZE + x]);
            }
        }
    }

    // The OLED: its RAM page by page, a byte a column of 8 pixels, the lowest bit on top.
    let top = MARGIN + SIZE + MARGIN;
    let left = (width - OLED.0 * OLED_SCALE) / 2;
    let frame = hub.oled_frame();
    if let [b'O', on, inverted, ram @ ..] = &frame[..] {
        for y in 0..OLED.1 {
            for x in 0..OLED.0 {
                let bit = ram
                    .get(y / 8 * OLED.0 + x)
                    .is_some_and(|b| b >> (y % 8) & 1 == 1);
                let colour = if *on == 1 && bit != (*inverted == 1) {
                    OLED_LIT
                } else {
                    [0, 0, 0]
                };
                for (sy, sx) in (0..OLED_SCALE).flat_map(|a| (0..OLED_SCALE).map(move |b| (a, b))) {
                    image[(top + y * OLED_SCALE + sy) * width + left + x * OLED_SCALE + sx] =
                        colour;
                }
            }
        }
    }

    let mut png = png::Encoder::new(
        BufWriter::new(File::create(path)?),
        width as u32,
        height as u32,
    );
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(image.as_flattened())?;
    Ok(())
}

/// The average colour of the middle of the round screen, a square of `side` px.
pub fn middle(hub: &Hub, side: usize) -> [u8; 3] {
    let screen = hub.screen_pixels();
    let from = (SIZE - side) / 2;
    let mut sum = [0u32; 3];
    for y in from..from + side {
        for x in from..from + side {
            let c = rgb(screen[y * SIZE + x]);
            (0..3).for_each(|i| sum[i] += c[i] as u32);
        }
    }
    sum.map(|s| (s / (side * side) as u32) as u8)
}

/// RGB565 to 8 bits a channel.
fn rgb(p: u16) -> [u8; 3] {
    let (r, g, b) = ((p >> 11) & 31, (p >> 5) & 63, p & 31);
    [
        (r << 3 | r >> 2) as u8,
        (g << 2 | g >> 4) as u8,
        (b << 3 | b >> 2) as u8,
    ]
}
