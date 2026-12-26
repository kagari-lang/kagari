//! Exact workspace check admission through the real in-memory LSP loop.

use super::harness::{Gate, Scratch, TestLspClient, file_uri};
use crate::{diagnostics::DiagnosticUpdate, main_loop::Hooks, state::ContextKey};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    ClientCapabilities, DidChangeWatchedFilesParams, FileChangeType, FileEvent, HoverParams,
    Location, NumberOrString, Position, ProgressParamsValue, ProgressToken, Range,
    TextDocumentIdentifier, TextDocumentPositionParams, Uri, WindowClientCapabilities,
    WorkDoneProgress,
    notification::DidChangeWatchedFiles,
    request::{HoverRequest, Request as RequestMethod},
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
use lsp_types::{DidChangeConfigurationParams, notification::DidChangeConfiguration};
#[cfg(unix)]
use serde_json::{from_reader, json};
#[cfg(unix)]
use std::{env::current_exe, io::stdin};

const APP: &str = include_str!("../../tests/fixtures/lsp/check-app.kgr");
const LIB: &str = include_str!("../../tests/fixtures/lsp/check-lib.kgr");
const CALL: Position = Position {
    line: 1,
    character: 10,
};

struct Workspace {
    scratch: Scratch,
    manifest: PathBuf,
    base_manifest: String,
    app_file: Uri,
    lib_file: Uri,
}

impl Workspace {
    fn new() -> Self {
        let scratch = Scratch::new();
        let app = scratch.package("app", APP);
        let lib = scratch.package("lib", LIB);
        fs::write(
            scratch.0.join("Kagari.toml"),
            "[workspace]\nmembers = ['app', 'lib']\n",
        )
        .unwrap();
        let manifest = app.join("Kagari.toml");
        let base_manifest = fs::read_to_string(&manifest).unwrap();
        let app_file = file_uri(&app.join("root.kgr"));
        let lib_file = file_uri(&lib.join("root.kgr"));
        let workspace = Self {
            scratch,
            manifest,
            base_manifest,
            app_file,
            lib_file,
        };
        workspace.alias("dep");
        workspace
    }

    fn alias(&self, alias: &str) {
        fs::write(
            &self.manifest,
            format!(
                "{}[dependencies]\n{alias} = {{ package = 'lib', path = '../lib' }}\n",
                self.base_manifest
            ),
        )
        .unwrap();
    }

    fn client(&self, hooks: Hooks) -> TestLspClient {
        self.client_with_roots(hooks, &[&self.scratch.0])
    }

