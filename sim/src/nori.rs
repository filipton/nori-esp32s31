//! nori on the page: a queue of songs, a connection to the speaker, and nori's side of the
//! speaker's buttons (play-pause, skips, its volume and seeks). The queue is
//! `target/sim/music/queue.json`, songs with an MP3 and a cover each; without it, a few tones.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use nori_sink_protocol::{Button, Codec, Device, Host as Frame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

use crate::host::{Host, Queued};
use crate::hub::Hub;
use crate::media::{self, Tone};

/// A song in the queue.
#[derive(Clone, Serialize, Deserialize)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub seconds: f32,
    /// Its MP3 (44.1 kHz, no tags) and its cover (a 240 px JPEG), in the queue's folder.
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub cover: Option<String>,
}

/// The queue in `folder/queue.json`, or a few tones without one.
pub fn queue(folder: &Path) -> Vec<Song> {
    match std::fs::read(folder.join("queue.json")).map(|bytes| serde_json::from_slice(&bytes)) {
        Ok(Ok(songs)) => songs,
        _ => ["Morning", "Rain", "Wind", "Night"]
            .iter()
            .map(|title| Song {
                title: title.to_string(),
                artist: "Tones".into(),
                album: "Tones".into(),
                seconds: 60.0,
                file: None,
                cover: None,
            })
            .collect(),
    }
}

/// What the page asks nori to do.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Connect,
    Disconnect,
    /// Plays the queue's song at this place now.
    Play(usize),
    /// Plays the song playing from this many ms.
    Seek(u32),
    Pause,
    Resume,
    Next,
    Previous,
    Volume(f32),
}

struct Nori {
    hub: Arc<Hub>,
    port: u16,
    media: PathBuf,
    music: PathBuf,
    queue: Vec<Song>,
    host: Option<Host>,
    /// The song playing, by its place in the queue.
    playing: Option<usize>,
    /// Where in it the speaker was, ms, and when.
    position: (u32, Instant),
    paused: bool,
    volume: f32,
    /// The speaker's frames already answered.
    answered: usize,
    flushes: u32,
}

/// nori for the page: takes its commands until the page goes.
pub async fn run(
    hub: Arc<Hub>,
    port: u16,
    media: PathBuf,
    music: PathBuf,
    queue: Vec<Song>,
    mut commands: mpsc::Receiver<Command>,
) {
    let mut nori = Nori {
        hub,
        port,
        media,
        music,
        queue,
        host: None,
        playing: None,
        position: (0, Instant::now()),
        paused: false,
        volume: 0.3,
        answered: 0,
        flushes: 0,
    };
    nori.show();
    loop {
        let mut heard = nori.host.as_ref().map(Host::heard);
        let said = async {
            match heard.as_mut() {
                Some(heard) => heard.changed().await.is_ok(),
                None => std::future::pending().await,
            }
        };
        let result = tokio::select! {
            command = commands.recv() => match command {
                Some(command) => nori.command(command).await,
                None => return,
            },
            open = said => {
                if open { nori.answer().await } else { Ok(()) }
            }
        };
        if let Err(e) = result {
            nori.say(&format!("{e:#}"));
            if nori
                .host
                .as_ref()
                .is_some_and(|h| h.heard().borrow().closed)
            {
                nori.host = None;
            }
        }
        nori.show();
    }
}

