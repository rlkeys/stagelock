//! What the UI needs to show an error or warning in the operator's language.

use std::fmt;

use serde::Serialize;
use serde_json::{Map, Value};

/// The UI translates `code` and fills in `params`. `text` is the same message in English, for the
/// logs and for codes the UI does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    code: &'static str,
    params: Map<String, Value>,
    text: String,
}

impl Message {
    /// Every code needs a translation in `src/i18n/pt.ts`: a frontend test looks for them in calls
    /// to this function.
    pub fn new(code: &'static str, text: impl fmt::Display) -> Self {
        Self {
            code,
            params: Map::new(),
            text: text.to_string(),
        }
    }

    /// Value of `{name}` in the translation. It may contain other messages.
    pub fn with(mut self, name: &str, value: impl Serialize) -> Self {
        let value = serde_json::to_value(value).unwrap_or_default();
        self.params.insert(name.into(), value);
        self
    }

    #[cfg(all(test, windows))]
    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Error that can be shown to the operator.
pub trait Explain: fmt::Display {
    fn explain(&self) -> Message;
}

impl<E: Explain> From<E> for Message {
    fn from(error: E) -> Self {
        error.explain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_with_the_field_names_used_by_the_ui() {
        let reason = Message::new("test.inner", "inner");
        let message = Message::new("test.outer", "outer: inner")
            .with("count", 2)
            .with("reason", reason);

        assert_eq!(
            serde_json::to_value(message).expect("Message is serializable"),
            serde_json::json!({
                "code": "test.outer",
                "params": {
                    "count": 2,
                    "reason": { "code": "test.inner", "params": {}, "text": "inner" }
                },
                "text": "outer: inner"
            })
        );
    }
}