    fn client_with_roots(&self, hooks: Hooks, roots: &[&Path]) -> TestLspClient {
        let mut client = TestLspClient::start_with_capabilities(
            &self.scratch.0,
            roots,
            hooks,
            ClientCapabilities {
                window: Some(WindowClientCapabilities {
                    work_done_progress: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        client.open(&self.lib_file, 1, LIB);
        // The opened provider exists before discovery. Wait for its exact graph
        // before requesting a location in the still-closed consumer.
        let _ = client.definition(&self.lib_file, Position::new(0, 7));
        assert_eq!(
            client.definition(&self.app_file, CALL).unwrap().uri,
            self.lib_file
        );
        client
    }

    fn check_finish(&self, client: &mut TestLspClient, token: ProgressToken) -> String {
        let done = client.wait_progress(|message| {
            message.token == token
                && matches!(
                    message.value,
                    ProgressParamsValue::WorkDone(WorkDoneProgress::End(_))
                )
        });
        let ProgressParamsValue::WorkDone(WorkDoneProgress::End(end)) = done.value else {
            panic!("end progress");
        };
        end.message.unwrap()
    }
}

pub(super) enum CheckRoot {}

impl RequestMethod for CheckRoot {
    type Params = TextDocumentIdentifier;
    type Result = Value;
    const METHOD: &'static str = "kagari/checkRoot";
}

#[test]
fn root_verdict_tracks_the_dependency_overlay_even_for_a_closed_consumer() {
    let ws = Workspace::new();
    let stale = RequestId::from(9001);
    let (gate, hold) = Gate::new("previous root captured");
    let mut client = ws.client(Hooks {
        request: Some(Arc::new({
            let stale = stale.clone();
            move |id, _| {
                if id == &stale {
                    hold();
                }
            }
        })),
        ..Hooks::default()
    });
    let root = TextDocumentIdentifier {
        uri: ws.app_file.clone(),
    };
    let broken = client.roundtrip::<CheckRoot>(root.clone()).unwrap();
    assert_eq!(broken["uri"], ws.app_file.as_str());
    assert_eq!(broken["errors"], 1);
    client.request_with_id::<CheckRoot>(stale.clone(), root.clone());
    gate.wait();
    client.change(
        &ws.lib_file,
        2,
        &LIB.replace("bool", "i32").replace("true", "43"),
    );
    assert_eq!(
        client.response(&stale).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    gate.release();
    let clean = client.roundtrip::<CheckRoot>(root).unwrap();
    assert_eq!(clean["errors"], 0);
    for key in ["revision", "generation"] {
        assert!(clean[key].as_u64().unwrap() > broken[key].as_u64().unwrap());
    }
}

fn app_return_error(update: &DiagnosticUpdate) -> bool {
    matches!(&update.context, ContextKey::Package(_, selection) if selection.family.name() == "app")
        && update
            .items
            .iter()
            .any(|item| item.code == Some(NumberOrString::String("E0229".into())))
}

fn begin(client: &mut TestLspClient, run: u64) -> ProgressToken {
    let expected = NumberOrString::String(format!("kagari-check-{run}"));
    let begin = client.wait_progress(|message| {
        message.token == expected
            && matches!(
                message.value,
                ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(_))
            )
    });
    let ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(begin_value)) = begin.value else {
        panic!("begin progress");
    };
    assert_eq!(begin_value.cancellable, Some(true));
    begin.token
}

#[test]
fn same_revision_save_preempts_check_without_blocking_hover() {
    let workspace = Workspace::new();
    let (first, hold_first) = Gate::new("first check at publication");
    let (second, hold_second) = Gate::new("second check at publication");
    let mut client = workspace.client(Hooks {
        publish_check: Some(Arc::new(move |update| {
            if app_return_error(update) {
                match update.run.0 {
                    1 => hold_first(),
                    2 => hold_second(),
                    _ => panic!("unexpected run: {:?}", update.run),
                }
            }
        })),
        ..Hooks::default()
    });

    client.save(&workspace.lib_file);
    let run1 = begin(&mut client, 1);
    first.wait();
    client.save(&workspace.lib_file);
    let run2 = begin(&mut client, 2);
    assert_ne!(run1, run2);
    assert_eq!(
        workspace.check_finish(&mut client, run1),
        "Workspace check cancelled"
    );

    let hover = client
        .roundtrip::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(workspace.app_file.clone()),
                CALL,
            ),
            work_done_progress_params: Default::default(),
        })
        .unwrap();
    assert!(hover.is_some());
    first.release();
    second.wait();
    second.release();
    assert_eq!(
        workspace.check_finish(&mut client, run2),
        "Workspace check complete"
    );

    let transcript = client.shutdown();
    let published: Vec<_> = transcript
        .into_iter()
        .filter(|publication| publication.uri == workspace.app_file)
        .collect();
    assert_eq!(published.len(), 1, "{published:?}");
    assert_eq!(published[0].version, None);
    assert_eq!(published[0].diagnostics.len(), 1);
    let diagnostic = &published[0].diagnostics[0];
    assert_eq!(
        diagnostic.code,
        Some(NumberOrString::String("E0229".into()))
    );
    assert!(
        diagnostic.message.contains("expected `i32`, found `bool`"),
        "{diagnostic:?}"
    );
    let Some([related]) = diagnostic.related_information.as_deref() else {
        panic!("closed consumer needs its return annotation: {diagnostic:?}");
    };
    assert_eq!(
        related.location,
        Location::new(
            workspace.app_file.clone(),
            Range::new(Position::new(0, 18), Position::new(0, 21)),
        )
    );
    assert_eq!(related.message, "return type `i32` established here");
}

#[test]
fn dependency_and_manifest_changes_invalidate_closed_consumer_checks() {
    let workspace = Workspace::new();
    let (late, hold_late) = Gate::new("old dependent check at publication");
    let other = Scratch::new();
    let independent = other.package("independent", &APP.replace("dep::value()", "true"));
    let independent_file = file_uri(&independent.join("root.kgr"));
    let mut client = workspace.client_with_roots(
        Hooks {
            publish_check: Some(Arc::new(move |update| {
                if update.run.0 == 1 && app_return_error(update) {
                    hold_late();
                }
            })),
            ..Hooks::default()
        },
        &[&workspace.scratch.0, &independent],
    );
    client.save(&workspace.lib_file);
    let old = begin(&mut client, 1);
    late.wait();

    let good = LIB.replace("bool", "i32").replace("true", "43");
    client.change(&workspace.lib_file, 2, &good);
    assert_eq!(
        client.definition(&workspace.app_file, CALL).unwrap().uri,
        workspace.lib_file
    );
    late.release();
    assert_eq!(
        workspace.check_finish(&mut client, old),
        "Workspace check superseded"
    );
    let independent_error = client.wait_publication(|publication| {
        publication.uri == independent_file && !publication.diagnostics.is_empty()
    });
    assert_eq!(
        independent_error.diagnostics[0].code,
        Some(NumberOrString::String("E0229".into()))
    );

    client.change(&workspace.lib_file, 3, LIB);
    client.save(&workspace.lib_file);
    let stored = begin(&mut client, 2);
    let errors = client.wait_publication(|publication| {
        publication.uri == workspace.app_file && !publication.diagnostics.is_empty()
    });
    assert_eq!(errors.diagnostics.len(), 1);
    workspace.check_finish(&mut client, stored);

    workspace.alias("changed");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: file_uri(&workspace.manifest),
            typ: FileChangeType::CHANGED,
        }],
    });
    let reload = begin(&mut client, 3);
    assert_eq!(
        workspace.check_finish(&mut client, reload),
        "Workspace check complete"
    );
    let transcript = client.shutdown();
    let consumer: Vec<_> = transcript
        .into_iter()
        .filter(|publication| publication.uri == workspace.app_file)
        .collect();
    assert_eq!(consumer.len(), 3, "{consumer:?}");
    assert_eq!(consumer[0], errors);
    assert!(consumer[1].diagnostics.is_empty());
    assert!(
        consumer[2]
            .diagnostics
            .iter()
            .any(|error| error.message.contains("dep"))
    );
    assert!(
        consumer
            .iter()
            .all(|publication| publication.version.is_none())
    );
}

