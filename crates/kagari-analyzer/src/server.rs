//! Synchronous transport orchestration; protocol and document policy live in the session.
use crate::session::{Action, Session};
use lsp_server::{Connection, Message};
use std::{
    env,
    io::{self, Error, ErrorKind},
    process::ExitCode,
};

pub(crate) fn run_stdio() -> io::Result<ExitCode> {
    let mut session = Session::new(env::current_dir()?);
    let (connection, threads) = Connection::stdio();
    let status = drive(&connection, &mut session)?;
    drop(connection);
    // Normal completion follows an exit notification or EOF, so the library's
    // reader has stopped. An error returns without joining a still-blocked stdin.
    threads.join()?;
    Ok(status)
}

fn drive(connection: &Connection, session: &mut Session) -> io::Result<ExitCode> {
    for message in &connection.receiver {
        match session.handle(message) {
            Action::Send(messages) => {
                for message in messages {
                    send(connection, message)?;
                }
            }
            Action::Exit(status) => return Ok(status),
        }
    }
    eprintln!("kagari-analyzer: LSP input closed without an exit notification");
    Ok(ExitCode::FAILURE)
}

fn send(connection: &Connection, message: Message) -> io::Result<()> {
    connection
        .sender
        .send(message)
        .map_err(|_| Error::new(ErrorKind::BrokenPipe, "LSP output disconnected"))
}
