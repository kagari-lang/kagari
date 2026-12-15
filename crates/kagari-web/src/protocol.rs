//! Bounded, owned wire records; heap graphs and runtime identities never cross JS.
use crate::diagnostics::Diagnostic;
#[cfg(feature = "source")]
use kagari::error::EmbeddingError;
use kagari_runtime::compact::ExecutionError;
#[cfg(not(feature = "source"))]
use kagari_runtime::error::RuntimeError;
use serde::Serialize;
use serde_json::to_string;
use std::fmt::{self, Write};

pub(crate) const TEXT_BYTES: usize = 4096;
pub(crate) const RESULT_BYTES: usize = 16 * 1024;

pub(crate) fn prefix(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

struct BoundedText {
    text: String,
    truncated: bool,
}

impl Write for BoundedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let kept = prefix(text, TEXT_BYTES - self.text.len());
        self.text.push_str(kept);
        if kept.len() != text.len() {
            self.truncated = true;
            return Err(fmt::Error);
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(crate) struct WebError {
    pub code: String,
    pub severity: &'static str,
    pub message: String,
    pub truncated: bool,
}

impl WebError {
    pub(crate) fn new(code: &str, message: impl fmt::Display) -> Self {
        let mut buffer = BoundedText {
            text: String::new(),
            truncated: false,
        };
        let _ = write!(buffer, "{message}");
        Self {
            code: prefix(code, 128).to_owned(),
            severity: "error",
            message: buffer.text,
            truncated: buffer.truncated || code.len() > 128,
        }
    }

    #[cfg(not(feature = "source"))]
    pub(crate) fn runtime(error: &RuntimeError) -> Self {
        Self::new(error.kind().code(), error)
    }

    pub(crate) fn execution(error: &ExecutionError) -> Self {
        Self::new(error.code(), error)
    }

    #[cfg(feature = "source")]
    pub(crate) fn sdk(error: &EmbeddingError) -> Self {
        if error.diagnostics().is_some() {
            // Structured diagnostics already carry the messages and locations.
            Self::new(&error.code(), error)
        } else {
            Self::new(&error.code(), format_args!("{error:?}"))
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "tag", rename_all = "snake_case")]
pub(crate) enum OwnedResult {
    Unit,
    Bool { value: bool },
    I32 { value: String },
    I64 { value: String },
    U64 { value: String },
    F32 { value: String },
    F64 { value: String },
    String { value: String, truncated: bool },
    Opaque { kind: &'static str },
}

impl OwnedResult {
    pub(crate) fn string(text: &str) -> Self {
        Self::String {
            value: prefix(text, RESULT_BYTES).to_owned(),
            truncated: text.len() > RESULT_BYTES,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Response {
    pub version: u8,
    pub status: &'static str,
    pub output: Vec<String>,
    pub output_truncated: bool,
    pub result: Option<OwnedResult>,
    pub error: Option<WebError>,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_truncated: bool,
}

impl Response {
    pub(crate) fn new(status: &'static str) -> Self {
        Self {
            version: 1,
            status,
            output: Vec::new(),
            output_truncated: false,
            result: None,
            error: None,
            diagnostics: Vec::new(),
            diagnostics_truncated: false,
        }
    }

    pub(crate) fn json(&self) -> String {
        to_string(self).expect("bounded JSON records")
    }

    pub(crate) fn error(error: WebError) -> Self {
        Self {
            error: Some(error),
            ..Self::new("error")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_unicode_prefixes_are_bounded() {
        assert_eq!(prefix("a😀b", 4), "a");
        let error = WebError::new("WEB_TEST", "😀".repeat(TEXT_BYTES));
        assert_eq!(error.message.len(), TEXT_BYTES);
        assert!(error.truncated);
    }
}
