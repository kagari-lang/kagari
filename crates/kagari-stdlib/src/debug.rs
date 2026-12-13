//! Render the detached snapshot once, within the checked Native call.
use std::fmt::{self, Write};

use kagari_runtime::{
    compact::{ErrorFrame, NativeCtx, NativeFault, NativeFn, typed},
    native::bundled::NativeModule,
};

pub(crate) fn register(module: &mut NativeModule) {
    module.function("capture_text", typed::<CaptureText>());
}

struct CaptureText;

impl NativeFn for CaptureText {
    type Args = ();
    type Output = String;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<String, NativeFault> {
        let trace = cx.capture_backtrace()?;
        let mut text = TraceText(String::new());
        for frame in trace.frames() {
            cx.check_cancel()?;
            if text.frame(frame).is_err() {
                return Ok(text.truncated());
            }
        }
        let omitted = trace.omitted_frames();
        if omitted != 0 && write!(text, "\n... {omitted} outer frames omitted").is_err() {
            return Ok(text.truncated());
        }
        Ok(text.0)
    }
}

// A frame count alone does not bound the size of escaped symbol names.
struct TraceText(String);

const MAX_BYTES: usize = 64 * 1024;
const TRUNCATED: &str = "\n... backtrace text truncated";

impl Write for TraceText {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        let remaining = MAX_BYTES - self.0.len();
        if value.len() > remaining {
            self.0
                .push_str(&value[..value.floor_char_boundary(remaining)]);
            return Err(fmt::Error);
        }
        self.0.push_str(value);
        Ok(())
    }
}

impl TraceText {
    fn truncated(mut self) -> String {
        self.0
            .truncate(self.0.floor_char_boundary(MAX_BYTES - TRUNCATED.len()));
        self.0.push_str(TRUNCATED);
        self.0
    }

    fn frame(&mut self, frame: &ErrorFrame) -> fmt::Result {
        if !self.0.is_empty() {
            self.write_char('\n')?;
        }
        let function = &frame.function().declaration;
        let module = function.module();
        write!(self, "at {}", module.package().as_str().escape_debug())?;
        for segment in module.segments() {
            write!(self, "::{}", segment.escape_debug())?;
        }
        let name = function.name().unwrap_or("<generated>").escape_debug();
        write!(self, "::{name} (word PC {}", frame.word_pc())?;
        if let Some(source) = frame.source() {
            let span = source.span();
            write!(
                self,
                ", {} at bytes {}..{}",
                source.uri().escape_debug(),
                span.start,
                span.end
            )?;
        }
        self.write_char(')')?;
        if frame.tail_calls_elided() {
            self.write_str(" [self-tail callers elided]")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_BYTES, TRUNCATED, TraceText};
    use std::fmt::Write;

    #[test]
    fn backtrace_truncation_keeps_whole_characters_and_fits_the_marker() {
        let prefix = "a".repeat(MAX_BYTES - TRUNCATED.len() - 1);
        let mut text = TraceText(prefix.clone());
        assert!(text.write_str(&"界".repeat(TRUNCATED.len())).is_err());
        assert_eq!(text.truncated(), format!("{prefix}{TRUNCATED}"));
    }
}
