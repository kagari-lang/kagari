//! Fallible buffered output for offline inspection.

use crate::{CliError, args::DisassemblyMode, compact::input::Artifacts};
use kagari_bytecode::disassembly::{DisassemblyError, PreparedDisassembly};
use std::{
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

pub(crate) fn run(
    path: &Path,
    dependencies: &[PathBuf],
    mode: &DisassemblyMode,
) -> Result<(), CliError> {
    run_with_writer(path, dependencies, mode, &mut io::stdout().lock())
}

pub(crate) fn run_with_writer(
    path: &Path,
    dependencies: &[PathBuf],
    mode: &DisassemblyMode,
    writer: &mut impl Write,
) -> Result<(), CliError> {
    let selector = match mode {
        DisassemblyMode::Function(selector) => Some(selector.as_str()),
        _ => None,
    };
    let input = Artifacts::read(path, dependencies)?;
    let prepared = PreparedDisassembly::from_bytes_with_dependencies(
        &input.root,
        &input.dependencies(),
        &Default::default(),
    )
    .map_err(|error| match error {
        DisassemblyError::Artifact(error) => input.diagnostic("inspect", error),
        other => CliError::message(1, other.to_string()),
    })?;
    drop(input);
    buffered_output(writer, |writer| match mode {
        DisassemblyMode::ListFunctions => prepared.write_directory(writer).map_err(output_error),
        _ => prepared
            .write_disassembly(writer, selector)
            .map_err(|error| CliError::message(1, error.to_string())),
    })
}

fn buffered_output<W: Write>(
    writer: &mut W,
    render: impl FnOnce(&mut BufWriter<&mut W>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let mut writer = BufWriter::new(writer);
    let result = render(&mut writer).and_then(|()| writer.flush().map_err(output_error));
    // Do not let BufWriter::drop retry buffered bytes after the first write failure.
    let _ = writer.into_parts();
    result
}

fn output_error(error: io::Error) -> CliError {
    CliError::message(
        1,
        format!(
            "cannot write disassembly: {}",
            error.to_string().escape_default(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{buffered_output, output_error};
    use std::io::{self, Write};

    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
        fail_write: bool,
        fail_flush: bool,
    }

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.fail_write {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "closed pipe\n\u{1b}[31m\u{202e}\u{200d}",
                ));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                return Err(io::Error::other("flush failed\u{2066}"));
            }
            Ok(())
        }
    }

    #[test]
    fn buffered_output_flushes_success_and_reports_flush_failure() {
        for fail_flush in [false, true] {
            let mut output = Output {
                fail_flush,
                ..Output::default()
            };
            let result = buffered_output(&mut output, |writer| {
                writer.write_all(b"disassembly\n").map_err(output_error)
            });
            assert_eq!(output.bytes, b"disassembly\n");
            assert_eq!(output.flushes, 1);
            if fail_flush {
                let error = result.unwrap_err();
                assert_eq!(error.exit_code(), 1);
                assert!(error.to_string().contains("flush failed\\u{2066}"));
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn broken_pipe_stops_writes_without_drop_retry_or_flush() {
        // Exercise both a failure while rendering and one draining the final buffer.
        for during_render in [false, true] {
            let mut output = Output {
                fail_write: true,
                ..Output::default()
            };
            let error = buffered_output(&mut output, |writer| {
                writer.write_all(b"buffered prefix").map_err(output_error)?;
                if during_render {
                    writer
                        .write_all(&vec![b'x'; writer.capacity()])
                        .map_err(output_error)?;
                    panic!("rendering must stop at the first write error");
                }
                Ok(())
            })
            .unwrap_err();
            assert_eq!(error.exit_code(), 1);
            assert_eq!(output.writes, 1);
            assert_eq!(output.flushes, 0);
            assert_eq!(output.bytes, b"");
            assert!(
                error
                    .to_string()
                    .contains("closed pipe\\n\\u{1b}[31m\\u{202e}\\u{200d}")
            );
        }
    }
}
