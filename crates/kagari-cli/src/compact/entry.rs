//! Require a runnable entry and map the actor's typed result to a process status.

use crate::{
    CliError, args::OutputOptions, progress::write_error, report::terminal::shell::TerminalShell,
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{EntryValue, ExecutionError, Location, Program, Runtime};
use std::{fmt::Write, path::Path};

pub(crate) fn announce(path: &Path, options: OutputOptions) -> Result<(), CliError> {
    let shell = TerminalShell::new(options);
    if shell.interactive() {
        shell
            .action("Running", path.display())
            .map_err(write_error)?;
    }
    Ok(())
}

pub(crate) fn run(
    program: &Program,
    report_native_value: bool,
    cancel: &CancellationToken,
) -> Result<i32, CliError> {
    let mut runtime = program.runtime(Default::default());
    let value = run_actor(&mut runtime, cancel)?;
    if report_native_value {
        println!("Some(Native): {}", render_value(&runtime, &value)?);
    }
    Ok(value.scalar::<i32>().unwrap_or(0))
}

pub(crate) fn run_actor(
    runtime: &mut Runtime,
    cancel: &CancellationToken,
) -> Result<EntryValue, CliError> {
    let value = runtime
        .run_entry_with_cancel(cancel)
        .map_err(execution_error)?;
    if let Some(failure) = runtime.entry_failure(&value).map_err(execution_error)? {
        let payload = render_value(runtime, &failure.payload)?;
        return Err(CliError::message(1, format!("Result::Err: {payload}")));
    }
    Ok(value)
}

fn execution_error(error: ExecutionError) -> CliError {
    let mut message = format!("{}: {error}", error.code());
    if let Some(location) = error.location() {
        append_location(&mut message, location);
    }
    CliError::message(1, message)
}

fn append_location(message: &mut String, location: &Location) {
    let function = &location.function().declaration;
    let name = function.name().unwrap_or("<generated>").escape_debug();
    let word_pc = location.word_pc();
    let _ = write!(
        message,
        "\n  at {}::{name} (word PC {word_pc}",
        function.module()
    );
    if let Some(source) = location.source() {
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
    if location.tail_calls_elided() {
        message.push_str(" [self-tail callers elided]");
    }
}

fn render_value(runtime: &Runtime, value: &EntryValue) -> Result<String, CliError> {
    if let Some(root) = value.string_root() {
        const MAX_PREVIEW_BYTES: usize = 4096;
        let text = runtime.borrow(&root).map_err(execution_error)?;
        let end = text.floor_char_boundary(MAX_PREVIEW_BYTES);
        let mut preview = text[..end].to_owned();
        if end < text.len() {
            preview.push('…');
        }
        return Ok(preview);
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
