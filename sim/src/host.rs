//! nori, as the speaker sees it: a deep cast host on the speaker's port that says Hello, sends
//! songs only as the speaker asks for them (`Want`), and keeps every frame the speaker sends.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use nori_sink_protocol::{Caps, Device, Frames, Host as Frame, VERSION};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::media::Song;

/// What the speaker has said on this connection.
#[derive(Default, Clone)]
pub struct Heard {
    pub caps: Option<Caps>,
    /// Every frame, in order.
    pub frames: Vec<Device>,
    /// Frames the speaker asked for that are not sent yet.
    pub credit: i64,
    /// The speaker closed the connection.
    pub closed: bool,
    /// Audio frames sent, of all songs.
    pub sent: u64,
    /// Bumped by a flush: songs queued before it stop at their next frame.
    pub generation: u32,
}

impl Heard {
    /// What went each way, for a failure's report.
    pub fn summary(&self) -> String {
        let wants = self
            .frames
            .iter()
            .filter(|f| matches!(f, Device::Want { .. }))
            .count();
        let status = self
            .frames
            .iter()
            .rev()
            .find(|f| matches!(f, Device::Status { .. }));
        format!(
            "nori sent {} audio frames and has {} credit left; the speaker asked {wants} times{}, last {:?}",
            self.sent,
            self.credit,
            if self.closed {
                " and closed the connection"
            } else {
                ""
            },
            status,
        )
    }
}

/// A song to send: its audio, and what nori says about it.
pub struct Queued {
    pub id: u32,
    pub song: Song,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<Vec<u8>>,
    /// Where in the song to start, ms (a seek).
    pub from_ms: u32,
}

pub struct Host {
    out: Arc<Mutex<OwnedWriteHalf>>,
    heard: watch::Sender<Heard>,
    reader: JoinHandle<()>,
    /// Sends the songs, one after another.
    sender: Option<JoinHandle<Result<()>>>,
}

impl Host {
    /// Connects to the speaker's cast port, forwarded to `port` here, and says Hello; the speaker
    /// answers with its Caps.
    pub async fn connect(port: u16) -> Result<Host> {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .context("the speaker's port")?;
        stream.set_nodelay(true)?;
        let (input, out) = stream.into_split();
        let heard = watch::channel(Heard::default()).0;
        let reader = tokio::spawn(read(input, heard.clone()));
        let host = Host {
            out: Arc::new(Mutex::new(out)),
            heard,
            reader,
            sender: None,
        };
        host.send(Frame::Hello { version: VERSION }).await?;
        host.until(Duration::from_secs(10), |h| h.caps.is_some())
            .await
            .context("the speaker did not answer Hello")?;
        Ok(host)
    }

    pub async fn send(&self, frame: Frame<'_>) -> Result<()> {
        send(&self.out, frame).await
    }

    pub fn heard(&self) -> watch::Receiver<Heard> {
        self.heard.subscribe()
    }

    /// Waits up to `within` until what was heard passes `check`.
    pub async fn until(&self, within: Duration, check: impl Fn(&Heard) -> bool) -> Result<()> {
        let mut heard = self.heard();
        match tokio::time::timeout(within, heard.wait_for(check)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => bail!("the connection's reader stopped"),
            Err(_) => bail!("not within {within:?}"),
        }
    }

    /// Sends `song` after the songs queued before it, as the speaker asks for its audio.
    pub fn queue(&mut self, song: Queued) {
        let before = self.sender.take();
        let out = self.out.clone();
        let heard = self.heard.clone();
        let generation = heard.borrow().generation;
        self.sender = Some(tokio::spawn(async move {
            if let Some(before) = before {
                before.await??;
            }
            send_song(&out, &heard, generation, song).await
        }));
    }

