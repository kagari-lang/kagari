//! Bounded DAP streams and opt-in, serial loopback attach.

use std::{
    io::{self, BufReader, Error, ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread::{self, Builder, JoinHandle},
    time::{Duration, Instant},
};

use kagari_runtime::debugger::{DebugCommand, MAX_OUTPUT_EVENTS};
use serde_json::{Value, to_vec};

use crate::{
    Adapter, Notifications, Target,
    actor::Actor,
    session,
    wire::{self, Request},
};

const QUEUE: usize = 32;
const DRAIN: Duration = Duration::from_millis(500);

type Output = (&'static str, String);

#[derive(Default)]
pub(crate) struct Control {
    cancelled: Arc<AtomicBool>,
    failure: OnceLock<Error>,
    active: Mutex<Option<Arc<dyn Actor>>>,
    lease: OnceLock<Arc<AtomicBool>>,
}

impl Control {
    pub fn check(&self) -> io::Result<()> {
        match self.failure.get() {
            Some(error) => Err(Error::new(error.kind(), error.to_string())),
            None => Ok(()),
        }
    }

    pub fn attach(&self, target: &Target) -> Result<(), String> {
        let mut active = self.active.lock().unwrap();
        if self.failure.get().is_some()
            || self.lease.get().is_some()
            || target.claimed.swap(true, Ordering::AcqRel)
        {
            return Err("session failed or actor already claimed".into());
        }
        self.lease
            .set(target.claimed.clone())
            .expect("single session owner");
        target
            .actor
            .command(DebugCommand::Attach)
            .map_err(|e| e.to_string())?;
        // A buffered attach may be dispatched after the reader reached EOF.
        // Honor its response without leaving a newly attached actor behind.
        if self.cancelled.load(Ordering::Acquire) {
            let _ = target.actor.command(DebugCommand::Detach);
        } else {
            *active = Some(target.actor.clone());
        }
        Ok(())
    }

    pub fn detach(&self) {
        if let Some(actor) = self.active.lock().unwrap().take() {
            let _ = actor.command(DebugCommand::Detach);
        }
    }

    // Never wait for a producer, consumer, launch callback or VM inspection.
    pub fn interrupt(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.detach();
    }

    fn fail(&self, error: Error) {
        let _ = self.failure.set(error);
        self.interrupt();
    }
}

struct Release(Arc<Control>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.interrupt();
        // Reader/writer handles can outlive serve, but cannot release this
        // lease or detach a later owner after the session worker has exited.
        if let Some(claimed) = self.0.lease.get() {
            claimed.store(false, Ordering::Release);
        }
    }
}

pub(crate) struct Channel {
    pub control: Arc<Control>,
    pub input: Receiver<Request>,
    pub notices: Notifications,
    pub output: Receiver<Output>,
    send: SyncSender<Vec<u8>>,
    written: Arc<AtomicUsize>,
    progress: (usize, Instant),
    seq: i32,
}

impl Channel {
    // A silent client may stop reading after the very first write. Queue
    // capacity alone cannot protect a stop behind that write.
    pub fn check_writer(&mut self) -> io::Result<()> {
        let written = self.written.load(Ordering::Acquire);
        if written == self.seq as usize || written != self.progress.0 {
            self.progress = (written, Instant::now());
        } else if self.progress.1.elapsed() >= Duration::from_secs(10) {
            return Err(Error::new(ErrorKind::TimedOut, "DAP writer stalled"));
        }
        Ok(())
    }

    pub fn send(&mut self, mut value: Value) -> io::Result<()> {
        // Reserve half the queue for stops and responses. A client that also
        // saturates control traffic loses the session, not the actor.
        // Thread exits are also reflected in the next full threads response.
        if matches!(value["event"].as_str(), Some("output" | "thread"))
            && self.seq as usize - self.written.load(Ordering::Acquire) >= QUEUE / 2
        {
            return Ok(());
        }
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| Error::other("DAP sequence exhausted"))?;
        value["seq"] = self.seq.into();
        let mut bytes = to_vec(&value)?;
        if bytes.len() > wire::MAX_PAYLOAD {
            if value["type"] != "response" {
                return Err(Error::other("oversized event"));
            }
            value["body"] = Value::Null;
            value["success"] = false.into();
            value["message"] = "response too large; request a smaller page".into();
            bytes = to_vec(&value)?;
        }

        self.send
            .try_send(bytes)
            .map_err(|_| Error::new(ErrorKind::BrokenPipe, "DAP writer unavailable or saturated"))
    }
}

fn reader(input: impl Read, send: SyncSender<Request>, control: Arc<Control>) {
    let mut input = BufReader::new(input);
    while !control.cancelled.load(Ordering::Acquire) {
        let request = match wire::read(&mut input) {
            Ok(Some(request)) => request,
            Ok(None) => return control.interrupt(),
            Err(error) => return control.fail(error),
        };
        // Interrupt before enqueue: the consumer itself may be blocked in inspect.
        if request.command == "disconnect" {
            control.interrupt();
        }
        match send.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => return,
            Err(TrySendError::Full(_)) => {
                return control.fail(Error::new(
                    ErrorKind::WouldBlock,
                    "DAP request queue saturated",
                ));
            }
        }
    }
}

