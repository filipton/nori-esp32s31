//! Doing a scenario's steps to one speaker: the knob and BOOT through the board, nori's side
//! through a [`Host`], and the checks against the `@state`, the screens, the sound and what the
//! speaker said to nori.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use nori_sink_protocol::{Device, Host as Frame};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

use super::{Control, Said, SongStep, Step, What};
use crate::board::Input;
use crate::host::{Host, Queued};
use crate::hub::Hub;
use crate::media;
use crate::shot;
use crate::state::State;

/// How near the middle of the round screen must be to a colour, per channel (JPEG and RGB565 move it).
const COLOUR_SLACK: i32 = 24;
/// The screens are settled when nothing changed for this long; a shot waits at most this long.
const SETTLED: Duration = Duration::from_millis(400);
const SETTLE_AT_MOST: Duration = Duration::from_secs(3);
/// The side of the square in the middle of the round screen that a colour is checked on, px.
const MIDDLE: usize = 40;
/// What the speaker still plays once it stops, ms of the chip's time: its DMA ring (256 ms) and the
/// chunk it was putting in (1024 frames, 46 ms at 22.05 kHz).
const OUTPUT_MS: u64 = 310;

pub struct Run {
    hub: Arc<Hub>,
    inputs: mpsc::Sender<Input>,
    host: Option<Host>,
    /// Where songs and covers are made, and where shots go.
    media: PathBuf,
    out: PathBuf,
    /// The next song's id.
    song: u32,
    /// How many of the host's heard frames earlier `heard` steps used up.
    heard: usize,
    /// This machine's port for the speaker's.
    port: u16,
}

impl Run {
    pub fn new(
        hub: Arc<Hub>,
        inputs: mpsc::Sender<Input>,
        media: PathBuf,
        out: PathBuf,
        port: u16,
    ) -> Run {
        Run {
            hub,
            inputs,
            host: None,
            media,
            out,
            song: 1,
            heard: 0,
            port,
        }
    }

    pub async fn step(&mut self, step: &Step) -> Result<()> {
        match &step.what {
            What::Expect(fields, within) => self.expect(fields, *within).await,
            What::Assert(fields) => {
                let state = self.hub.state().borrow().clone();
                ensure!(matches(&state, fields), "the state is {}", show(&state));
                Ok(())
            }
            What::Connect { depth_ms } => self.connect(*depth_ms).await,
            What::Disconnect => {
                self.host.take().context("not connected")?.close().await;
                Ok(())
            }
            What::Song(song) => self.queue(song),
            What::Send(control) => self.send(control).await,
            What::Turn(detents) => {
                for _ in 0..detents.unsigned_abs() {
                    self.input(Input::Turn(*detents > 0)).await?;
                }
                Ok(())
            }
            What::Press(button, ms) => self.input(Input::Press(*button, *ms)).await,
            What::Hold(down) => self.input(Input::Knob(*down)).await,
            What::Heard(said, within) => self.heard(said, *within).await,
            What::Sound(within) => self.sound(*within).await,
            What::Quiet(time) => self.quiet(*time).await,
            What::Screen(colour, within) => self.screen(colour, *within).await,
            What::Shot(name) => {
                self.settle().await;
                self.shot(name)
            }
            What::Wait(time) => {
                tokio::time::sleep(*time).await;
                Ok(())
            }
        }
    }

    /// Saves the screens as `name.png` in the scenario's folder.
    pub fn shot(&self, name: &str) -> Result<()> {
        shot::save(&self.hub, &self.out.join(format!("{name}.png")))
    }

    /// Waits until neither screen has changed for a moment, or a few seconds if they keep changing
    /// (a song's progress moves on the OLED).
    async fn settle(&self) {
        let mut drawn = self.hub.drawn();
        let end = Instant::now() + SETTLE_AT_MOST;
        while Instant::now() < end {
            if timeout(SETTLED, drawn.changed()).await.is_err() {
                return;
            }
        }
    }

    /// What went between nori and the speaker, if connected: for a failure's report.
    pub fn host_summary(&self) -> Option<String> {
        Some(self.host.as_ref()?.heard().borrow().summary())
    }

    /// A song nori could not send, which fails the scenario.
    pub fn host_failed(&mut self) -> Option<anyhow::Error> {
        self.host.as_mut()?.failed()
    }

    async fn expect(&self, fields: &[(String, String)], within: Duration) -> Result<()> {
        let mut state = self.hub.state();
        if timeout(within, state.wait_for(|s| matches(s, fields)))
            .await
            .is_err()
        {
            bail!(
                "not within {}s; the state is {}",
                within.as_secs_f32(),
                show(&state.borrow())
            );
        }
        Ok(())
    }

    async fn connect(&mut self, depth_ms: u32) -> Result<()> {
        ensure!(self.host.is_none(), "already connected");
        let host = Host::connect(self.port).await?;
        host.send(Frame::Depth { ms: depth_ms }).await?;
        self.host = Some(host);
        self.heard = 0;
        Ok(())
    }

