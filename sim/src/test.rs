//! `cargo sim test`: each scenario on a speaker of its own, freshly flashed, with nothing on the
//! screen; what it printed and its shots kept in `target/sim/scenarios/<name>/`. Several run at
//! once, each emulator on ports of its own.

use std::fmt::Write;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{StreamExt, stream};

use crate::emulator::Network;
use crate::firmware;
use crate::scenario::{self, Run, Scenario};
use crate::speaker::Speaker;
use crate::web;

pub struct Options {
    /// Scenario files, or names in `sim/scenarios`; all of them when none.
    pub scenarios: Vec<String>,
    /// Shows the board on this address while the scenarios run.
    pub watch: Option<SocketAddr>,
    /// The first scenario's ports, the next one's one up, and so on.
    pub cosim: u16,
    /// This machine's port for the speaker's cast port.
    pub speaker: u16,
}

/// Runs the scenarios, a few at once (one when the board is watched); whether every one passed.
pub async fn run(root: &Path, elf: &Path, options: Options) -> Result<bool> {
    let files = files(root, &options.scenarios)?;
    // An emulator keeps a core busy; half the cores leave room for the rest.
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let jobs = if options.watch.is_some() {
        1
    } else {
        (cores / 2).max(1)
    };
    let runs = files.iter().enumerate().map(|(n, file)| {
        let options = &options;
        async move {
            let name = file
                .file_stem()
                .context("a scenario's name")?
                .to_string_lossy();
            let scenario = scenario::parse(&name, &fs::read_to_string(file)?)?;
            let out = firmware::dir(root).join("scenarios").join(&*name);
            if out.exists() {
                fs::remove_dir_all(&out)?;
            }
            fs::create_dir_all(&out)?;
            let ports = (options.cosim + n as u16, options.speaker + n as u16);
            let (passed, report) = one(root, elf, &scenario, &out, options.watch, ports).await?;
            anyhow::Ok((name.to_string(), passed, report))
        }
    });
    // In order, each as soon as it and the ones before it are done.
    let mut done = stream::iter(runs).buffered(jobs);
    let mut failed = Vec::new();
    while let Some(result) = done.next().await {
        let (name, passed, report) = result?;
        print!("{report}");
        if !passed {
            failed.push(name);
        }
    }
    println!();
    if failed.is_empty() {
        println!("{} scenarios passed", files.len());
    } else {
        println!(
            "{} of {} scenarios failed: {}",
            failed.len(),
            files.len(),
            failed.join(", ")
        );
    }
    Ok(failed.is_empty())
}

/// The scenario files named, or all of `sim/scenarios`.
fn files(root: &Path, names: &[String]) -> Result<Vec<PathBuf>> {
    let dir = root.join("sim/scenarios");
    if names.is_empty() {
        let mut all: Vec<_> = fs::read_dir(&dir)?
            .map(|e| Ok(e?.path()))
            .filter(|p| {
                p.as_ref()
                    .map_or(true, |p| p.extension().is_some_and(|e| e == "scn"))
            })
            .collect::<Result<_>>()?;
        all.sort();
        return Ok(all);
    }
    names
        .iter()
        .map(|n| {
            let path = PathBuf::from(n);
            if path.exists() {
                return Ok(path);
            }
            let named = dir.join(format!("{n}.scn"));
            if named.exists() {
                return Ok(named);
            }
            bail!("no scenario {n}")
        })
        .collect()
}

/// One scenario on a fresh speaker, its emulator on `ports` (co-simulation, cast); whether it
/// passed, and what it says of itself.
async fn one(
    root: &Path,
    elf: &Path,
    scenario: &Scenario,
    out: &Path,
    watch: Option<SocketAddr>,
    (cosim, cast): (u16, u16),
) -> Result<(bool, String)> {
    let mut report = format!("\n{}\n", scenario.name);
    let image = out.join("flash.bin");
    firmware::image(elf, "NoriHW sim", &image)?;
    let mut speaker = Speaker::start(&image, cosim, Network::Forward(cast), false).await?;
    let page = watch.map(|addr| {
        tokio::spawn(web::serve(
            addr,
            speaker.hub.clone(),
            speaker.inputs.clone(),
            None,
        ))
    });
    let mut run = Run::new(
        speaker.hub.clone(),
        speaker.inputs.clone(),
        firmware::dir(root).join("media"),
        out.to_path_buf(),
        cast,
    );
    let mut panic = speaker.hub.panic();

    let started = Instant::now();
    let mut passed = true;
    for step in &scenario.steps {
        let at = Instant::now();
        // The step, unless the emulator stops or the firmware panics first.
        let result = tokio::select! {
            result = run.step(step) => result,
            stopped = speaker.stopped() => stopped,
            first = panic.wait_for(Option::is_some) => {
                let line = first.map(|p| p.clone().unwrap_or_default()).unwrap_or_default();
                Err(anyhow!("the firmware panicked: {line}"))
            }
        };
        // A song nori could not send fails the step it was sent during.
        let result = result.and_then(|()| match run.host_failed() {
            Some(e) => Err(e.context("nori could not send a song")),
            None => Ok(()),
        });
        match result {
            Ok(()) => {
                let took = at.elapsed().as_secs_f32();
                writeln!(report, "  ok    {:<52} {took:5.1}s", step.text)?;
            }
            Err(e) => {
                writeln!(report, "  FAIL  {}  (line {})", step.text, step.line)?;
                writeln!(report, "        {e:#}")?;
                if let Some(summary) = run.host_summary() {
                    writeln!(report, "        {summary}")?;
                }
                passed = false;
                break;
            }
        }
    }
    writeln!(
        report,
        "  {} in {:.0}s, output in {}",
        if passed { "passed" } else { "failed" },
        started.elapsed().as_secs_f32(),
        out.display()
    )?;

    run.shot(if passed { "end" } else { "failed" })?;
    fs::write(out.join("log.txt"), speaker.hub.lines().join("\n"))?;
    if let Some(page) = page {
        page.abort();
    }
    speaker.stop().await;
    Ok((passed, report))
}
