//! A scenario file: one step a line, words split on spaces (a quoted word keeps its spaces),
//! `key=value` options after the words, `#` starting a comment.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use nori_sink_protocol::{Button as NoriButton, Codec};

use super::{Control, Said, Scenario, SongStep, Step, WITHIN, What};
use crate::board::Button;
use crate::media::Tone;

pub fn parse(name: &str, text: &str) -> Result<Scenario> {
    let mut steps = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let words = words(line).with_context(|| format!("{name}:{}", n + 1))?;
        if words.is_empty() {
            continue;
        }
        let what = step(words).with_context(|| format!("{name}:{}: {}", n + 1, line.trim()))?;
        steps.push(Step {
            line: n + 1,
            text: line.trim().to_string(),
            what,
        });
    }
    Ok(Scenario {
        name: name.to_string(),
        steps,
    })
}

/// A line's words, plain and `key=value`.
struct Words {
    plain: Vec<String>,
    options: Vec<(String, String)>,
}

impl Words {
    fn is_empty(&self) -> bool {
        self.plain.is_empty()
    }

    /// The `n`th plain word after the command.
    fn arg(&self, n: usize) -> Option<&str> {
        self.plain.get(n + 1).map(String::as_str)
    }

    fn option(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn number<T: std::str::FromStr>(&self, key: &str, default: T) -> Result<T> {
        match self.option(key) {
            Some(v) => v
                .parse()
                .ok()
                .with_context(|| format!("{key}={v} is not a number")),
            None => Ok(default),
        }
    }

    /// `within=` in seconds, or the default.
    fn within(&self) -> Result<Duration> {
        Ok(Duration::from_secs_f32(
            self.number("within", WITHIN.as_secs_f32())?,
        ))
    }
}

fn words(line: &str) -> Result<Words> {
    // A comment starts with a `#` that starts a word outside quotes (`cover=#e8743b` is no comment).
    let starts_word = |at: usize| at == 0 || line[..at].ends_with([' ', '\t']);
    let in_quotes = |at: usize| line[..at].matches('"').count() % 2 == 1;
    let comment = line
        .char_indices()
        .find(|&(at, c)| c == '#' && starts_word(at) && !in_quotes(at));
    let line = comment.map_or(line, |(at, _)| &line[..at]);
    let mut all = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut had_quotes = false;
    for c in line.chars() {
        match c {
            '"' => (quoted, had_quotes) = (!quoted, true),
            ' ' | '\t' if !quoted => {
                if !word.is_empty() || had_quotes {
                    all.push((std::mem::take(&mut word), had_quotes));
                }
                had_quotes = false;
            }
            c => word.push(c),
        }
    }
    ensure!(!quoted, "a quote is not closed");
    if !word.is_empty() || had_quotes {
        all.push((word, had_quotes));
    }
    let mut words = Words {
        plain: Vec::new(),
        options: Vec::new(),
    };
    for (word, had_quotes) in all {
        match word.split_once('=') {
            // `title="A = B"` is an option; `"A = B"` alone is a plain word.
            Some((key, value)) if !had_quotes || !key.contains(' ') => {
                words.options.push((key.to_string(), value.to_string()))
            }
            _ => words.plain.push(word),
        }
    }
    Ok(words)
}

fn step(w: Words) -> Result<What> {
    let command = w.plain[0].as_str();
    Ok(match command {
        "expect" => What::Expect(fields(&w)?, w.within()?),
        "assert" => What::Assert(fields(&w)?),
        "connect" => What::Connect {
            depth_ms: w.number("depth", 2000)?,
        },
        "disconnect" => What::Disconnect,
        "song" => What::Song(song(&w)?),
        "send" => What::Send(control(&w)?),
        "turn" => What::Turn(w.arg(0).context("turn <detents>")?.parse()?),
        "press" => {
            let button = button(w.arg(0))?;
            let ms = w.arg(1).map_or(Ok(100), str::parse)?;
            What::Press(button, ms)
        }
        "hold" | "release" => {
            ensure!(w.arg(0) == Some("knob"), "only the knob is held");
            What::Hold(command == "hold")
        }
        "heard" => What::Heard(said(&w)?, w.within()?),
        "sound" => What::Sound(w.within()?),
        "quiet" => What::Quiet(seconds(w.arg(0))?),
        "screen" => What::Screen(colour(w.arg(0))?, w.within()?),
        "shot" => What::Shot(w.arg(0).context("shot <name>")?.to_string()),
        "wait" => What::Wait(seconds(w.arg(0))?),
        _ => bail!("no step called {command:?}"),
    })
}

/// The options as `@state` fields: every option but `within`.
fn fields(w: &Words) -> Result<Vec<(String, String)>> {
    let fields: Vec<_> = w
        .options
        .iter()
        .filter(|(k, _)| k != "within")
        .cloned()
        .collect();
    ensure!(!fields.is_empty(), "no field=value to check");
    Ok(fields)
}

fn song(w: &Words) -> Result<SongStep> {
    let codec = match w.arg(0) {
        Some("pcm") => Codec::Pcm,
        Some("flac") => Codec::Flac,
        Some("mp3") => Codec::Mp3,
        _ => bail!("song pcm|flac|mp3 \"title\""),
    };
    Ok(SongStep {
        tone: Tone {
            codec,
            rate: w.number("rate", 44_100)?,
            bits: w.number("bits", 16)?,
            seconds: w.number("seconds", 5.0)?,
            hz: w.number("hz", 440)?,
        },
        title: w.arg(1).context("the song's title")?.to_string(),
        artist: w.option("artist").unwrap_or("Tones").to_string(),
        cover: w.option("cover").map(|c| colour(Some(c))).transpose()?,
    })
}

fn control(w: &Words) -> Result<Control> {
    let number =
        |n: usize| -> Result<f32> { Ok(w.arg(n).context("a number is missing")?.parse()?) };
    Ok(match w.arg(0) {
        Some("pause") => Control::Pause,
        Some("resume") => Control::Resume,
        Some("volume") => Control::Volume(number(1)?),
        Some("flush") => Control::Flush,
        Some("ramp") => Control::Ramp {
            target: number(1)?,
            ms: number(2)? as u32,
        },
        _ => bail!("send pause|resume|volume <0-1>|flush|ramp <0-1> <ms>"),
    })
}

fn said(w: &Words) -> Result<Said> {
    let value = w.arg(1);
    Ok(match w.arg(0) {
        Some("press") => Said::Press(match value {
            Some("playpause") => NoriButton::PlayPause,
            Some("next") => NoriButton::Next,
            Some("previous") => NoriButton::Previous,
            _ => bail!("heard press playpause|next|previous"),
        }),
        Some("volume") => Said::Volume(value.map(str::parse).transpose()?),
        Some("seek") => Said::Seek(value.map(str::parse).transpose()?),
        Some("flushed") => Said::Flushed,
        _ => bail!("heard press|volume|seek|flushed"),
    })
}

fn button(word: Option<&str>) -> Result<Button> {
    match word {
        Some("knob") => Ok(Button::Knob),
        Some("boot") => Ok(Button::Boot),
        _ => bail!("press knob|boot [ms]"),
    }
}

fn colour(word: Option<&str>) -> Result<String> {
    let c = word.context("a colour, rrggbb")?.trim_start_matches('#');
    ensure!(
        c.len() == 6 && c.chars().all(|c| c.is_ascii_hexdigit()),
        "{c} is not a colour, rrggbb"
    );
    Ok(c.to_lowercase())
}

fn seconds(word: Option<&str>) -> Result<Duration> {
    let s: f32 = word.context("seconds")?.parse()?;
    Ok(Duration::from_secs_f32(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_options() {
        let s = parse(
            "t",
            "# a comment\n\
             expect net=ready within=90\n\
             song mp3 \"A # song\" artist=\"Some One\" cover=#E8743B seconds=3\n\
             press boot 800  # long\n",
        )
        .unwrap();
        assert_eq!(s.steps.len(), 3);
        let What::Expect(fields, within) = &s.steps[0].what else {
            panic!()
        };
        assert_eq!(fields, &[("net".to_string(), "ready".to_string())]);
        assert_eq!(*within, Duration::from_secs(90));
        let What::Song(song) = &s.steps[1].what else {
            panic!()
        };
        assert_eq!(song.title, "A # song");
        assert_eq!(song.artist, "Some One");
        assert_eq!(song.cover.as_deref(), Some("e8743b"));
        assert_eq!(song.tone.seconds, 3.0);
        assert!(matches!(s.steps[2].what, What::Press(Button::Boot, 800)));
        assert_eq!(s.steps[2].line, 4);
    }

    #[test]
    fn quoted_empty_value() {
        let s = parse("t", "expect title=\"\"").unwrap();
        let What::Expect(fields, _) = &s.steps[0].what else {
            panic!()
        };
        assert_eq!(fields, &[("title".to_string(), String::new())]);
    }

    #[test]
    fn unknown_step() {
        assert!(parse("t", "dance").is_err());
    }
}
