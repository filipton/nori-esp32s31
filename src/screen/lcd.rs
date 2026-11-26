//! The GC9A01 itself: set up by mipidsi, then sent rectangles of pixels over SPI with DMA, each piece
//! made while the one before goes out.

use embassy_futures::join::join;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_hal::spi::SpiBus;
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::Async;
use esp_hal::delay::Delay;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::peripherals::{DMA_AXI_CH0, GPIO20, GPIO21, GPIO22, GPIO23, GPIO24, SPI2};
use esp_hal::spi::Error;
use esp_hal::spi::Mode;
use esp_hal::spi::master::{Config, Spi, SpiDma};
use esp_hal::time::Rate;
use mipidsi::Builder;
use mipidsi::interface::SpiInterface;
use mipidsi::models::GC9A01;
use mipidsi::options::{ColorInversion, ColorOrder};
use static_cell::StaticCell;

use super::SIZE;
use super::draw::BLOCK;

/// The display's SPI clock. Lower it if the picture shows noise: long wires can't carry it.
const SPI_MHZ: u32 = 80;

/// Bytes of pixels sent at a time: a block of rows across the screen.
const CHUNK_BYTES: usize = SIZE * BLOCK * 2;
/// A rectangle this small goes without DMA, which is slower to start than it is to send.
const SMALL_BYTES: usize = 1024;

pub struct Pins {
    pub spi: SPI2<'static>,
    pub dma: DMA_AXI_CH0<'static>,
    pub sck: GPIO20<'static>,
    pub mosi: GPIO21<'static>,
    pub dc: GPIO22<'static>,
    pub cs: GPIO23<'static>,
    pub rst: GPIO24<'static>,
}

pub struct Lcd {
    spi: SpiDma<'static, Async>,
    dc: Output<'static>,
    cs: Output<'static>,
    /// Held so it stays high: the display resets with it low.
    _rst: Option<Output<'static>>,
    bufs: [&'static mut [u8; CHUNK_BYTES]; 2],
}

impl Lcd {
    /// Sets the display up; none if it could not be.
    pub fn new(p: Pins) -> Option<Lcd> {
        let config = Config::default()
            .with_frequency(Rate::from_mhz(SPI_MHZ))
            .with_mode(Mode::_0);
        let mut spi = Spi::new(p.spi, config)
            .inspect_err(|e| log::error!("screen: spi: {e:?}; the screen stays off"))
            .ok()?
            .with_sck(p.sck)
            .with_mosi(p.mosi);
        let mut cs = Output::new(p.cs, Level::High, OutputConfig::default());
        let dc = Output::new(p.dc, Level::Low, OutputConfig::default());
        let rst = Output::new(p.rst, Level::High, OutputConfig::default());

        // The setup goes without DMA, lent the SPI and CS. Most GC9A01 modules show colors inverted
        // without this, and take blue first.
        let mut buffer = [0u8; 512];
        let Ok(device) = ExclusiveDevice::new(&mut spi, &mut cs, Delay::new());
        let display = Builder::new(GC9A01, SpiInterface::new(device, dc, &mut buffer))
            .reset_pin(rst)
            .invert_colors(ColorInversion::Inverted)
            .color_order(ColorOrder::Bgr)
            .init(&mut Delay::new())
            .inspect_err(|e| log::error!("screen: init: {e:?}; the screen stays off"))
            .ok()?;
        let (interface, _, rst) = display.release();
        let (_, dc) = interface.release();

        static BUFS: StaticCell<[[u8; CHUNK_BYTES]; 2]> = StaticCell::new();
        let [a, b] = BUFS.init([[0; CHUNK_BYTES]; 2]);
        Some(Lcd {
            spi: spi.with_dma(p.dma).into_async(),
            dc,
            cs,
            _rst: rst,
            bufs: [a, b],
        })
    }

    /// Sends the rectangle `x0..x1` × `y0..y1`, row by row, each pixel from `pixel`.
    pub async fn rect(
        &mut self,
        x0: usize,
        x1: usize,
        y0: usize,
        y1: usize,
        pixel: impl FnMut(usize, usize) -> Rgb565,
    ) -> Result<(), Error> {
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        self.cs.set_low();
        let sent = self.send(x0, x1, y0, y1, pixel).await;
        self.cs.set_high();
        if let Err(e) = sent {
            log::warn!("screen: {e:?}");
        }
        sent
    }

    async fn send(
        &mut self,
        x0: usize,
        x1: usize,
        y0: usize,
        y1: usize,
        mut pixel: impl FnMut(usize, usize) -> Rgb565,
    ) -> Result<(), Error> {
        let Lcd { spi, dc, bufs, .. } = self;
        let be = |a: usize, b: usize| [(a >> 8) as u8, a as u8, (b >> 8) as u8, b as u8];
        // A command and its arguments: a few bytes, sent as they are (DMA is slower to start).
        let mut command = |c: u8, args: &[u8]| -> Result<(), Error> {
            dc.set_low();
            SpiBus::write(spi, &[c])?;
            SpiBus::flush(spi)?;
            dc.set_high();
            if args.is_empty() {
                Ok(())
            } else {
                SpiBus::write(spi, args)
            }
        };
        command(0x2A, &be(x0, x1 - 1))?;
        command(0x2B, &be(y0, y1 - 1))?;
        command(0x2C, &[])?;

        // Rows a piece holds, and a piece made into `buf` from row `from`: its bytes.
        let rows = (CHUNK_BYTES / 2 / (x1 - x0)).max(1);
        let mut make = |buf: &mut [u8], from: usize| {
            let mut i = 0;
            for y in from..(from + rows).min(y1) {
                for x in x0..x1 {
                    buf[i..i + 2].copy_from_slice(&pixel(x, y).into_storage().to_be_bytes());
                    i += 2;
                }
            }
            i
        };
        let [a, b] = bufs;
        let (mut out, mut next): (&mut [u8], &mut [u8]) = (&mut a[..], &mut b[..]);
        let mut n = make(out, y0);
        let mut from = y0 + rows;
        // A small rectangle goes in one piece, as it is.
        if from >= y1 && n <= SMALL_BYTES {
            SpiBus::write(spi, &out[..n])?;
            return SpiBus::flush(spi);
        }
        while from < y1 {
            let (sent, made) = join(spi.write_async(&out[..n]), async { make(next, from) }).await;
            sent?;
            n = made;
            from += rows;
            core::mem::swap(&mut out, &mut next);
        }
        spi.write_async(&out[..n]).await
    }
}
