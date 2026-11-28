//! LSP lifecycle, capability publication and ordered document notification dispatch.
use crate::{
    documents::Documents,
    protocol::{local_file_path, source_name},
    watch::DeclarationWatch,
};
use lsp_server::{ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, GotoDefinitionParams, InitializeParams, InitializeResult,
    InitializedParams, OneOf, PositionEncodingKind, ServerCapabilities, ServerInfo,
    TextDocumentSyncKind, TextDocumentSyncOptions,
    notification::{
        DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument,
        Exit, Initialized, Notification as NotificationMethod,
    },
    request::{GotoDefinition, Initialize, Request as RequestMethod, Shutdown},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

const REFRESH_DECLARATIONS: &str = "kagari/refreshDeclarations";

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Uninitialized,
    AwaitingInitialized,
    Running,
    Shutdown,
}

pub(crate) enum Action {
    Send(Vec<Message>),
    Exit(ExitCode),
}

pub(crate) struct Session {
    state: State,
    cwd: PathBuf,
    documents: Option<Documents>,
    watch: Option<DeclarationWatch>,
}

impl Session {
    pub(crate) fn new(cwd: PathBuf) -> Self {
        Self {
            state: State::Uninitialized,
            cwd,
            documents: None,
            watch: None,
        }
    }

    pub(crate) fn handle(&mut self, message: Message) -> Action {
        match message {
            Message::Request(request) => {
                let mut outgoing = Vec::new();
                let response = self.request(request, &mut outgoing);
                outgoing.insert(0, response.into());
                Action::Send(outgoing)
            }
            Message::Notification(notification) => self.notification(notification),
            Message::Response(response) => {
                let mut outgoing = Vec::new();
                if let Err(err) = self.watch_response(response, &mut outgoing) {
                    eprintln!("kagari-analyzer: declaration rescan failed: {err}");
                }
                Action::Send(outgoing)
            }
        }
    }

    fn watch_response(
        &mut self,
        response: Response,
        outgoing: &mut Vec<Message>,
    ) -> Result<(), String> {
        if let (State::Running, Some(watch), Some(documents)) =
            (self.state, &mut self.watch, &mut self.documents)
            && watch.acknowledge(response, outgoing)
        {
            rescan(documents, outgoing)?;
        }
        Ok(())
    }

    fn request(&mut self, request: Request, notifications: &mut Vec<Message>) -> Response {
        let reject = |code: ErrorCode, message: &str| {
            Response::new_err(request.id.clone(), code as i32, message.into())
        };
        if self.state == State::Shutdown {
            return reject(ErrorCode::InvalidRequest, "server has shut down");
        }
        if request.method == Initialize::METHOD {
            if self.state != State::Uninitialized {
                return reject(ErrorCode::InvalidRequest, "server is already initialized");
            }
            let params = match decode::<InitializeParams>(request.params) {
                Ok(params) => params,
                Err(error) => return reject(ErrorCode::InvalidParams, &error),
            };
            let watch_patterns = params
                .capabilities
                .workspace
                .as_ref()
                .and_then(|ws| ws.did_change_watched_files.as_ref())
                .filter(|cap| cap.dynamic_registration == Some(true))
                .map(|cap| cap.relative_pattern_support == Some(true));
            let root = initialization_root(params, &self.cwd);
            let documents = match Documents::from_disk(&root) {
                Ok(documents) => documents,
                Err(error) => return reject(ErrorCode::RequestFailed, &error),
            };
            let result = capabilities(documents.is_project());
            self.watch = watch_patterns.and_then(|relative| {
                DeclarationWatch::new(&root, documents.declaration_directory()?, relative)
            });
            self.documents = Some(documents);
            self.state = State::AwaitingInitialized;
            return Response::new_ok(request.id, result);
        }
        if matches!(
            self.state,
            State::Uninitialized | State::AwaitingInitialized
        ) {
            return reject(ErrorCode::ServerNotInitialized, "server is not initialized");
        }
        if request.method == Shutdown::METHOD {
            if let Err(error) = decode::<()>(request.params.clone()) {
                return reject(ErrorCode::InvalidParams, &error);
            }
            self.state = State::Shutdown;
            return Response::new_ok(request.id, ());
        }
        let documents = self
            .documents
            .as_mut()
            .expect("running session has documents");
        match request.method.as_str() {
            REFRESH_DECLARATIONS => {
                if let Err(error) = decode::<()>(request.params) {
                    return reject(ErrorCode::InvalidParams, &error);
                }
                match documents.refresh_declarations() {
                    Ok(changed) => {
                        if changed {
                            collect_diagnostics(documents, notifications);
                        }
                        Response::new_ok(request.id, ())
                    }
                    Err(error) => reject(ErrorCode::RequestFailed, &error),
                }
            }
            GotoDefinition::METHOD if documents.is_project() => {
                let params = match decode::<GotoDefinitionParams>(request.params) {
                    Ok(params) => params,
                    Err(error) => return reject(ErrorCode::InvalidParams, &error),
                };
                match documents.definition(params) {
                    Ok(location) => Response::new_ok(request.id, location),
                    Err(error) => reject(ErrorCode::RequestFailed, &error),
                }
            }
            _ => reject(ErrorCode::MethodNotFound, "unsupported request"),
        }
    }

