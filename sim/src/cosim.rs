//! esp-emu's co-simulation socket (`--cosim-tcp`): length-prefixed protobuf frames. From the
//! emulator a frame is a topic and a message, to it a bare message.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::{Buf, Bytes};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use tokio::net::TcpStream;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

// Generated: not every message is used here.
#[allow(dead_code)]
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/esp_cosim.v1.rs"));
}

use proto::emulator_message::Payload;
use proto::{Claim, EmulatorMessage, ProtoVersion, Register};

pub struct Link {
    framed: Framed<TcpStream, LengthDelimitedCodec>,
}

impl Link {
    /// Connects to the emulator on `port`, waiting for it to start listening, and registers as
    /// the device `name` with `claims`.
    pub async fn connect(port: u16, name: &str, claims: Vec<Claim>) -> Result<Link> {
        let mut tries = 0;
        let stream = loop {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(stream) => break stream,
                Err(_) if tries < 100 => tries += 1,
                Err(e) => return Err(e).context("esp-emu's co-simulation socket"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let codec = LengthDelimitedCodec::builder()
            .little_endian()
            .length_field_type::<u32>()
            .max_frame_length(1 << 20)
            .new_codec();
        let mut link = Link {
            framed: Framed::new(stream, codec),
        };

        let register = Register {
            proto_version: ProtoVersion::Current as u32,
            name: name.into(),
            claims,
        };
        link.send(Payload::Register(register), 0).await?;
        while let Some(message) = link.next().await? {
            if let Some(Payload::RegisterAck(ack)) = message.payload {
                if !ack.accepted {
                    bail!("esp-emu refused the board: {}", ack.reject_reason);
                }
                return Ok(link);
            }
        }
        bail!("esp-emu closed the co-simulation socket")
    }

    /// The next message from the emulator; none once it has gone.
    pub async fn next(&mut self) -> Result<Option<EmulatorMessage>> {
        let Some(frame) = self.framed.next().await else {
            return Ok(None);
        };
        let mut frame = frame?.freeze();
        let topic = frame.get_u16_le() as usize;
        frame.advance(topic);
        Ok(Some(EmulatorMessage::decode(frame)?))
    }

    /// Sends `payload`, at emulated time `at_ns` where it is scheduled (0: at once).
    pub async fn send(&mut self, payload: Payload, at_ns: u64) -> Result<()> {
        let message = EmulatorMessage {
            sim_time_ns: at_ns,
            payload: Some(payload),
        };
        self.framed
            .send(Bytes::from(message.encode_to_vec()))
            .await?;
        Ok(())
    }
}
