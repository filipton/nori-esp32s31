//! The speaker in esp-emu. `cargo sim` builds the firmware against a patched esp-hal, runs it in
//! the emulator, plays the board's parts and serves the board as a page; nori on this machine
//! finds the speaker over mDNS and can cast to it. `cargo sim test` runs the scenarios in
//! `sim/scenarios` instead, each on a fresh speaker, with a stand-in for nori.

mod board;
mod cosim;
mod devices;
mod emulator;
mod firmware;
mod host;
mod hub;
mod media;
mod nori;
mod scenario;
mod shot;
mod speaker;
mod state;
mod test;
mod web;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tokio::sync::mpsc;

use crate::emulator::Network;
use crate::speaker::Speaker;

#[derive(Parser)]
#[command(about = "The nori speaker in esp-emu, its screens and knob in a browser")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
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

/// The scenarios' ports, away from the page's: both can run at once.
const TEST_COSIM: u16 = 5595;
const TEST_SPEAKER: u16 = 47_811;

#[derive(Subcommand)]
enum Command {
    /// Runs the scenarios: all of sim/scenarios, or those named (by file or name).
    Test {
        scenarios: Vec<String>,
        /// Also shows the board on this address while they run, e.g. 127.0.0.1:8031.
        #[arg(long)]
        watch: Option<SocketAddr>,
    },
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let args = Args::parse();
    // The firmware's directory: this crate is in `sim/`.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()?;
    let elf = firmware::build(&root)?;

    if let Some(Command::Test { scenarios, watch }) = args.command {
        let options = test::Options {
            scenarios,
            watch,
            cosim: TEST_COSIM,
            speaker: TEST_SPEAKER,
        };
        let passed = test::run(&root, &elf, options).await?;
        return Ok(if passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let image = firmware::dir(&root).join("flash.bin");
    firmware::image(&elf, &args.name, &image)?;
    let mut speaker = Speaker::start(&image, args.cosim, Network::Mdns, true).await?;
    // nori on the page, with the queue in `target/sim/music` if there is one.
    let music = firmware::dir(&root).join("music");
    let queue = Arc::new(nori::queue(&music));
    let (commands, received) = mpsc::channel(16);
    let media = firmware::dir(&root).join("media");
    tokio::spawn(nori::run(
        speaker.hub.clone(),
        47_801,
        media,
        music.clone(),
        queue.to_vec(),
        received,
    ));
    let page_nori = web::PageNori {
        commands,
        queue,
        music,
    };
    let page = web::serve(
        args.web,
        speaker.hub.clone(),
        speaker.inputs.clone(),
        Some(page_nori),
    );
    tokio::select! {
        result = speaker.stopped() => result?,
        result = page => result?,
        _ = tokio::signal::ctrl_c() => {}
    }
    speaker.stop().await;
    Ok(ExitCode::SUCCESS)
}