    /// Drops the songs not sent yet and asks the speaker to drop what it holds: what nori does to
    /// play something else now.
    pub async fn flush(&mut self, seq: u32) -> Result<()> {
        // What was asked for is void (the speaker asks again), and the songs being sent stop.
        self.heard.send_modify(|h| {
            h.generation += 1;
            h.credit = 0;
        });
        if let Some(sender) = self.sender.take() {
            sender.await??;
        }
        self.send(Frame::Flush { seq, keep: None }).await
    }

    /// Closes the connection, as nori does when the cast ends.
    pub async fn close(mut self) {
        if let Some(sender) = self.sender.take() {
            sender.abort();
        }
        let _ = self.out.lock().await.shutdown().await;
        self.reader.abort();
    }

    /// A song that could not be sent: its error, once its sending has stopped.
    pub fn failed(&mut self) -> Option<anyhow::Error> {
        let sender = self.sender.as_ref()?;
        if !sender.is_finished() {
            return None;
        }
        let sender = self.sender.take()?;
        match futures_util::FutureExt::now_or_never(sender)? {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(e) => Some(e.into()),
        }
    }
}

async fn send(out: &Mutex<OwnedWriteHalf>, frame: Frame<'_>) -> Result<()> {
    let mut bytes = Vec::new();
    frame.encode(&mut bytes);
    out.lock().await.write_all(&bytes).await?;
    Ok(())
}

/// What nori sends for a song: its format, cover and details, then its audio as credit allows;
/// until a flush after `generation`.
async fn send_song(
    out: &Mutex<OwnedWriteHalf>,
    heard: &watch::Sender<Heard>,
    generation: u32,
    q: Queued,
) -> Result<()> {
    let flushed = |h: &Heard| h.generation != generation;
    if flushed(&heard.borrow()) {
        return Ok(());
    }
    send(out, Frame::Format(q.song.format)).await?;
    if let Some(jpeg) = &q.cover {
        send(out, Frame::Cover { id: q.id, jpeg }).await?;
    }
    let now = Frame::Now {
        id: q.id,
        title: &q.title,
        artist: &q.artist,
        album: &q.album,
        duration_ms: q.song.duration_ms,
        cover: q.cover.as_ref().map(|_| q.id),
        at_ms: q.from_ms,
    };
    send(out, now).await?;
    let mut credit = heard.subscribe();
    // A seek starts at the first packet past its place; an encoded file's head always goes.
    let skip = q.from_ms as u64 * q.song.format.rate as u64 / 1000;
    let mut at = 0u64;
    for (packet, frames) in &q.song.packets {
        at += *frames as u64;
        if *frames > 0 && at <= skip {
            continue;
        }
        let stop = flushed(
            &*credit
                .wait_for(|h| h.credit > 0 || h.closed || flushed(h))
                .await
                .context("the connection's reader stopped")?,
        );
        if stop {
            return Ok(());
        }
        let audio = if q.song.format.codec == nori_sink_protocol::Codec::Pcm {
            Frame::Audio(packet)
        } else {
            Frame::Encoded(packet)
        };
        send(out, audio).await?;
        heard.send_modify(|h| {
            h.credit -= *frames as i64;
            h.sent += *frames as u64;
        });
    }
    Ok(())
}

/// Keeps what the speaker says until it closes the connection.
async fn read(mut input: OwnedReadHalf, heard: watch::Sender<Heard>) {
    let mut frames = Frames::new();
    let mut buf = vec![0; 16 * 1024];
    loop {
        let n = match input.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        frames.push(&buf[..n]);
        while let Some(frame) = frames.next_device() {
            let Ok(frame) = frame else {
                println!("host: a bad frame from the speaker: {frame:?}");
                break;
            };
            heard.send_modify(|h| {
                match frame {
                    Device::Caps(caps) => h.caps = Some(caps),
                    // It replaces what was asked before.
                    Device::Want { frames } => h.credit = frames as i64,
                    _ => {}
                }
                h.frames.push(frame);
            });
        }
    }
    heard.send_modify(|h| h.closed = true);
}
