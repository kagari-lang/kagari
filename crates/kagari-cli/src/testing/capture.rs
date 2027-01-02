//! One installation writes to the current serial invocation only.

use crate::compact::script_groups;
use kagari::{Engine, Result};
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "full-stdlib")]
use kagari_stdlib::log::{Event, Sink};
use std::{
    mem,
    sync::{Arc, Mutex},
};

const DISPLAY_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Output {
    pub text: String,
    pub truncated: bool,
}

impl Output {
    fn append(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        let remaining = DISPLAY_BYTES - self.text.len();
        let end = text.floor_char_boundary(remaining);
        self.text.push_str(&text[..end]);
        self.truncated = end < text.len();
    }
}

#[derive(Clone, Default)]
pub(super) struct Capture(Arc<Mutex<Output>>);

impl Capture {
    pub fn install(&self, cancel: &CancellationToken) -> Result<Engine> {
        let sink = self.clone();
        let builder = Engine::builder()
            .with_overflow_checks(true)
            .with_std_modules(script_groups().iter())
            .with_output(move |text, suffix| {
                let mut output = sink.0.lock().unwrap();
                output.append(text);
                output.append(suffix);
                Ok(())
            });
        #[cfg(feature = "full-stdlib")]
        let builder = builder.with_log_sink(self.clone());
        builder.build_with_cancel(cancel)
    }

    pub fn take(&self) -> Output {
        mem::take(&mut *self.0.lock().unwrap())
    }
}

#[cfg(feature = "full-stdlib")]
impl Sink for Capture {
    fn write(&self, event: Event) -> bool {
        let mut output = self.0.lock().unwrap();
        output.append(&event.message);
        output.append("\n");
        true
    }
}
