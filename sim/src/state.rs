//! The firmware's `@state` line (src/sim.rs): what the speaker shows, as fields by name.

use std::collections::BTreeMap;

use serde_json::Value;

/// Each field's value as text, strings without their quotes.
pub type State = BTreeMap<String, String>;

/// The state in a console line, if it is one: `@state {"net":"ready","title":"A song",...}`.
pub fn parse(line: &str) -> Option<State> {
    let fields: BTreeMap<String, Value> =
        serde_json::from_str(line.trim().strip_prefix("@state")?).ok()?;
    Some(
        fields
            .into_iter()
            .map(|(key, value)| match value {
                Value::String(s) => (key, s),
                value => (key, value.to_string()),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_strings() {
        let state =
            parse(r#"@state {"net":"ready","cast":1,"title":"A \"song\"","cover":-1}"#).unwrap();
        assert_eq!(state["net"], "ready");
        assert_eq!(state["cast"], "1");
        assert_eq!(state["title"], r#"A "song""#);
        assert_eq!(state["cover"], "-1");
    }

    #[test]
    fn other_lines_are_not_state() {
        assert_eq!(parse("INFO - on the network"), None);
    }
}