    fn host(&mut self) -> Result<&mut Host> {
        self.host.as_mut().context("not connected: `connect` first")
    }

    fn queue(&mut self, step: &SongStep) -> Result<()> {
        let song = media::song(&self.media, &step.tone)?;
        let cover = step
            .cover
            .as_ref()
            .map(|c| media::cover(&self.media, c))
            .transpose()?;
        let id = self.song;
        self.song += 1;
        self.host()?.queue(Queued {
            id,
            song,
            title: step.title.clone(),
            artist: step.artist.clone(),
            album: String::new(),
            cover,
            from_ms: 0,
        });
        Ok(())
    }

    async fn send(&mut self, control: &Control) -> Result<()> {
        let frame = match *control {
            Control::Pause => Frame::Pause,
            Control::Resume => Frame::Resume,
            Control::Volume(gain) => Frame::Volume { gain },
            Control::Flush => Frame::Flush { seq: 1, keep: None },
            Control::Ramp { target, ms } => Frame::Ramp { target, ms },
        };
        self.host()?.send(frame).await
    }

    async fn input(&self, input: Input) -> Result<()> {
        self.inputs
            .send(input)
            .await
            .context("the board has stopped")
    }

    /// Waits for a frame like `said` after the ones earlier steps matched.
    async fn heard(&mut self, said: &Said, within: Duration) -> Result<()> {
        let from = self.heard;
        let host = self.host.as_ref().context("not connected")?;
        let found = |frames: &[Device]| {
            frames[from.min(frames.len())..]
                .iter()
                .position(|f| like(said, f))
                .map(|at| from + at)
        };
        if host
            .until(within, |h| found(&h.frames).is_some())
            .await
            .is_err()
        {
            let heard = host.heard().borrow().frames[from..]
                .iter()
                .filter(|f| !matches!(f, Device::Want { .. } | Device::Status { .. }))
                .map(|f| format!("{f:?}"))
                .collect::<Vec<_>>();
            bail!(
                "not within {}s; heard since: {}",
                within.as_secs_f32(),
                if heard.is_empty() {
                    "nothing".into()
                } else {
                    heard.join(", ")
                }
            );
        }
        self.heard = found(&host.heard().borrow().frames).unwrap_or(from) + 1;
        Ok(())
    }

    async fn sound(&self, within: Duration) -> Result<()> {
        let mut loud = self.hub.loud();
        let before = *loud.borrow_and_update();
        timeout(within, loud.wait_for(|n| *n > before))
            .await
            .map(|_| ())
            .map_err(|_| anyhow::anyhow!("no sound within {}s", within.as_secs_f32()))
    }

    /// Quiet for `time`, once what the output already held is heard out.
    async fn quiet(&self, time: Duration) -> Result<()> {
        let mut chip_ms = self.hub.chip_ms();
        let heard_out = *chip_ms.borrow_and_update() + OUTPUT_MS;
        chip_ms.wait_for(|ms| *ms >= heard_out).await?;
        let mut loud = self.hub.loud();
        let before = *loud.borrow_and_update();
        let from_ms = *chip_ms.borrow();
        tokio::time::sleep(time).await;
        let samples = *loud.borrow_and_update() - before;
        if samples > 0 {
            let ms = *chip_ms.borrow() - from_ms;
            bail!(
                "{samples} loud samples in the {ms} ms of the chip's time after the output was heard out"
            );
        }
        Ok(())
    }

    async fn screen(&self, colour: &str, within: Duration) -> Result<()> {
        let want = hex(colour)?;
        let end = Instant::now() + within;
        loop {
            let got = shot::middle(&self.hub, MIDDLE);
            if (0..3).all(|i| (got[i] as i32 - want[i] as i32).abs() <= COLOUR_SLACK) {
                return Ok(());
            }
            if Instant::now() >= end {
                bail!(
                    "the middle of the screen is {:02x}{:02x}{:02x}, not {colour}",
                    got[0],
                    got[1],
                    got[2]
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Whether `state` has each field's value.
fn matches(state: &State, fields: &[(String, String)]) -> bool {
    fields
        .iter()
        .all(|(k, v)| state.get(k).is_some_and(|have| have == v))
}

fn show(state: &State) -> String {
    if state.is_empty() {
        return "not said yet".into();
    }
    state
        .iter()
        .map(|(k, v)| format!("{k}={v:?}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether frame `f` is what `said` names.
fn like(said: &Said, f: &Device) -> bool {
    match (said, f) {
        (Said::Press(want), Device::Press(got)) => want == got,
        (Said::Volume(want), Device::Volume { gain }) => {
            want.is_none_or(|w| (w - gain).abs() < 0.01)
        }
        (Said::Seek(want), Device::Seek { ms }) => want.is_none_or(|w| w.abs_diff(*ms) < 1000),
        (Said::Flushed, Device::Flushed { .. }) => true,
        _ => false,
    }
}

fn hex(colour: &str) -> Result<[u8; 3]> {
    let byte = |i: usize| u8::from_str_radix(&colour[i..i + 2], 16);
    Ok([byte(0)?, byte(2)?, byte(4)?])
}
