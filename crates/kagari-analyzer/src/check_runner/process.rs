//! Bounded process capture and group-wide cancellation for external checks.

use crate::state::ExternalCheckCommand;
use kagari_base::cancellation::CancellationToken;
#[cfg(windows)]
use process_wrap::std::JobObject;
#[cfg(unix)]
use process_wrap::std::ProcessGroup;
use process_wrap::std::{ChildWrapper, CommandWrap};
use std::{
    fs::File,
    io::{self, Error, ErrorKind, Read, Seek},
    path::Path,
    process::{ExitStatus, Stdio},
    sync::Arc,
    task::{Wake, Waker},
    thread::{self, Thread},
    time::Duration,
};

use tempfile::tempfile;

const POLL: Duration = Duration::from_millis(20);
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

pub(super) struct Output {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Captures output in anonymous files, so an inherited pipe cannot strand a worker.
/// The wrapped child owns a Unix process group or a Windows job from spawn.
pub(super) fn execute(
    command: &ExternalCheckCommand,
    directory: &Path,
    input: Option<File>,
    cancel: &CancellationToken,
) -> io::Result<Output> {
    check_cancel(cancel)?;
    let stdout = tempfile()?;
    let stderr = tempfile()?;
    let child_stdout = stdout.try_clone()?;
    let child_stderr = stderr.try_clone()?;
    let mut process = CommandWrap::with_new(&command.program, |process| {
        process
            .args(&command.args)
            .current_dir(directory)
            .stdin(input.map_or_else(Stdio::null, Stdio::from))
            .stdout(child_stdout)
            .stderr(child_stderr);
    });
    #[cfg(unix)]
    process.wrap(ProcessGroup::leader());
    #[cfg(windows)]
    process.wrap(JobObject);
    let _wake = cancel.subscribe(Waker::from(Arc::new(Unpark(thread::current()))));
    check_cancel(cancel)?;
    let mut child = RunningChild {
        child: process.spawn()?,
        finished: false,
    };
    let status = loop {
        check_cancel(cancel)?;
        check_size(&stdout, &stderr)?;
        if let Some(status) = child.child.try_wait()? {
            child.finished = true;
            break status;
        }
        thread::park_timeout(POLL);
    };
    check_cancel(cancel)?;
    check_size(&stdout, &stderr)?;
    Ok(Output {
        status,
        stdout: capture(stdout)?,
        stderr: capture(stderr)?,
    })
}

fn capture(mut stream: File) -> io::Result<Vec<u8>> {
    stream.rewind()?;
    let mut bytes = Vec::new();
    stream.take(MAX_OUTPUT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err(output_limit());
    }
    Ok(bytes)
}

fn check_size(stdout: &File, stderr: &File) -> io::Result<()> {
    if stdout.metadata()?.len() > MAX_OUTPUT || stderr.metadata()?.len() > MAX_OUTPUT {
        return Err(output_limit());
    }
    Ok(())
}

fn output_limit() -> Error {
    Error::other("external check exceeded the output limit")
}

fn check_cancel(cancel: &CancellationToken) -> io::Result<()> {
    cancel
        .check()
        .map_err(|_| Error::new(ErrorKind::Interrupted, "external check cancelled"))
}

struct RunningChild {
    child: Box<dyn ChildWrapper>,
    finished: bool,
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        if !self.finished {
            if let Err(error) = self.child.start_kill() {
                // It may have exited between the cancellation and the group kill.
                if !matches!(self.child.try_wait(), Ok(Some(_))) {
                    eprintln!("kagari-analyzer: could not cancel external check: {error}");
                    return;
                }
            }
            let _ = self.child.wait();
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}
