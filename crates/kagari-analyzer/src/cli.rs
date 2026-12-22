//! Startup options for transport, tracing and the scheduler.
use std::{
    ffi::OsString,
    io::{self, Error, ErrorKind},
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroUsize,
    path::PathBuf,
    str::FromStr,
    thread,
};

#[derive(Clone, Copy)]
pub(crate) enum TransportMode {
    Stdio,
    TcpListen(SocketAddr),
    TcpConnect(SocketAddr),
}

impl TransportMode {
    pub(crate) fn validate(self) -> io::Result<Self> {
        let addr = match self {
            Self::Stdio => return Ok(self),
            Self::TcpListen(addr) | Self::TcpConnect(addr) => addr,
        };
        if !addr.ip().is_loopback() {
            return Err(invalid_input(format!(
                "TCP transport requires a loopback address, got {addr}"
            )));
        }
        if matches!(self, Self::TcpConnect(_)) && addr.port() == 0 {
            return Err(invalid_input("TCP connect requires a nonzero port"));
        }
        Ok(self)
    }
}

pub(crate) enum TraceTarget {
    Off,
    Stderr,
    File(PathBuf),
}

pub(crate) struct LaunchConfig {
    pub(crate) transport: TransportMode,
    pub(crate) trace: TraceTarget,
    pub(crate) debounce_ms: u64,
    pub(crate) max_check_threads: usize,
}

/// Parses arguments after the executable name without opening files or sockets.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<LaunchConfig> {
    let mut args = args.into_iter();
    let mut transport = None;
    let mut trace = None;
    let mut debounce_ms = None;
    let mut max_check_threads = None;

    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy();
        match flag.as_ref() {
            "--stdio" | "--listen" | "--connect" | "--socket" => {
                let mode = match flag.as_ref() {
                    "--stdio" => TransportMode::Stdio,
                    "--listen" => TransportMode::TcpListen(parse_value(
                        &mut args,
                        &flag,
                        "a numeric IP address and port",
                    )?),
                    "--connect" => TransportMode::TcpConnect(parse_value(
                        &mut args,
                        &flag,
                        "a numeric IP address and port",
                    )?),
                    _ => TransportMode::TcpConnect(SocketAddr::from((
                        Ipv4Addr::LOCALHOST,
                        parse_value(&mut args, &flag, "a port number (1–65535)")?,
                    ))),
                };
                set_once(&mut transport, mode.validate()?, "transport mode")?;
            }
            "--trace" => {
                let value = value(&mut args, &flag)?;
                let target = if value == "stderr" {
                    TraceTarget::Stderr
                } else {
                    TraceTarget::File(value.into())
                };
                set_once(&mut trace, target, &flag)?;
            }
            "--debounce-ms" => {
                let delay = parse_value(&mut args, &flag, "a nonnegative integer (milliseconds)")?;
                set_once(&mut debounce_ms, delay, &flag)?;
            }
            "--max-check-threads" => {
                let count: NonZeroUsize = parse_value(&mut args, &flag, "a positive integer")?;
                set_once(&mut max_check_threads, count.get(), &flag)?;
            }
            _ => return Err(invalid_input(format!("unrecognized argument {flag:?}"))),
        }
    }

    Ok(LaunchConfig {
        transport: transport.unwrap_or(TransportMode::Stdio),
        trace: trace.unwrap_or(TraceTarget::Off),
        debounce_ms: debounce_ms.unwrap_or_default(),
        max_check_threads: max_check_threads.unwrap_or_else(|| {
            thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).max(1))
        }),
    })
}

fn value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> io::Result<OsString> {
    args.next()
        .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
        .ok_or_else(|| invalid_input(format!("{flag} requires a value")))
}

fn parse_value<T: FromStr>(
    args: &mut impl Iterator<Item = OsString>,
    flag: &str,
    expected: &str,
) -> io::Result<T> {
    let value = value(args, flag)?;
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| invalid_input(format!("{flag} expects {expected}, got {value:?}")))
}

fn set_once<T>(slot: &mut Option<T>, value: T, name: &str) -> io::Result<()> {
    if slot.is_some() {
        return Err(invalid_input(format!("{name} may only be specified once")));
    }
    *slot = Some(value);
    Ok(())
}

fn invalid_input(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, message.into())
}
