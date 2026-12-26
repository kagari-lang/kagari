//! LSP connection setup, I/O thread lifetimes and out-of-band telemetry.
use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Error, ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use lsp_server::{Connection, Message};
use lsp_types::notification::{Exit, Notification as NotificationMethod};
use serde::Serialize;
use serde_json::to_vec;

use crate::cli::{TraceTarget, TransportMode};

const TCP_READ_POLL: Duration = Duration::from_millis(250);
const TCP_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Opens one connection and runs the selected driver. The driver must release all
/// channel handles before returning. On stdio it may return `Ok` only after exit
/// or input disconnection, since the library cannot interrupt a blocked stdin read.
pub(crate) fn run(
    mode: TransportMode,
    drive: impl FnOnce(Connection) -> io::Result<ExitCode>,
) -> io::Result<ExitCode> {
    match mode.validate()? {
        TransportMode::Stdio => {
            let (connection, threads) = Connection::stdio();
            let status = drive(connection)?;
            threads.join()?;
            Ok(status)
        }
        TransportMode::TcpListen(addr) => run_tcp(accept(addr)?, drive),
        // lsp-server 0.10.0's TCP threads panic on I/O errors and cannot be
        // interrupted through IoThreads. Both TCP modes need the same teardown.
        TransportMode::TcpConnect(addr) => run_tcp(TcpStream::connect(addr)?, drive),
    }
}

fn accept(addr: SocketAddr) -> io::Result<TcpStream> {
    let listener = TcpListener::bind(addr)?;
    {
        let mut stderr = io::stderr().lock();
        writeln!(
            stderr,
            "kagari-analyzer: listening on {}",
            listener.local_addr()?
        )?;
        stderr.flush()?;
    }
    let (stream, _) = listener.accept()?;
    Ok(stream)
}

fn run_tcp(
    stream: TcpStream,
    drive: impl FnOnce(Connection) -> io::Result<ExitCode>,
) -> io::Result<ExitCode> {
    let stop_reading = Arc::new(AtomicBool::new(false));
    let input = TcpInput {
        stream: stream.try_clone()?,
        stop: Arc::clone(&stop_reading),
    };
    input.stream.set_read_timeout(Some(TCP_READ_POLL))?;
    let mut output = stream.try_clone()?;
    output.set_write_timeout(Some(TCP_WRITE_TIMEOUT))?;
    let (connection, Connection { sender, receiver }) = Connection::memory();
    let reader = thread::spawn(move || {
        let mut input = BufReader::new(input);
        let result = read_tcp(&mut input, |message| sender.send(message).is_ok());
        let input = input.get_ref();
        if input.stop.load(Ordering::Relaxed) {
            // Cancellation can look like EOF halfway through a frame.
            return Ok(());
        }
        // A clean read EOF is only a half-close: let the driver finish and the
        // writer drain replies. A framing or read error aborts the socket.
        if result.is_err() {
            let _ = input.stream.shutdown(Shutdown::Both);
        }
        result
    });
    let writer_stop = Arc::clone(&stop_reading);
    let writer = thread::spawn(move || {
        let result = receiver
            .iter()
            .try_for_each(|message| message.write(&mut output));
        // On write failure cancel the reader so its sender disconnects the driver.
        // On normal completion this happens only after all queued replies were written.
        writer_stop.store(true, Ordering::Relaxed);
        let _ = output.shutdown(Shutdown::Both);
        result
    });

    let result = drive(connection);
    if result.is_err() {
        stop_reading.store(true, Ordering::Relaxed);
        let _ = stream.shutdown(Shutdown::Both);
    }
    let written = join_tcp(writer, "write");
    let read = join_tcp(reader, "read");
    read.and(written).and(result)
}

struct TcpInput {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
}

impl Read for TcpInput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // Socket shutdown alone need not interrupt a pending read on Windows.
        // Retry timeouts below framing to preserve partially read headers and bodies.
        while !self.stop.load(Ordering::Relaxed) {
            match self.stream.read(buffer) {
                Err(error)
                    if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
                {
                    continue;
                }
                result => return result,
            }
        }
        Ok(0)
    }
}

fn read_tcp(input: &mut impl BufRead, forward: impl Fn(Message) -> bool) -> io::Result<()> {
    while let Some(message) = Message::read(input)? {
        let exit = matches!(&message, Message::Notification(n) if n.method == Exit::METHOD);
        if !forward(message) || exit {
            break;
        }
    }
    Ok(())
}

fn join_tcp(thread: JoinHandle<io::Result<()>>, operation: &str) -> io::Result<()> {
    thread
        .join()
        .map_err(|_| Error::other(format!("LSP TCP {operation} thread panicked")))?
        .map_err(|error| Error::new(error.kind(), format!("LSP TCP {operation} failed: {error}")))
}

/// A thread-safe, optional JSON Lines sink. It never uses the protocol writer.
pub(crate) struct TraceSink {
    output: Option<TraceOutput>,
    origin: Instant,
}

// Keep a trace line atomic with respect to other workers sharing the sink.
enum TraceOutput {
    Stderr,
    File(Mutex<File>),
}

#[derive(Serialize)]
pub(crate) struct TraceEvent<'a> {
    pub(crate) method: &'a str,
    pub(crate) generation: Option<u64>,
    pub(crate) elapsed_ms: f64,
    pub(crate) at_ms: f64,
    pub(crate) cache: Option<&'a str>,
    pub(crate) status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source_cache: Option<TraceSourceCache>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) signature_reuse: Option<TraceSignatureReuse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) document_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) run_id: Option<u64>,
}

#[derive(Clone, Copy, Default, Serialize)]
pub(crate) struct TraceSignatureReuse {
    pub(crate) type_surfaces: bool,
    pub(crate) callable_contracts: usize,
}

#[derive(Serialize)]
pub(crate) struct TraceSourceCache {
    /// Physical inputs in the projection, including documents skipped by incremental preparation.
    pub(crate) projected_documents: usize,
    pub(crate) hits: usize,
    pub(crate) misses: usize,
    pub(crate) evictions: usize,
}

impl TraceSink {
    /// Opens the target before the transport can block on an editor connection.
    pub(crate) fn open(target: TraceTarget) -> io::Result<Self> {
        let output = match target {
            TraceTarget::Off => None,
            TraceTarget::Stderr => Some(TraceOutput::Stderr),
            TraceTarget::File(path) => {
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|error| {
                        Error::new(
                            error.kind(),
                            format!("cannot open trace file {}: {error}", path.display()),
                        )
                    })?;
                Some(TraceOutput::File(Mutex::new(file)))
            }
        };
        Ok(Self {
            output,
            origin: Instant::now(),
        })
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.output.is_some()
    }

    pub(crate) fn timestamp(&self, at: Instant) -> f64 {
        at.duration_since(self.origin).as_secs_f64() * 1000.0
    }

    /// Writes one record; an absent generation or cache outcome is JSON null.
    pub(crate) fn record(&self, event: impl Serialize) -> io::Result<()> {
        let Some(output) = &self.output else {
            return Ok(());
        };
        let mut line = to_vec(&event)?;
        line.push(b'\n');
        match output {
            TraceOutput::Stderr => io::stderr().lock().write_all(&line),
            TraceOutput::File(file) => file
                .lock()
                .map_err(|_| Error::other("trace file lock poisoned"))?
                .write_all(&line),
        }
    }
}
