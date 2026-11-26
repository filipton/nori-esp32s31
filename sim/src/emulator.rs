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

/// Starts esp-emu; its output goes to the terminal and the page.
pub fn start(image: &Path, cosim_port: u16, hub: Arc<Hub>) -> Result<Child> {
    let mut child = Command::new("esp-emu")
        .args(["--chip", "esp32s31", "--firmware"])
        .arg(image)
        // esp-println writes to the USB-Serial/JTAG.
        .args([
            "--console",
            "usb-jtag",
            "--net",
            "user,mdns-nat=yes",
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
        .context("esp-emu (github.com/espressif/esp-emulator) is not installed")?;
    tokio::spawn(echo(child.stdout.take().context("stdout")?, hub.clone()));
    tokio::spawn(echo(child.stderr.take().context("stderr")?, hub));
    Ok(child)
}

async fn echo(output: impl AsyncRead + Unpin, hub: Arc<Hub>) {
    let mut lines = BufReader::new(output).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        println!("{line}");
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
