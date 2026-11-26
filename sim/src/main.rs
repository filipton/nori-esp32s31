//! The speaker in esp-emu, its board in a browser: `cargo sim` builds the firmware against a
//! patched esp-hal, runs it in the emulator, plays the board's parts and serves the page. nori
//! on this machine finds the speaker over mDNS and can cast to it.

mod board;
mod cosim;
mod devices;
mod emulator;
mod firmware;
mod hub;
mod web;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::Parser;
use tokio::sync::mpsc;

use crate::cosim::Link;
use crate::hub::Hub;

#[derive(Parser)]
#[command(about = "The nori speaker in esp-emu, its screens and knob in a browser")]
struct Args {
    /// The name nori lists the speaker as.
    #[arg(long, default_value = "NoriHW sim")]
    name: String,
    /// Where the page is served.
    #[arg(long, default_value = "127.0.0.1:8031")]
    web: SocketAddr,
    /// esp-emu's co-simulation port.
    #[arg(long, default_value_t = 5594)]
    cosim: u16,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    // The firmware's directory: this crate is in `sim/`.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()?;
    let elf = firmware::build(&root)?;
    let image = firmware::image(&root, &elf, &args.name)?;

    let hub = Arc::new(Hub::new());
    let (inputs, received) = mpsc::channel(64);
    let mut emulator = emulator::start(&image, args.cosim, hub.clone())?;
    let link = Link::connect(args.cosim, "nori-board", board::claims()).await?;

    tokio::select! {
        result = board::run(link, hub.clone(), received) => result?,
        result = web::serve(args.web, hub, inputs) => result?,
        status = emulator.wait() => println!("sim: esp-emu exited ({})", status?),
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(())
}
