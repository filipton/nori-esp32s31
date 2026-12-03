//! The firmware as the emulator runs it: built against a copy of esp-hal with `esp-hal.patch`
//! applied (esp-emu's gaps on the ESP32-S31), then merged into a flash image with the emulator's
//! Wi-Fi already set up in NVS. Nothing here touches the firmware's own build or `Cargo.lock`.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use esp_nvs_partition_tool::{DataValue, NvsEntry, NvsPartition};

/// The patch for esp-hal's repository (esp-hal and esp-rtos), applied with `patch -p1`.
const PATCH: &str = include_str!("../esp-hal.patch");

/// esp-hal's crates come from this repository (`[patch.crates-io]` in the firmware's manifest).
const ESP_HAL_GIT: &str = "git+https://github.com/esp-rs/esp-hal";

/// The NVS partition of the default partition table.
const NVS_OFFSET: usize = 0x9000;
const NVS_SIZE: usize = 0x6000;

/// The network esp-emu's access point offers.
pub const WIFI_SSID: &str = "myssid";
pub const WIFI_PASSWORD: &str = "mypassword";

/// Where the sim keeps its builds: `target/sim` of the firmware.
pub fn dir(root: &Path) -> PathBuf {
    root.join("target/sim")
}

/// Builds the firmware against the patched esp-hal; the ELF.
pub fn build(root: &Path) -> Result<PathBuf> {
    let dir = dir(root);
    fs::create_dir_all(&dir)?;
    let crates = esp_hal_crates(root)?;

    // The firmware's lockfile, resolved again with the copy in its own place.
    let lockfile = dir.join("Cargo.lock");
    fs::copy(root.join("Cargo.lock"), &lockfile)?;
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(root)
        .env("CARGO_TARGET_DIR", &dir)
        .args(["build", "--release", "--features", "sim", "--config"])
        .arg(format!(
            "resolver.lockfile-path={:?}",
            lockfile.display().to_string()
        ));
    // With nothing to patch, esp-hal is built as the firmware has it.
    if !PATCH.trim().is_empty() {
        let patched = patched_copy(&dir, &crates)?;
        for krate in &crates.packages {
            cargo.arg("--config").arg(format!(
                "patch.crates-io.{}.path={:?}",
                krate.name,
                patched.join(&krate.dir).display().to_string()
            ));
        }
    }
    run(&mut cargo)?;
    Ok(dir.join("riscv32imafc-unknown-none-elf/release/nori-esp32s31"))
}

/// The merged flash image of `elf` at `image`, with the speaker set up to join esp-emu's network
/// as `name`.
pub fn image(elf: &Path, name: &str, image: &Path) -> Result<()> {
    let saved = Command::new("espflash")
        .args(["save-image", "--chip", "esp32s31", "--merge"])
        .arg(elf)
        .arg(image)
        .output()
        .context("espflash is not installed")?;
    if !saved.status.success() {
        bail!(
            "espflash could not save the image: {}",
            String::from_utf8_lossy(&saved.stderr)
        );
    }

    // What the wifimanager stores once it is set up (esp-hal-wifimanager's `WIFI_SETUP`).
    let setup =
        serde_json::json!({ "ssid": WIFI_SSID, "psk": WIFI_PASSWORD, "data": { "name": name } })
            .to_string();
    let nvs = NvsPartition {
        entries: vec![NvsEntry::new_data(
            "wifimanager".into(),
            "WIFI_SETUP".into(),
            DataValue::String(setup),
        )],
    };
    let nvs = nvs.generate_partition(NVS_SIZE).context("nvs")?;
    let mut flash = fs::read(image)?;
    ensure!(
        flash.len() >= NVS_OFFSET + NVS_SIZE,
        "the image has no room for NVS"
    );
    flash[NVS_OFFSET..NVS_OFFSET + nvs.len()].copy_from_slice(&nvs);
    fs::write(image, flash)?;
    Ok(())
}

/// esp-hal's checkout as Cargo resolved it, and the crates of it the firmware uses.
struct EspHal {
    checkout: PathBuf,
    rev: String,
    packages: Vec<Package>,
}

/// A crate of the checkout, by its directory there.
struct Package {
    name: String,
    dir: PathBuf,
}

fn esp_hal_crates(root: &Path) -> Result<EspHal> {
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(root)
        .exec()?;
    let from_git: Vec<_> = metadata
        .packages
        .iter()
        .filter(|p| {
            p.source
                .as_ref()
                .is_some_and(|s| s.repr.starts_with(ESP_HAL_GIT))
        })
        .collect();
    let hal = from_git
        .iter()
        .find(|p| p.name.as_str() == "esp-hal")
        .context("esp-hal does not come from git")?;
    let checkout = hal
        .manifest_path
        .parent()
        .and_then(|p| p.parent())
        .context("esp-hal's checkout")?
        .as_std_path()
        .to_path_buf();
    let rev = hal
        .source
        .as_ref()
        .and_then(|s| s.repr.rsplit_once('#'))
        .map(|(_, rev)| rev.to_string())
        .context("esp-hal's revision")?;
    let packages = from_git
        .iter()
        .map(|p| {
            let dir = p
                .manifest_path
                .parent()
                .context("a manifest's directory")?
                .as_std_path()
                .strip_prefix(&checkout)?
                .to_path_buf();
            Ok(Package {
                name: p.name.to_string(),
                dir,
            })
        })
        .collect::<Result<_>>()?;
    Ok(EspHal {
        checkout,
        rev,
        packages,
    })
}

/// The checkout copied to `dir` and patched, again only when the revision or the patch changed.
fn patched_copy(dir: &Path, hal: &EspHal) -> Result<PathBuf> {
    let copy = dir.join("esp-hal");
    let stamp = copy.join(".sim-patched");
    let mut hasher = DefaultHasher::new();
    (&hal.rev, PATCH).hash(&mut hasher);
    let want = format!("{:016x}", hasher.finish());
    if fs::read_to_string(&stamp).ok().as_deref() == Some(want.as_str()) {
        return Ok(copy);
    }

    println!(
        "sim: patching esp-hal {} for the emulator",
        &hal.rev[..hal.rev.len().min(8)]
    );
    if copy.exists() {
        fs::remove_dir_all(&copy)?;
    }
    copy_dir(&hal.checkout, &copy)?;
    let patch = dir.join("esp-hal.patch");
    fs::write(&patch, PATCH)?;
    run(Command::new("patch")
        .args(["-p1", "-s", "-d"])
        .arg(&copy)
        .arg("-i")
        .arg(&patch))?;
    fs::write(stamp, want)?;
    Ok(copy)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("running {command:?}"))?;
    if !status.success() {
        bail!("{command:?} failed: {status}");
    }
    Ok(())
}
