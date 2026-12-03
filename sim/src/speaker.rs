//! One speaker running: esp-emu on a flash image, and the board around it on the co-simulation
//! socket. The page and the scenarios both drive one of these.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use tokio::process::Child;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::board::{self, Input};
use crate::cosim::Link;
use crate::emulator::{self, Network};
use crate::hub::Hub;

pub struct Speaker {
    pub hub: Arc<Hub>,
    pub inputs: mpsc::Sender<Input>,
    emulator: Child,
    board: JoinHandle<Result<()>>,
}

impl Speaker {
    /// Boots `image`, the board on co-simulation port `cosim`; the emulator's output echoed if `echo`.
    pub async fn start(image: &Path, cosim: u16, network: Network, echo: bool) -> Result<Speaker> {
        let hub = Arc::new(Hub::new());
        let (inputs, received) = mpsc::channel(64);
        let emulator = emulator::start(image, cosim, &network, hub.clone(), echo)?;
        let link = Link::connect(cosim, "nori-board", board::claims()).await?;
        let board = tokio::spawn(board::run(link, hub.clone(), received));
        Ok(Speaker {
            hub,
            inputs,
            emulator,
            board,
        })
    }

    /// Waits until the emulator or the board stops: always an error, they run for good.
    pub async fn stopped(&mut self) -> Result<()> {
        tokio::select! {
            status = self.emulator.wait() => bail!("esp-emu exited ({})", status?),
            result = &mut self.board => match result? {
                Ok(()) => bail!("the emulator closed the board's socket"),
                Err(e) => Err(e.context("the board")),
            },
        }
    }

    pub async fn stop(mut self) {
        self.board.abort();
        let _ = self.emulator.kill().await;
    }
}