#[cfg(unix)]
#[test]
fn verified_external_check_drops_dirty_input_and_publishes_exact_receipt() {
    let workspace = Workspace::new();
    let (late, hold_late) = Gate::new("verified external diagnostic at publication");
    let mut client = workspace.client(Hooks {
        publish_check: Some(Arc::new(move |update| {
            if update.run.0 == 1
                && update
                    .items
                    .iter()
                    .any(|item| item.message == "verified witness")
            {
                hold_late();
            }
        })),
        ..Hooks::default()
    });
    client.open(&workspace.app_file, 1, APP);
    let helper = current_exe().unwrap();
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"checkOnSave": {
            "mode": "external",
            "command": {
                "program": "/bin/sh",
                "args": ["-c", "\"$1\" --ignored --exact tests::protocol_checks::frozen_checker --nocapture | sed -n 's/^KAGARI_REPORT //p'", "frozen-check", helper.to_str().unwrap()],
                "verifiedInput": true
            }
        }}}),
    });
    client.save(&workspace.app_file);
    let old = begin(&mut client, 1);
    late.wait();
    let repaired = APP.replace("dep::value()", "45");
    client.change(&workspace.app_file, 2, &repaired);
    assert!(
        client
            .definition(&workspace.app_file, Position::new(1, 4))
            .is_none()
    );
    late.release();
    assert_eq!(
        workspace.check_finish(&mut client, old),
        "Workspace check superseded"
    );

    client.change(&workspace.app_file, 3, APP);
    client.save(&workspace.app_file);
    let new = begin(&mut client, 2);
    assert_eq!(
        workspace.check_finish(&mut client, new),
        "Workspace check complete"
    );
    let transcript = client.shutdown();
    let verified: Vec<_> = transcript
        .iter()
        .filter(|publication| {
            publication.uri == workspace.app_file
                && publication
                    .diagnostics
                    .iter()
                    .any(|item| item.source.as_deref() == Some("kagari-external-check"))
        })
        .collect();
    assert_eq!(verified.len(), 1, "{verified:?}");
    assert_eq!(verified[0].version, Some(3));
    let diagnostic = verified[0]
        .diagnostics
        .iter()
        .find(|item| item.source.as_deref() == Some("kagari-external-check"))
        .unwrap();
    assert_eq!(diagnostic.range.start, Position::new(1, 4));
    assert_eq!(diagnostic.range.end, Position::new(1, 16));
    assert_eq!(
        diagnostic.code,
        Some(NumberOrString::String("EXTERNAL_WITNESS".into()))
    );
}

#[cfg(unix)]
#[test]
#[ignore = "external process for the frozen-input protocol witness"]
fn frozen_checker() {
    let input: Value = from_reader(stdin()).expect("frozen context on stdin");
    let frozen = input["files"].as_object().expect("frozen source map");
    let mut files = Vec::new();
    let mut diagnostics = Vec::new();
    for (path, file) in frozen {
        let text = file["text"].as_str().expect("frozen source text");
        files.push(
            json!({"path": path, "digest": blake3::hash(text.as_bytes()).to_hex().to_string()}),
        );
        if path.ends_with("/app/root.kgr")
            && let Some(start) = text.find("dep::value()")
        {
            diagnostics.push(json!({
                "path": path,
                "byteStart": start,
                "byteEnd": start + "dep::value()".len(),
                "severity": "warning",
                "code": "EXTERNAL_WITNESS",
                "message": "verified witness"
            }));
        }
    }
    let report = json!({
        "protocol": input["protocol"],
        "bindings": input["bindings"],
        "files": files,
        "diagnostics": diagnostics,
    });
    println!("KAGARI_REPORT {report}");
}
