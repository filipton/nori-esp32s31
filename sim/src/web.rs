//! The page (`web/index.html`) and its WebSocket: the board's screens, sound and log out, the
//! knob and BOOT button in.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::{Html, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};

use crate::board::Input;
use crate::hub::{Event, Hub};

#[derive(Clone)]
struct Shared {
    hub: Arc<Hub>,
    inputs: mpsc::Sender<Input>,
}

/// What the page sends.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Command {
    Turn { clockwise: bool },
    Knob { pressed: bool },
    Boot { pressed: bool },
}

pub async fn serve(addr: SocketAddr, hub: Arc<Hub>, inputs: mpsc::Sender<Input>) -> Result<()> {
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route("/ws", get(socket))
        .with_state(Shared { hub, inputs });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("sim: the board is on http://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn socket(upgrade: WebSocketUpgrade, State(shared): State<Shared>) -> Response {
    upgrade.on_upgrade(|socket| page(socket, shared))
}

async fn page(socket: WebSocket, shared: Shared) {
    let (mut to_page, mut from_page) = socket.split();
    let Shared { hub, inputs } = shared;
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
            let input = match command {
                Command::Turn { clockwise } => Input::Turn(clockwise),
                Command::Knob { pressed } => Input::Knob(pressed),
                Command::Boot { pressed } => Input::Boot(pressed),
            };
            if inputs.send(input).await.is_err() {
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
