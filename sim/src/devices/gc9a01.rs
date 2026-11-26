//! The round 240×240 GC9A01, as much of it as the firmware uses: a window set with CASET and
//! RASET, then RGB565 pixels after RAMWR, big-endian. D/C low is a command, high its data.

pub const SIZE: usize = 240;

const CASET: u8 = 0x2A;
const RASET: u8 = 0x2B;
const RAMWR: u8 = 0x2C;

/// Rows `y0..y1` of the window, which changed.
#[derive(Debug, PartialEq)]
pub struct Rows {
    pub x0: usize,
    pub x1: usize,
    pub y0: usize,
    pub y1: usize,
}

pub struct Gc9a01 {
    pub pixels: Vec<u16>,
    command: u8,
    args: Vec<u8>,
    /// The window, inclusive, and where the next pixel goes.
    columns: (usize, usize),
    rows: (usize, usize),
    x: usize,
    y: usize,
    /// The first byte of a pixel whose second is in the next transfer.
    half: Option<u8>,
    /// The row of the last pixel drawn.
    drawn: Option<usize>,
}

impl Gc9a01 {
    pub fn new() -> Gc9a01 {
        Gc9a01 {
            pixels: vec![0; SIZE * SIZE],
            command: 0,
            args: Vec::new(),
            columns: (0, SIZE - 1),
            rows: (0, SIZE - 1),
            x: 0,
            y: 0,
            half: None,
            drawn: None,
        }
    }

    /// Takes the bytes of one transfer, sent with D/C at `data`; the rows it drew, if any.
    pub fn transfer(&mut self, bytes: &[u8], data: bool) -> Option<Rows> {
        if !data {
            if let Some(&command) = bytes.last() {
                self.command = command;
                self.args.clear();
                self.half = None;
                if command == RAMWR {
                    (self.x, self.y) = (self.columns.0, self.rows.0);
                }
            }
            return None;
        }
        match self.command {
            CASET | RASET => {
                self.args.extend_from_slice(bytes);
                if let [a, b, c, d] = self.args[..] {
                    let range = (
                        u16::from_be_bytes([a, b]) as usize,
                        u16::from_be_bytes([c, d]) as usize,
                    );
                    let range = (range.0.min(SIZE - 1), range.1.min(SIZE - 1));
                    if self.command == CASET {
                        self.columns = range
                    } else {
                        self.rows = range
                    }
                }
                None
            }
            RAMWR => self.write(bytes),
            _ => None,
        }
    }

    fn write(&mut self, mut bytes: &[u8]) -> Option<Rows> {
        let first = self.y;
        self.drawn = None;
        if let Some(hi) = self.half.take() {
            let Some((&lo, rest)) = bytes.split_first() else {
                self.half = Some(hi);
                return None;
            };
            self.put(u16::from_be_bytes([hi, lo]));
            bytes = rest;
        }
        let (pairs, rest) = bytes.as_chunks::<2>();
        for pair in pairs {
            self.put(u16::from_be_bytes(*pair));
        }
        self.half = rest.first().copied();
        let last = self.drawn?;
        Some(Rows {
            x0: self.columns.0,
            x1: self.columns.1,
            y0: first,
            y1: last,
        })
    }

    fn put(&mut self, pixel: u16) {
        if self.y > self.rows.1 {
            return;
        }
        self.pixels[self.y * SIZE + self.x] = pixel;
        self.drawn = Some(self.y);
        self.x += 1;
        if self.x > self.columns.1 {
            self.x = self.columns.0;
            self.y += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(lcd: &mut Gc9a01, x: (u16, u16), y: (u16, u16)) {
        for (command, (a, b)) in [(CASET, x), (RASET, y)] {
            lcd.transfer(&[command], false);
            lcd.transfer(&[a.to_be_bytes(), b.to_be_bytes()].concat(), true);
        }
        lcd.transfer(&[RAMWR], false);
    }

    #[test]
    fn pixels_fill_the_window_row_by_row() {
        let mut lcd = Gc9a01::new();
        window(&mut lcd, (10, 12), (5, 6));
        let rows = lcd.transfer(&[0x12, 0x34, 0xAB, 0xCD, 0, 1, 0, 2], true);
        assert_eq!(
            rows,
            Some(Rows {
                x0: 10,
                x1: 12,
                y0: 5,
                y1: 6
            })
        );
        assert_eq!(lcd.pixels[5 * SIZE + 10], 0x1234);
        assert_eq!(lcd.pixels[5 * SIZE + 11], 0xABCD);
        assert_eq!(lcd.pixels[6 * SIZE + 10], 2);
    }

    #[test]
    fn a_pixel_may_be_split_between_transfers() {
        let mut lcd = Gc9a01::new();
        window(&mut lcd, (0, 239), (0, 239));
        lcd.transfer(&[0x12], true);
        lcd.transfer(&[0x34], true);
        assert_eq!(lcd.pixels[0], 0x1234);
    }
}