impl Nori {
    async fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Connect => self.connect().await,
            Command::Disconnect => {
                if let Some(host) = self.host.take() {
                    host.close().await;
                }
                self.playing = None;
                Ok(())
            }
            Command::Play(at) => self.play(at, 0).await,
            Command::Seek(ms) => match self.playing {
                Some(at) => self.play(at, ms).await,
                None => Ok(()),
            },
            Command::Pause => self.pause(true).await,
            Command::Resume => self.pause(false).await,
            Command::Next => self.skip(1).await,
            Command::Previous => self.previous().await,
            Command::Volume(gain) => {
                self.volume = gain.clamp(0.0, 1.0);
                self.send(Frame::Volume { gain: self.volume }).await
            }
        }
    }

    async fn connect(&mut self) -> Result<()> {
        if self.host.is_some() {
            return Ok(());
        }
        let host = Host::connect(self.port).await?;
        host.send(Frame::Depth { ms: 2000 }).await?;
        self.host = Some(host);
        self.answered = 0;
        self.paused = false;
        self.say("connected");
        Ok(())
    }

    /// Plays song `at` from `from_ms` now, and the queue's next songs after it.
    async fn play(&mut self, at: usize, from_ms: u32) -> Result<()> {
        let song = self.queue.get(at).context("no such song")?.clone();
        self.connect().await?;
        self.flushes += 1;
        let seq = self.flushes;
        self.host
            .as_mut()
            .context("not connected")?
            .flush(seq)
            .await?;
        // Reading a song (and making a tone the first time) is not for the runtime's own thread.
        for (n, at) in (at..self.queue.len()).take(3).enumerate() {
            let from = if n == 0 { from_ms } else { 0 };
            let song = &self.queue[at];
            let queued =
                tokio::task::block_in_place(|| queued(&self.media, &self.music, song, at, from))?;
            self.host.as_mut().context("not connected")?.queue(queued);
        }
        if self.paused {
            self.pause(false).await?;
        }
        self.playing = Some(at);
        self.position = (from_ms, Instant::now());
        self.say(&format!("plays {} - {}", song.artist, song.title));
        Ok(())
    }

    async fn pause(&mut self, pause: bool) -> Result<()> {
        self.send(if pause { Frame::Pause } else { Frame::Resume })
            .await?;
        self.position = (self.at_ms(), Instant::now());
        self.paused = pause;
        Ok(())
    }

    async fn skip(&mut self, by: isize) -> Result<()> {
        let at = self.playing.map_or(0, |at| at.saturating_add_signed(by));
        self.play(at.min(self.queue.len().saturating_sub(1)), 0)
            .await
    }

    /// As players do: back to the start of the song after its first 3 s, else the song before.
    async fn previous(&mut self) -> Result<()> {
        match self.playing {
            Some(at) if self.at_ms() > 3000 => self.play(at, 0).await,
            _ => self.skip(-1).await,
        }
    }

    async fn send(&mut self, frame: Frame<'_>) -> Result<()> {
        self.host
            .as_ref()
            .context("not connected")?
            .send(frame)
            .await
    }

    /// Does what nori does with what the speaker said since last time.
    async fn answer(&mut self) -> Result<()> {
        let new: Vec<Device> = {
            let host = self.host.as_ref().context("not connected")?;
            let heard = host.heard();
            let heard = heard.borrow();
            if heard.closed {
                drop(heard);
                self.host = None;
                self.say("the speaker closed the connection");
                return Ok(());
            }
            heard.frames[self.answered.min(heard.frames.len())..].to_vec()
        };
        self.answered += new.len();
        for frame in new {
            match frame {
                Device::Press(Button::PlayPause) => {
                    self.say("the speaker's play-pause");
                    self.pause(!self.paused).await?;
                }
                Device::Press(Button::Next) => {
                    self.say("the speaker's next");
                    self.skip(1).await?;
                }
                Device::Press(Button::Previous) => {
                    self.say("the speaker's previous");
                    self.previous().await?;
                }
                Device::Volume { gain } => self.volume = gain,
                Device::Seek { ms } => {
                    self.say(&format!(
                        "the speaker seeks to {}:{:02}",
                        ms / 60_000,
                        ms / 1000 % 60
                    ));
                    if let Some(at) = self.playing {
                        self.play(at, ms).await?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Where in the song playing the speaker is, ms.
    fn at_ms(&self) -> u32 {
        let (ms, since) = self.position;
        if self.paused {
            ms
        } else {
            ms + since.elapsed().as_millis() as u32
        }
    }

    /// nori's state, for the page.
    fn show(&self) {
        self.hub.nori(json!({
            "connected": self.host.is_some(),
            "playing": self.playing,
            "paused": self.paused,
            "volume": self.volume,
            "at_ms": self.at_ms(),
        }));
    }

    fn say(&self, line: &str) {
        self.hub.log(&format!("nori: {line}"));
    }
}

/// Song `song` (the queue's `at`th) as the host sends it: its MP3 and cover from `music`, or a
/// tone and a colour.
fn queued(media: &Path, music: &Path, song: &Song, at: usize, from_ms: u32) -> Result<Queued> {
    let sound = match &song.file {
        Some(file) => media::mp3(&music.join(file))?,
        None => {
            let tone = Tone {
                codec: Codec::Mp3,
                rate: 44_100,
                bits: 16,
                seconds: song.seconds.max(1.0),
                // Each song its own note, from 220 Hz up an octave and a half.
                hz: 220 + (hash(&song.title) % 440) as u32,
            };
            media::song(media, &tone)?
        }
    };
    let cover = match &song.cover {
        Some(file) => std::fs::read(music.join(file))?,
        None => media::cover(
            media,
            &format!("{:06x}", hash(&song.title) & 0xFF_FFFF | 0x40_4040),
        )?,
    };
    Ok(Queued {
        id: at as u32 + 1,
        song: sound,
        title: song.title.clone(),
        artist: song.artist.clone(),
        album: song.album.clone(),
        cover: Some(cover),
        from_ms,
    })
}

fn hash(s: &str) -> u64 {
    // FNV-1a: the same colour and note for a song on every run.
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}
