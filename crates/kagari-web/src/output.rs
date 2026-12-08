//! Explicit script output, copied only up to the remaining transport budget.
use crate::protocol::{Response, WebError, prefix};
#[cfg(feature = "source")]
use kagari::engine::KagariEngine;
use kagari::error::EmbeddingError;
use kagari_runtime::host::HostError;
#[cfg(not(feature = "source"))]
use kagari_runtime::native::installation::NativeInstallation;
use kagari_stdlib::io;
#[cfg(not(feature = "source"))]
use kagari_stdlib::portable;

use std::{
    mem,
    sync::{Arc, Mutex},
};

pub(crate) const OUTPUT_BYTES: usize = 64 * 1024;
pub(crate) const OUTPUT_MESSAGES: usize = 256;
pub(crate) const MESSAGE_BYTES: usize = 4096;

#[derive(Default)]
pub(crate) struct Output {
    messages: Vec<String>,
    bytes: usize,
    truncated: bool,
}

impl Output {
    fn push(&mut self, text: &str, suffix: &str) {
        if self.messages.len() == OUTPUT_MESSAGES || self.bytes == OUTPUT_BYTES {
            self.truncated = true;
            return;
        }
        let budget = MESSAGE_BYTES.min(OUTPUT_BYTES - self.bytes);
        let kept_text = prefix(text, budget);
        let kept_suffix = if kept_text.len() == text.len() {
            prefix(suffix, budget - kept_text.len())
        } else {
            ""
        };
        self.truncated |= kept_text.len() < text.len() || kept_suffix.len() < suffix.len();
        let kept_bytes = kept_text.len() + kept_suffix.len();
        let mut message = String::with_capacity(kept_bytes);
        message.push_str(kept_text);
        message.push_str(kept_suffix);
        self.bytes += kept_bytes;
        self.messages.push(message);
    }

    pub(crate) fn drain(&mut self) -> (Vec<String>, bool) {
        let previous = mem::take(self);
        (previous.messages, previous.truncated)
    }
}

#[cfg(feature = "source")]
pub(crate) fn engine(output: Arc<Mutex<Output>>) -> Result<KagariEngine, EmbeddingError> {
    let mut builder =
        KagariEngine::builder().map_err(|error| EmbeddingError::Registration { error })?;
    // The adapter owns this lexical root; memory:// inputs never access a filesystem.
    builder.source_root("/kagari-browser")?;
    builder.install_standard_library(Some(bindings(output)), &Default::default())?;
    builder.build()
}

#[cfg(not(feature = "source"))]
pub(crate) fn installation(
    output: Arc<Mutex<Output>>,
) -> Result<NativeInstallation, EmbeddingError> {
    portable::installation(Some(bindings(output)), &Default::default())
        .map_err(|error| EmbeddingError::Registration { error })
}

pub(crate) fn bindings(output: Arc<Mutex<Output>>) -> io::OutputBindings {
    io::bindings(move |text, suffix| {
        output
            .lock()
            .map_err(|_| HostError::new("output queue poisoned"))?
            .push(text, suffix);
        Ok(())
    })
}

pub(crate) fn respond(output: &Mutex<Output>, mut response: Response) -> String {
    match output.lock() {
        Ok(mut output) => (response.output, response.output_truncated) = output.drain(),
        Err(_) => {
            response.status = "error";
            response.error = Some(WebError::new(
                "WEB_OUTPUT_POISONED",
                "output queue poisoned; replace the instance",
            ));
        }
    }
    response.json()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_utf8_bounded_and_drain_resets_the_budget() {
        let mut queue = Output::default();
        let text = "x".repeat(MESSAGE_BYTES - 1);
        queue.push(&format!("{text}😀"), "\n");
        assert_eq!(queue.messages[0], text);
        for _ in 1..OUTPUT_BYTES / MESSAGE_BYTES {
            queue.push(&text, "\n");
        }
        queue.push("", "\n");
        queue.push("not kept", "");
        assert_eq!(queue.bytes, OUTPUT_BYTES);
        let (messages, truncated) = queue.drain();
        assert!(truncated);
        assert_eq!(
            messages.iter().map(String::len).sum::<usize>(),
            OUTPUT_BYTES
        );
        assert_eq!(messages[1], format!("{text}\n"));
        assert_eq!(messages.last().unwrap(), "\n");
        for _ in 0..OUTPUT_MESSAGES + 1 {
            queue.push("", "");
        }
        let (messages, truncated) = queue.drain();
        assert_eq!(messages.len(), OUTPUT_MESSAGES);
        assert!(truncated);
        let full = "x".repeat(MESSAGE_BYTES);
        queue.push(&full, "\n");
        assert_eq!(queue.drain(), (vec![full], true));
        queue.push("new", "");
        assert_eq!(queue.drain(), (vec!["new".to_owned()], false));
    }
}
