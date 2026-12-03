//! esp-emu running the image: its own access point and network (the speaker's port and mDNS
//! answers reach the host), the board on the co-simulation socket, and the firmware's output on
//! the console.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::firmware::{WIFI_PASSWORD, WIFI_SSID};
use crate::hub::Hub;

/// esp-emu from `ESP_EMU`, else from `PATH`.
fn program() -> String {
    std::env::var("ESP_EMU").unwrap_or_else(|_| "esp-emu".into())
}

/// How this machine reaches the speaker.
pub enum Network {
    /// nori finds it over mDNS, and esp-emu forwards the port it announces to the same port here.
    Mdns,
    /// Its cast port (src/receive.rs) on this port here: several speakers can run at once.
    Forward(u16),
}

impl Network {
    fn arg(&self) -> String {
        match self {
            Network::Mdns => "user,net=192.168.4.0/24,mdns-nat=yes".into(),
            Network::Forward(port) => {
                format!("user,net=192.168.4.0/24,hostfwd=tcp:127.0.0.1:{port}-:47801")
            }
        }
    }
}

/// Starts esp-emu; its output goes to the page, and to the terminal if `echo`.
pub fn start(
    image: &Path,
    cosim_port: u16,
    network: &Network,
    hub: Arc<Hub>,
    echo: bool,
) -> Result<Child> {
    let mut child = Command::new(program())
        .args(["--chip", "esp32s31", "--firmware"])
        .arg(image)
        // esp-println writes to the USB-Serial/JTAG.
        .args([
            "--console",
            "usb-jtag",
            "--net",
            &network.arg(),
            "--wifi-ssid",
            WIFI_SSID,
            "--wifi-password",
            WIFI_PASSWORD,
        ])
        .args(["--cosim-tcp", &format!("127.0.0.1:{cosim_port}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context(
            "esp-emu (github.com/espressif/esp-emulator) is not installed, or ESP_EMU names none",
        )?;
    tokio::spawn(forward_lines(
        child.stdout.take().context("stdout")?,
        hub.clone(),
        echo,
    ));
    tokio::spawn(forward_lines(
        child.stderr.take().context("stderr")?,
        hub,
        echo,
    ));
    Ok(child)
}

/// Each line of one of esp-emu's outputs (stdout or stderr: any stream) to the hub as it comes.
async fn forward_lines(output: impl AsyncRead + Unpin, hub: Arc<Hub>, echo: bool) {
    let mut lines = BufReader::new(output).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if echo {
            println!("{line}");
        }
        hub.log(&strip_colors(&line));
    }
}

/// `line` without its ANSI color sequences.
fn strip_colors(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}
