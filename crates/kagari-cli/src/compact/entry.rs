//! Present the Compact actor's entry outcome without consulting source files.

use crate::CliError;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_runtime::compact::{EntryValue, ErrorSource, ExecutionError, Program, Runtime};
use std::fmt::Write;

pub(crate) fn run(
    program: &Program,
    report_native_value: bool,
    cancel: &CancellationToken,
) -> Result<(), CliError> {
    let mut runtime = program.runtime(Default::default());
    let value = runtime.run_entry(cancel).map_err(execution_error)?;
    if let Some(failure) = runtime.entry_failure(&value).map_err(execution_error)? {
        let payload = render_value(&runtime, &failure.payload)?;
        let mut message = format!("Result::Err: {payload}");
        if let Some(trace) = failure.trace {
            for frame in trace.frames() {
                append_location(
                    &mut message,
                    &frame.function().declaration,
                    frame.word_pc(),
                    frame.source(),
                );
            }
            if trace.omitted_frames() != 0 {
                let _ = write!(message, "\n  … {} more frames", trace.omitted_frames());
            }
        }
        return Err(CliError::message(1, message));
    }
    if report_native_value {
        println!("Some(Executed): {}", render_value(&runtime, &value)?);
    }
    Ok(())
}

fn execution_error(error: ExecutionError) -> CliError {
    let mut message = format!("{}: {error}", error.code());
    if let Some(location) = error.location() {
        append_location(
            &mut message,
            &location.function().declaration,
            location.word_pc(),
            location.source(),
        );
    }
    CliError::message(1, message)
}

fn append_location(
    message: &mut String,
    function: &DefinitionId,
    word_pc: usize,
    source: Option<&ErrorSource>,
) {
    let name = function.name().unwrap_or("<generated>").escape_debug();
    let _ = write!(
        message,
        "\n  at {}::{name} (word PC {word_pc}",
        function.module()
    );
    if let Some(source) = source {
        let span = source.span();
        let _ = write!(
            message,
            ", {} at bytes {}..{}",
            source.uri().escape_debug(),
            span.start,
            span.end,
        );
    }
    message.push(')');
}

fn render_value(runtime: &Runtime, value: &EntryValue) -> Result<String, CliError> {
    if let Some(root) = value.string_root() {
        return runtime
            .string(&root)
            .map(str::to_owned)
            .map_err(execution_error);
    }
    if value.scalar::<()>().is_some() {
        return Ok("()".into());
    }
    macro_rules! scalar {
        ($($ty:ty),+ $(,)?) => {
            $(if let Some(value) = value.scalar::<$ty>() {
                return Ok(value.to_string());
            })+
        };
    }
    scalar!(bool, char, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64);
    Ok(format!("<opaque {:?}>", value.ty()))
}