    fn notification(&mut self, notification: Notification) -> Action {
        if notification.method == Exit::METHOD {
            let valid = decode::<()>(notification.params).is_ok();
            let orderly = valid && self.state == State::Shutdown;
            if !orderly {
                eprintln!("kagari-analyzer: exit requires a completed shutdown and no parameters");
            }
            return Action::Exit(if orderly {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        let mut notifications = Vec::new();
        let result = if notification.method == Initialized::METHOD {
            self.initialized(notification.params, &mut notifications)
        } else if self.state != State::Running {
            Err("notification outside the running session".into())
        } else {
            self.document_notification(
                &notification.method,
                notification.params,
                &mut notifications,
            )
        };
        if let Err(error) = result {
            eprintln!("kagari-analyzer: ignored {}: {error}", notification.method);
        }
        Action::Send(notifications)
    }

    fn initialized(&mut self, params: Value, outgoing: &mut Vec<Message>) -> Result<(), String> {
        if self.state != State::AwaitingInitialized {
            return Err("unexpected initialized notification".into());
        }
        decode::<InitializedParams>(params)?;
        self.state = State::Running;
        if let Some(watch) = &mut self.watch {
            watch.reconcile(outgoing);
        }
        Ok(())
    }

    fn document_notification(
        &mut self,
        method: &str,
        params: Value,
        notifications: &mut Vec<Message>,
    ) -> Result<(), String> {
        let documents = self
            .documents
            .as_mut()
            .expect("running session has documents");
        match method {
            DidChangeWatchedFiles::METHOD => {
                return watched_files(
                    documents,
                    self.watch.as_mut(),
                    decode(params)?,
                    notifications,
                );
            }
            DidOpenTextDocument::METHOD => {
                documents.open(decode::<DidOpenTextDocumentParams>(params)?)?
            }
            DidChangeTextDocument::METHOD => {
                documents.change(decode::<DidChangeTextDocumentParams>(params)?)?
            }
            DidCloseTextDocument::METHOD => notifications.extend(
                documents
                    .close(decode::<DidCloseTextDocumentParams>(params)?)?
                    .into_iter()
                    .map(Message::from),
            ),
            _ if method.starts_with("$/") => return Ok(()),
            _ => return Err("unsupported notification".into()),
        }
        collect_diagnostics(documents, notifications);
        Ok(())
    }
}

fn watched_files(
    documents: &mut Documents,
    watch: Option<&mut DeclarationWatch>,
    params: DidChangeWatchedFilesParams,
    outgoing: &mut Vec<Message>,
) -> Result<(), String> {
    for change in params.changes {
        let name = source_name(&change.uri)?;
        let relevant = match &watch {
            Some(watch) => watch.observes(Path::new(&name)),
            None => documents.contains_declaration_path(&name),
        };
        if relevant {
            if let Some(watch) = watch {
                watch.reconcile(outgoing);
            }
            return rescan(documents, outgoing);
        }
    }
    Ok(())
}

fn rescan(documents: &mut Documents, outgoing: &mut Vec<Message>) -> Result<(), String> {
    if documents.rescan_watched()? {
        collect_diagnostics(documents, outgoing);
    }
    Ok(())
}

fn collect_diagnostics(documents: &mut Documents, notifications: &mut Vec<Message>) {
    match documents.diagnostics() {
        Ok(diagnostics) => notifications.extend(diagnostics.into_iter().map(Message::from)),
        Err(error) => eprintln!("kagari-analyzer: cannot publish diagnostics: {error}"),
    }
}

#[allow(deprecated)] // LSP clients predating workspace folders may send rootUri/rootPath.
fn initialization_root(params: InitializeParams, cwd: &Path) -> PathBuf {
    params
        .workspace_folders
        .into_iter()
        .flatten()
        .find_map(|folder| local_file_path(&folder.uri))
        .or_else(|| params.root_uri.as_ref().and_then(local_file_path))
        .or_else(|| {
            params
                .root_path
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        })
        .unwrap_or_else(|| cwd.to_path_buf())
}

fn decode<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    from_value(params).map_err(|error| format!("invalid parameters: {error}"))
}

fn capabilities(project: bool) -> InitializeResult {
    InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(PositionEncodingKind::UTF16),
            definition_provider: project.then_some(OneOf::Left(true)),
            text_document_sync: Some(
                TextDocumentSyncOptions {
                    open_close: Some(true),
                    change: Some(TextDocumentSyncKind::FULL),
                    ..Default::default()
                }
                .into(),
            ),
            ..Default::default()
        },
        server_info: Some(ServerInfo {
            name: "kagari-analyzer".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(session: &mut Session, method: &str, params: Value) -> Response {
        let Action::Send(messages) =
            session.handle(Request::new(1.into(), method.into(), params).into())
        else {
            panic!("request must receive a response");
        };
        let Some(Message::Response(response)) = messages.into_iter().next() else {
            panic!("expected response")
        };
        response
    }

    fn notify(session: &mut Session, method: &str, params: Value) -> Action {
        session.handle(Notification::new(method.into(), params).into())
    }

    fn code(response: Response) -> i32 {
        response.response_result.unwrap_err().code
    }

    #[test]
    fn invalid_initialized_notifications_do_not_advance_the_session() {
        let mut session = Session::new(std::env::current_dir().unwrap());
        assert!(matches!(
            notify(&mut session, "initialized", json!({})),
            Action::Send(messages) if messages.is_empty()
        ));

        assert!(
            request(&mut session, "initialize", json!({"capabilities": {}}))
                .response_result
                .is_ok()
        );

        assert!(matches!(
            notify(&mut session, "initialized", Value::Null),
            Action::Send(messages) if messages.is_empty()
        ));
        assert_eq!(
            code(request(&mut session, REFRESH_DECLARATIONS, Value::Null)),
            ErrorCode::ServerNotInitialized as i32
        );
        notify(&mut session, "initialized", json!({}));
        assert_eq!(
            code(request(&mut session, REFRESH_DECLARATIONS, json!({}))),
            ErrorCode::InvalidParams as i32
        );
        assert_eq!(
            request(&mut session, REFRESH_DECLARATIONS, Value::Null)
                .response_result
                .unwrap(),
            Value::Null
        );
        assert_eq!(
            code(request(&mut session, "custom/request", Value::Null)),
            -32601
        );
    }
}
