//! The 128×32 SSD1306 on I2C, as the `ssd1306` crate drives it: commands and their arguments
//! after a 0x00 control byte, display RAM after 0x40, written in horizontal addressing mode within
//! the column and page ranges last set. Each RAM byte is eight pixels down a page.

pub const WIDTH: usize = 128;
pub const PAGES: usize = 4;

pub struct Ssd1306 {
    /// Page-major: byte `page * WIDTH + x`, bit `y % 8` of page `y / 8`.
    pub ram: [u8; WIDTH * PAGES],
    pub on: bool,
    pub inverted: bool,
    columns: (usize, usize),
    pages: (usize, usize),
    x: usize,
    page: usize,
    /// The command whose arguments are coming, and them so far.
    command: Option<(u8, Vec<u8>)>,
}

/// The arguments a command takes.
fn arguments(command: u8) -> usize {
    match command {
        0x21 | 0x22 | 0xA3 => 2,
        0x26 | 0x27 => 6,
        0x29 | 0x2A => 5,
        0x20 | 0x81 | 0x8D | 0xA8 | 0xD3 | 0xD5 | 0xD9 | 0xDA | 0xDB => 1,
        _ => 0,
    }
}

impl Ssd1306 {
    pub fn new() -> Ssd1306 {
        Ssd1306 {
            ram: [0; WIDTH * PAGES],
            on: false,
            inverted: false,
            columns: (0, WIDTH - 1),
            pages: (0, PAGES - 1),
            x: 0,
            page: 0,
            command: None,
        }
    }

    /// Takes one I2C write (control byte first); whether what it shows changed.
    pub fn write(&mut self, bytes: &[u8]) -> bool {
        let Some((&control, rest)) = bytes.split_first() else {
            return false;
        };
        if control & 0x40 != 0 {
            rest.iter().for_each(|&b| self.data(b));
            !rest.is_empty()
        } else {
            let was = (self.on, self.inverted);
            rest.iter().for_each(|&b| self.command(b));
            (self.on, self.inverted) != was
        }
    }

    /// A command byte, or the next argument of the command before it.
    fn command(&mut self, byte: u8) {
        let (command, args) = match self.command.take() {
            Some((command, mut args)) => {
                args.push(byte);
                (command, args)
            }
            None => (byte, Vec::new()),
        };
        if args.len() < arguments(command) {
            self.command = Some((command, args));
            return;
        }
        match (command, &args[..]) {
            (0xAE | 0xAF, _) => self.on = command == 0xAF,
            (0xA6 | 0xA7, _) => self.inverted = command == 0xA7,
            (0x21, &[start, end]) => {
                self.columns = (start as usize % WIDTH, end as usize % WIDTH);
                self.x = self.columns.0;
            }
            (0x22, &[start, end]) => {
                self.pages = (start as usize % PAGES, end as usize % PAGES);
                self.page = self.pages.0;
            }
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        self.ram[self.page * WIDTH + self.x] = byte;
        if self.x < self.columns.1 {
            self.x += 1;
            return;
        }
        self.x = self.columns.0;
        self.page = if self.page < self.pages.1 {
            self.page + 1
        } else {
            self.pages.0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_fills_the_ranges_page_by_page() {
        let mut oled = Ssd1306::new();
        oled.write(&[0x00, 0x21, 126, 127, 0x22, 2, 3]);
        assert!(oled.write(&[0x40, 1, 2, 3, 4]));
        assert_eq!(oled.ram[2 * WIDTH + 126..2 * WIDTH + 128], [1, 2]);
        assert_eq!(oled.ram[3 * WIDTH + 126..3 * WIDTH + 128], [3, 4]);
    }

    #[test]
    fn arguments_are_not_commands() {
        let mut oled = Ssd1306::new();
        // Contrast 0xAF is an argument, not "display on".
        assert!(!oled.write(&[0x00, 0x81, 0xAF]));
        assert!(!oled.on);
        assert!(oled.write(&[0x00, 0xAF]));
        assert!(oled.on);
    }
}
