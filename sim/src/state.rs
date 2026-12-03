//! The firmware's `@state` line (src/sim.rs): what the speaker shows, as fields by name.

use std::collections::BTreeMap;

/// Each field's value as text, strings without their quotes.
pub type State = BTreeMap<String, String>;

/// The state in a console line, if it is one: `@state net=ready title="A song" ...`.
pub fn parse(line: &str) -> Option<State> {
    let mut rest = line.trim().strip_prefix("@state")?;
    let mut state = State::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(state);
        }
        let (key, after) = rest.split_once('=')?;
        let (value, after) = if after.starts_with('"') {
            quoted(after)?
        } else {
            let end = after.find(' ').unwrap_or(after.len());
            (after[..end].to_string(), &after[end..])
        };
        state.insert(key.to_string(), value);
        rest = after;
    }
}

/// A JSON string at the start of `s`, and what follows it.
fn quoted(s: &str) -> Option<(String, &str)> {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some((serde_json::from_str(&s[..=i]).ok()?, &s[i + 1..])),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_quoted_strings() {
        let state =
            parse(r#"@state net=ready cast=1 title="A \"song\" here" artist="" cover=-1"#).unwrap();
        assert_eq!(state["net"], "ready");
        assert_eq!(state["cast"], "1");
        assert_eq!(state["title"], r#"A "song" here"#);
        assert_eq!(state["artist"], "");
        assert_eq!(state["cover"], "-1");
    }

    #[test]
    fn other_lines_are_not_state() {
        assert_eq!(parse("INFO - on the network"), None);
    }
}