/// Serve one session over owned streams. Blocking user I/O is isolated from
/// the actor. Custom streams should arrange to unblock reads/writes on close;
/// arbitrary `Read` and `Write` implementations cannot be forcibly interrupted.
pub fn serve(
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
    adapter: Adapter,
) -> io::Result<()> {
    run(input, output, adapter, Arc::default(), None)
}

/// Serve one loopback attach, starting a host task only after configurationDone.
/// Unlike a reconnectable `TcpServer`, this session owns the task and its output.
pub fn serve_attached(
    stream: TcpStream,
    target: Target,
    start: impl FnOnce(Notifications) + Send + 'static,
) -> io::Result<()> {
    if !stream.local_addr()?.ip().is_loopback() || !stream.peer_addr()?.ip().is_loopback() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "DAP requires loopback",
        ));
    }
    let result = run(
        stream.try_clone()?,
        stream.try_clone()?,
        Adapter::attach(target),
        Arc::default(),
        Some(Box::new(start)),
    );
    let _ = stream.shutdown(Shutdown::Both);
    result
}

/// Reserve stdin and stdout exclusively for protocol traffic. Route script
/// output through `Notifications`, never through the process stdout handle.
pub fn stdio(adapter: Adapter) -> io::Result<()> {
    serve(io::stdin(), io::stdout(), adapter)
}

fn run(
    input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
    adapter: Adapter,
    control: Arc<Control>,
    task: Option<session::Task>,
) -> io::Result<()> {
    let _release = Release(control.clone());
    let (requests, input_rx) = sync_channel(QUEUE);
    let reader_control = control.clone();
    Builder::new().spawn(move || reader(input, requests, reader_control))?;
    let (send, frames) = sync_channel::<Vec<u8>>(QUEUE);
    let (flushed, result) = sync_channel(1);
    let written = Arc::new(AtomicUsize::new(0));
    let completed = written.clone();
    let writer_control = control.clone();
    Builder::new().spawn(move || {
        let status: io::Result<()> = frames.into_iter().try_for_each(|bytes| {
            wire::write(&mut output, &bytes)?;
            completed.fetch_add(1, Ordering::Release);
            Ok(())
        });
        if let Err(error) = &status {
            writer_control.fail(Error::new(error.kind(), error.to_string()));
        }
        let _ = flushed.try_send(status);
    })?;
    let (logs, output) = sync_channel(MAX_OUTPUT_EVENTS);
    let notices = Notifications {
        output: logs,
        finished: Arc::default(),
        cancelled: control.cancelled.clone(),
    };
    let channel = Channel {
        control: control.clone(),
        input: input_rx,
        output,
        notices,
        send,
        written,
        progress: (0, Instant::now()),
        seq: 0,
    };
    let status = session::run(adapter, channel, task);
    control.interrupt();
    control.check()?;
    status?;
    result
        .recv_timeout(DRAIN)
        .map_err(|_| Error::new(ErrorKind::TimedOut, "DAP writer did not drain"))?
}

#[derive(Default)]
struct ServerState {
    stopping: AtomicBool,
    client: Mutex<Option<(TcpStream, Arc<Control>)>>,
}

/// One preinstalled actor, at most one attached client. Disconnect restores
/// Listening. Dropping the server wakes accept, partial frames and live stops.
pub struct TcpServer {
    addr: SocketAddr,
    state: Arc<ServerState>,
    worker: JoinHandle<()>,
}

impl TcpServer {
    pub fn bind(addr: SocketAddr, target: Target) -> io::Result<Self> {
        if !addr.ip().is_loopback() {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "DAP requires loopback",
            ));
        }
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let state = Arc::<ServerState>::default();
        let shared = state.clone();
        let worker = Builder::new().spawn(move || {
            while !shared.stopping.load(Ordering::Acquire) {
                let (stream, peer) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::park_timeout(Duration::from_millis(20));
                        continue;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                if !peer.ip().is_loopback() || stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let (Ok(input), Ok(output)) = (stream.try_clone(), stream.try_clone()) else {
                    continue;
                };
                let control = Arc::<Control>::default();
                {
                    let mut client = shared.client.lock().unwrap();
                    if shared.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    *client = Some((stream, control.clone()));
                }
                let _ = run(
                    input,
                    output,
                    Adapter::attach(target.clone()),
                    control,
                    None,
                );
                if let Some((socket, _)) = shared.client.lock().unwrap().take() {
                    let _ = socket.shutdown(Shutdown::Both);
                }
            }
        })?;
        Ok(Self {
            addr,
            state,
            worker,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for TcpServer {
    fn drop(&mut self) {
        self.state.stopping.store(true, Ordering::Release);
        if let Some((socket, control)) = self.state.client.lock().unwrap().take() {
            control.fail(Error::new(
                ErrorKind::ConnectionAborted,
                "DAP server stopped",
            ));
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.worker.thread().unpark();
    }
}
