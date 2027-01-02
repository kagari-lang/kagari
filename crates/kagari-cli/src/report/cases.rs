//! Stream individual test outcomes. Only the aggregate survives a case.

use super::MessageFormat;
use crate::{args::OutputOptions, progress::Request};
use kagari::{Error, Result, RuntimeErrorKind};
use kagari_source::presentation::render::escape;
use serde::Serialize;
use serde_json::to_writer;
use std::{
    io::{self, Write},
    ops::Range,
    time::Duration,
};

#[derive(Default, Debug, Serialize)]
pub(crate) struct Counts {
    pub listed: usize,
    pub passed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub not_run: usize,
    pub filtered_out: usize,
}

impl Counts {
    pub fn selected(&self) -> usize {
        self.listed + self.passed + self.failed + self.cancelled + self.not_run
    }

    pub(super) fn summary(&self) -> io::Result<()> {
        writeln!(
            io::stdout().lock(),
            "tests: {} passed, {} failed, {} cancelled, {} not run, {} listed, {} filtered out",
            self.passed,
            self.failed,
            self.cancelled,
            self.not_run,
            self.listed,
            self.filtered_out
        )
    }
}

#[derive(Serialize)]
struct Location {
    path: String,
    byte_start: usize,
    byte_end: usize,
}

impl Location {
    fn new(path: &str, range: Range<usize>) -> Self {
        Self {
            path: if cfg!(windows) {
                path.replace('\\', "/")
            } else {
                path.to_owned()
            },
            byte_start: range.start,
            byte_end: range.end,
        }
    }
}

#[derive(Serialize)]
struct Failure {
    kind: String,
    code: &'static str,
    message: String,
    location: Option<Location>,
}

impl Failure {
    fn from_error(error: &Error) -> Self {
        let (kind, location) = match error {
            Error::Execution(cause) => {
                let location = cause
                    .location()
                    .and_then(|site| site.source())
                    .map(|source| {
                        let span = source.span();
                        Location::new(source.uri(), span.start as usize..span.end as usize)
                    });
                (cause.kind(), location)
            }
            Error::Cancelled => (RuntimeErrorKind::Cancelled, None),
            _ => (RuntimeErrorKind::EngineFault, None),
        };
        Self {
            kind: format!("{kind:?}"),
            code: kind.code(),
            message: error.to_string(),
            location,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Listed,
    Passed,
    Failed,
    Cancelled,
    NotRun,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Listed => "listed",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::NotRun => "not run",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Case<'a> {
    #[serde(rename = "type")]
    record: &'static str,
    context: &'a str,
    name: &'a str,
    location: Location,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ns: Option<u128>,
    error: Option<Failure>,
    output: String,
    output_truncated: bool,
}

impl<'a> Case<'a> {
    pub fn new(context: &'a str, name: &'a str, path: &str, range: Range<usize>) -> Self {
        Self {
            record: "test",
            context,
            name,
            location: Location::new(path, range),
            status: Status::NotRun,
            elapsed_ns: None,
            error: None,
            output: String::new(),
            output_truncated: false,
        }
    }

    pub fn listed(&mut self) {
        self.status = Status::Listed;
    }

    pub fn attempted(
        &mut self,
        elapsed: Duration,
        result: Result<()>,
        output: String,
        truncated: bool,
    ) {
        self.elapsed_ns = Some(elapsed.as_nanos());
        self.output_truncated = truncated;
        self.status = match result {
            Ok(()) => Status::Passed,
            Err(error) => {
                self.error = Some(Failure::from_error(&error));
                self.output = output;
                if error.is_cancelled() {
                    Status::Cancelled
                } else {
                    Status::Failed
                }
            }
        };
    }

    pub fn publish(self, counts: &mut Counts, request: &Request) {
        match self.status {
            Status::Listed => counts.listed += 1,
            Status::Passed => counts.passed += 1,
            Status::Failed => counts.failed += 1,
            Status::Cancelled => counts.cancelled += 1,
            Status::NotRun => counts.not_run += 1,
        }
        if let Err(error) = self.write(io::stdout().lock(), request.options) {
            request.output_failed(error);
        }
    }

    fn write(&self, mut out: impl Write, options: OutputOptions) -> io::Result<()> {
        if options.message_format == MessageFormat::Json {
            to_writer(&mut out, self)?;
            writeln!(out)?;
        } else if self.status == Status::Listed {
            writeln!(out, "{}", self.name)?;
        } else if !options.quiet || self.status != Status::Passed {
            writeln!(out, "test {} ... {}", self.name, self.status.label())?;
            if let Some(error) = &self.error {
                let site = error.location.as_ref().unwrap_or(&self.location);
                writeln!(
                    out,
                    "  {} at {}:{}..{}: {}",
                    error.code,
                    escape(&site.path),
                    site.byte_start,
                    site.byte_end,
                    escape(&error.message)
                )?;
                for line in self.output.lines() {
                    writeln!(out, "  {}", escape(line))?;
                }
                if self.output_truncated {
                    writeln!(out, "  [output truncated]")?;
                }
            }
        }
        out.flush()
    }
}
