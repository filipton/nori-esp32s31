//! The page (`web/index.html`) and its WebSocket: the board's screens, sound and log out, the
//! knob and BOOT button in, and nori's commands in when the page has a nori.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};

use crate::board::Input;
use crate::hub::{Event, Hub};
use crate::nori::{self, Song};

/// nori on the page: where its commands go, its queue, and the folder of the queue's covers.
#[derive(Clone)]
pub struct PageNori {
    pub commands: mpsc::Sender<nori::Command>,
    pub queue: Arc<Vec<Song>>,
    pub music: PathBuf,
}

#[derive(Clone)]
struct Shared {
    hub: Arc<Hub>,
    inputs: mpsc::Sender<Input>,
    nori: Option<PageNori>,
}

/// What the page sends.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Command {
    Turn { clockwise: bool },
    Knob { pressed: bool },
    Nori(nori::Command),
}

pub async fn serve(
    addr: SocketAddr,
    hub: Arc<Hub>,
    inputs: mpsc::Sender<Input>,
    nori: Option<PageNori>,
) -> Result<()> {
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route("/ws", get(socket))
        .route("/queue", get(queue))
        .route("/cover/{at}", get(cover))
        .with_state(Shared { hub, inputs, nori });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("sim: the board is on http://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

/// The songs the page's nori can play; none when it has no nori.
async fn queue(State(shared): State<Shared>) -> Json<Vec<Song>> {
    Json(shared.nori.map_or_else(Vec::new, |n| n.queue.to_vec()))
}

/// The cover of the queue's `at`th song.
async fn cover(State(shared): State<Shared>, Path(at): Path<usize>) -> Response {
    let file = shared.nori.and_then(|n| {
        let cover = n.queue.get(at)?.cover.as_ref()?;
        Some(n.music.join(cover))
    });
    match file.map(std::fs::read) {
        Some(Ok(jpeg)) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn socket(upgrade: WebSocketUpgrade, State(shared): State<Shared>) -> Response {
    upgrade.on_upgrade(|socket| page(socket, shared))
}

async fn page(socket: WebSocket, shared: Shared) {
    let (mut to_page, mut from_page) = socket.split();
    let Shared { hub, inputs, nori } = shared;
    let mut events = hub.subscribe();
    let outgoing = async move {
        let mut pending = hub.snapshot();
        loop {
            for event in pending.drain(..) {
                to_page.send(message(event)).await?;
            }
            match events.recv().await {
                Ok(event) => pending.push(event),
                // A page that fell behind missed parts of the screen: all of it again.
                Err(broadcast::error::RecvError::Lagged(_)) => pending = hub.snapshot(),
                Err(broadcast::error::RecvError::Closed) => return Ok::<(), axum::Error>(()),
            }
        }
    };
    let incoming = async move {
        while let Some(Ok(message)) = from_page.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(command) = serde_json::from_str::<Command>(&text) else {
                continue;
            };
            let sent = match command {
                Command::Turn { clockwise } => inputs.send(Input::Turn(clockwise)).await.is_ok(),
                Command::Knob { pressed } => inputs.send(Input::Knob(pressed)).await.is_ok(),
                Command::Nori(command) => match &nori {
                    Some(nori) => nori.commands.send(command).await.is_ok(),
                    None => true,
                },
            };
            if !sent {
                break;
            }
        }
    };
    tokio::select! {
        _ = outgoing => {}
        () = incoming => {}
    }
}

fn message(event: Event) -> Message {
    match event {
        Event::Binary(bytes) => Message::Binary(bytes),
        Event::Text(text) => Message::Text(text.into()),
    }
}
