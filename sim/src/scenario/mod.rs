//! Scenarios: what a person and nori do to the speaker, step by step, and what must follow, in
//! `sim/scenarios/*.scn` (the language is in sim/README.md). Each runs on a speaker of its own.

mod parse;
mod run;

use std::time::Duration;

use nori_sink_protocol::Button as NoriButton;

use crate::board::Button;
use crate::media::Tone;

pub use parse::parse;
pub use run::Run;

/// How long a step that waits for something waits, unless it says `within=`.
pub const WITHIN: Duration = Duration::from_secs(30);

pub struct Scenario {
    pub name: String,
    pub steps: Vec<Step>,
}

/// A step and the line it is on, for the report.
pub struct Step {
    pub line: usize,
    pub text: String,
    pub what: What,
}

pub enum What {
    /// Waits until the firmware's `@state` has these fields.
    Expect(Vec<(String, String)>, Duration),
    /// The `@state` has these fields now.
    Assert(Vec<(String, String)>),
    /// nori connects, says Hello and how much to hold.
    Connect {
        depth_ms: u32,
    },
    /// nori ends the cast.
    Disconnect,
    /// nori sends a song after those before it.
    Song(SongStep),
    /// nori sends a control frame.
    Send(Control),
    /// Knob detents: clockwise when positive.
    Turn(i32),
    /// A button pressed for this long, ms.
    Press(Button, u64),
    /// The knob's switch held down, or let go.
    Hold(bool),
    /// Waits until the speaker has said this to nori (after what earlier `heard`s matched).
    Heard(Said, Duration),
    /// Waits until the speaker sounds.
    Sound(Duration),
    /// The speaker stays silent this long.
    Quiet(Duration),
    /// Waits until the middle of the round screen is this colour, `rrggbb`.
    Screen(String, Duration),
    /// The screens saved as `name.png`.
    Shot(String),
    Wait(Duration),
}

pub struct SongStep {
    pub tone: Tone,
    pub title: String,
    pub artist: String,
    /// Its cover's colour, `rrggbb`.
    pub cover: Option<String>,
}

pub enum Control {
    Pause,
    Resume,
    Volume(f32),
    Flush,
    Ramp { target: f32, ms: u32 },
}

/// A frame the speaker sends nori, as a step names it.
#[derive(Debug)]
pub enum Said {
    Press(NoriButton),
    /// Its knob's volume: any, or this one (to a percent).
    Volume(Option<f32>),
    /// A seek: anywhere, or to this ms (to a second).
    Seek(Option<u32>),
    Flushed,
}
