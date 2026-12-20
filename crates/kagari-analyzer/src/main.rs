//! Analyzer process entry point.
mod check_runner;
mod cli;
mod coordinator;
mod diagnostics;
mod handlers;
mod language;
mod library;
mod main_loop;
mod protocol;
mod scheduler;
mod state;
mod transport;
mod watch;

#[cfg(test)]
mod tests;

use std::{env, io, process::ExitCode};

use crate::{main_loop::MainLoop, state::ServerConfig, transport::TraceSink};

fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("kagari-analyzer: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<ExitCode> {
    let config = cli::parse(env::args_os().skip(1))?;
    let trace = TraceSink::open(config.trace)?;
    let server_config = ServerConfig::new(config.debounce_ms, config.max_check_threads);
    transport::run(config.transport, |connection| {
        MainLoop::new(env::current_dir()?, server_config, &trace)?.run(connection)
    })
}
