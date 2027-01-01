//! One CLI process owns one debuggee and one DAP session.

use crate::{
    CliError,
    compact::{entry, script_groups},
    current_dir,
};
use kagari::{Engine, Error, Runtime};
use kagari_base::cancellation::CancellationToken;
use kagari_dap::{Adapter, Launch, Notifications, Target, transport};
use kagari_runtime::{compact::HostError, debugger::MAX_TEXT};
use kagari_source::diagnostic::Severity;
use std::{
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::Path,
    sync::{Arc, OnceLock},
};

pub(crate) fn stdio() -> Result<(), CliError> {
    let root = current_dir()?.canonicalize().map_err(failure)?;
    let cancel = CancellationToken::default();
    let launch_cancel = cancel.clone();
    let adapter = Adapter::launch(move |program, notices| {
        let path = Path::new(&program)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !path.starts_with(&root) {
            return Err("launch program must be under the current directory".into());
        }
        // Select debug admission without opening a listener for stdio.
        let (target, actor) = prepare(&path, (Ipv4Addr::LOCALHOST, 0).into())?;
        Ok(Launch::new(target, move || {
            actor.run(notices, launch_cancel)
        }))
    });
    let result = transport::stdio(adapter);
    cancel.cancel();
    result.map_err(failure)
}

pub(crate) fn tcp(path: &Path, listen: SocketAddr) -> Result<(), CliError> {
    let (target, actor) = prepare(path, listen).map_err(failure)?;
    let listener = TcpListener::bind(listen).map_err(failure)?;
    let addr = listener.local_addr().map_err(failure)?;
    writeln!(io::stderr().lock(), "DAP listening on {addr}").map_err(failure)?;
    let (stream, _) = listener.accept().map_err(failure)?;
    drop(listener);
    let cancel = CancellationToken::default();
    let actor_cancel = cancel.clone();
    let result = transport::serve_attached(stream, target, move |notices| {
        actor.run(notices, actor_cancel);
    });
    cancel.cancel();
    result.map_err(failure)
}

struct Actor {
    runtime: Runtime,
    output: Arc<OnceLock<Notifications>>,
}

impl Actor {
    fn run(mut self, notices: Notifications, cancel: CancellationToken) {
        if notices.is_cancelled() {
            return;
        }
        let output = self.output.get_or_init(|| notices);
        if let Err(error) = entry::run_actor(&mut self.runtime, &cancel) {
            output.stderr(&format!("{error}\n"));
        }
        output.terminated();
    }
}

fn prepare(path: &Path, listen: SocketAddr) -> Result<(Target, Actor), String> {
    if !path.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let source = match path.extension().and_then(|ext| ext.to_str()) {
        Some("kgr") => true,
        Some("kbc" | "kapp") => false,
        _ => return Err("expected a .kgr, .kbc or .kapp file".into()),
    };
    // TCP must finish admission before announcing the port. The session's
    // bounded output queue only exists once a client is connected.
    let output = Arc::new(OnceLock::<Notifications>::new());
    let sink = output.clone();
    let engine = Engine::builder()
        .with_debug_server(listen)
        .with_std_modules(script_groups().iter())
        .with_output(move |text, suffix| {
            let notices = sink
                .get()
                .ok_or_else(|| HostError::new("no debug session"))?;
            if suffix.is_empty() || text.len() >= MAX_TEXT {
                notices.output(text);
            } else {
                notices.output(&format!("{text}{suffix}"));
            }
            Ok(())
        })
        .build()
        .map_err(diagnostic)?;
    let program = if source {
        engine.compile_file(path)
    } else {
        engine.load_file(path)
    }
    .map_err(diagnostic)?;
    let (runtime, target) = program.debug_target().map_err(diagnostic)?;
    Ok((target, Actor { runtime, output }))
}

fn diagnostic(error: Error) -> String {
    if let Some(report) = error.diagnostics()
        && let Some(record) = report
            .records()
            .iter()
            .find(|r| r.severity == Severity::Error)
    {
        return format!("{}: {}", record.code, record.message);
    }
    error.to_string()
}

fn failure(error: impl ToString) -> CliError {
    CliError::message(1, error.to_string())
}
