//! Exact workspace check admission through the real in-memory LSP loop.

mod discovery;

use super::harness::{Gate, Scratch, TestLspClient, definition_at, file_uri};
use crate::{diagnostics::DiagnosticUpdate, main_loop::Hooks, state::ContextKey};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    ClientCapabilities, DidChangeConfigurationParams, DidChangeWatchedFilesParams, FileChangeType,
    FileEvent, HoverParams, Location, NumberOrString, Position, ProgressParamsValue, ProgressToken,
    Range, TextDocumentIdentifier, TextDocumentPositionParams, Uri, WindowClientCapabilities,
    WorkDoneProgress, WorkDoneProgressCancelParams,
    notification::{DidChangeConfiguration, DidChangeWatchedFiles, WorkDoneProgressCancel},
    request::{GotoDefinition, HoverRequest, Request as RequestMethod},
};
use rstest::rstest;
use serde_json::{Value, json};
use std::{
    env::current_exe,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[cfg(unix)]
use serde_json::from_reader;
#[cfg(unix)]
use std::io::stdin;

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

    fn start(&self, hooks: Hooks, roots: &[&Path]) -> TestLspClient {
        TestLspClient::start_with_capabilities(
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
        )
    }

    fn client_with_roots(&self, hooks: Hooks, roots: &[&Path]) -> TestLspClient {
        let mut client = self.start(hooks, roots);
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

    changed(&client, &workspace.lib_file);
    client.save(&workspace.lib_file);
    let run1 = begin(&mut client, 1);
    first.wait();
    changed(&client, &workspace.lib_file);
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

fn changed(client: &TestLspClient, uri: &Uri) {
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent::new(uri.clone(), FileChangeType::CHANGED)],
    });
}

#[test]
fn failed_initial_dependency_recovers_without_touching_the_caller() {
    let ws = Workspace::new();
    // Independent folders, not two selections of the same parent workspace.
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    let app = ws.scratch.0.join("app");
    let lib = ws.scratch.0.join("lib");
    let manifest = lib.join("Kagari.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, "[package").unwrap();
    let mut client = TestLspClient::start(&ws.scratch.0, &[&app, &lib], Hooks::default());
    client.open(&ws.app_file, 1, APP);
    let caller = TextDocumentIdentifier::new(ws.app_file.clone());
    let error = client.roundtrip::<CheckRoot>(caller.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("Kagari.toml"), "{error:?}");
    fs::write(&manifest, original).unwrap();
    changed(&client, &file_uri(&manifest));
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_eq!(client.roundtrip::<CheckRoot>(caller).unwrap()["errors"], 1);
    client.shutdown();
}

#[rstest]
#[case::missing(true)]
#[case::read_successfully(false)]
fn raced_first_dependency_read_retries_once_without_adopting_a_request(#[case] missing: bool) {
    let ws = Workspace::new();
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    let manifest = ws.scratch.0.join("lib/Kagari.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    if missing {
        fs::remove_file(&manifest).unwrap();
    }
    let (initial, hold_initial) = Gate::new("initial scan before open");
    let (captured, hold_capture) = Gate::new("external dependency read");
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let mut client = TestLspClient::start(
        &ws.scratch.0,
        &[&ws.scratch.0.join("app")],
        Hooks {
            discover: Some(Arc::new(move |_, id| {
                count.fetch_add(1, Ordering::Relaxed);
                if id == 1 {
                    hold_initial();
                }
                Ok(())
            })),
            discovered: Some(Arc::new(move |_, id| {
                if id == 2 {
                    hold_capture();
                }
            })),
            ..Default::default()
        },
    );
    initial.wait();
    client.open(&ws.app_file, 1, APP);
    captured.wait();
    initial.release();
    let stale = client.request::<GotoDefinition>(definition_at(&ws.app_file, CALL));
    let replacement = ws.scratch.0.join("lib/new.kgr");
    fs::write(&replacement, LIB).unwrap();
    fs::write(&manifest, original.replace("root.kgr", "new.kgr")).unwrap();
    let spelling = if cfg!(windows) {
        ws.scratch.0.join("LIB/KAGARI.TOML")
    } else {
        manifest
    };
    changed(&client, &file_uri(&spelling));
    changed(&client, &file_uri(&spelling));
    client.fence();
    captured.release();
    assert_eq!(
        client.response(&stale).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        file_uri(&replacement)
    );
    client.shutdown();
    assert_eq!(attempts.load(Ordering::Relaxed), 3);
}

#[test]
fn only_latest_failed_dependency_and_its_lock_route_repairs() {
    let ws = Workspace::new();
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    let first = ws.scratch.0.join("lib/Kagari.toml");
    let second = ws.scratch.0.join("other");
    fs::create_dir(&second).unwrap();
    let manifest = second.join("Kagari.toml");
    let original = fs::read_to_string(&first).unwrap();
    fs::write(&first, "[package").unwrap();
    fs::write(&manifest, "[package").unwrap();
    fs::write(second.join("root.kgr"), LIB).unwrap();
    let mut client = TestLspClient::start(
        &ws.scratch.0,
        &[&ws.scratch.0.join("app")],
        Hooks::default(),
    );
    client.open(&ws.app_file, 1, APP);
    let caller = TextDocumentIdentifier::new(ws.app_file.clone());
    let failed = |client: &mut TestLspClient| {
        let error = client.roundtrip::<CheckRoot>(caller.clone()).unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        error.message
    };
    assert!(failed(&mut client).contains("lib"));
    fs::write(
        &ws.manifest,
        fs::read_to_string(&ws.manifest)
            .unwrap()
            .replace("../lib", "../other"),
    )
    .unwrap();
    changed(&client, &file_uri(&ws.manifest));
    let error = failed(&mut client);
    assert!(error.contains("other"), "{error}");
    fs::write(&manifest, original).unwrap();
    changed(&client, &file_uri(&first));
    assert_eq!(failed(&mut client), error);
    changed(&client, &file_uri(&second.join("Kagari.lock")));
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        file_uri(&second.join("root.kgr"))
    );
    client.shutdown();
}

#[test]
fn identical_save_echo_keeps_the_closed_consumer_error() {
    let ws = Workspace::new();
    let mut client = ws.client(Hooks::default());
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    changed(&client, &ws.lib_file);
    let caller = TextDocumentIdentifier::new(ws.app_file.clone());
    assert_eq!(client.roundtrip::<CheckRoot>(caller).unwrap()["errors"], 1);
    let updates: Vec<_> = client
        .shutdown()
        .into_iter()
        .filter(|p| p.uri == ws.app_file)
        .collect();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0].version, None);
    assert_eq!(
        updates[0].diagnostics[0].code,
        Some(NumberOrString::String("E0229".into()))
    );
}

#[test]
fn pending_save_compares_new_disk_bytes_and_coalesces_through_the_latest_event() {
    let ws = Workspace::new();
    let path = ws.scratch.0.join("lib/root.kgr");
    fs::write(&path, LIB.replace("bool", "i32").replace("true", "43")).unwrap();
    let (capture, hold_capture) = Gate::new("new disk base captured before commit");
    let (probe, hold_probe) = Gate::new("first post-event read");
    let probes = Arc::new(AtomicUsize::new(0));
    let count = probes.clone();
    let mut client = ws.client(Hooks {
        discovered: Some(Arc::new(move |_, id| {
            if id == 3 {
                hold_capture();
            }
        })),
        inspected: Some(Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            hold_probe();
        })),
        ..Default::default()
    });
    fs::write(&path, LIB).unwrap();
    client.save(&ws.lib_file);
    capture.wait();
    let run = begin(&mut client, 1);
    let spelling = if cfg!(windows) {
        file_uri(&ws.scratch.0.join("LIB/ROOT.kgr"))
    } else {
        ws.lib_file.clone()
    };
    changed(&client, &spelling);
    let queued = client.request::<CheckRoot>(TextDocumentIdentifier::new(ws.app_file.clone()));
    client.fence();
    capture.release();
    probe.wait();
    for _ in 0..3 {
        changed(&client, &spelling);
    }
    client.fence();
    probe.release();
    assert_eq!(client.response(&queued).unwrap()["errors"], 1);
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    assert_eq!(probes.load(Ordering::Relaxed), 2);
    assert!(client.publications(&ws.app_file).any(|p| {
        p.diagnostics
            .iter()
            .any(|d| d.code == Some(NumberOrString::String("E0229".into())))
    }));
    client.shutdown();
}

#[test]
fn late_same_size_change_supersedes_a_pending_save_after_an_equal_read() {
    let ws = Workspace::new();
    let (capture, hold_capture) = Gate::new("save captured");
    let (probe, hold_probe) = Gate::new("equal result before delivery");
    let mut client = ws.client(Hooks {
        discovered: Some(Arc::new(move |_, id| {
            if id == 3 {
                hold_capture();
            }
        })),
        inspected: Some(Arc::new(move |_, _| hold_probe())),
        ..Default::default()
    });
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    capture.wait();
    changed(&client, &ws.lib_file);
    let queued = client.request::<CheckRoot>(TextDocumentIdentifier::new(ws.app_file.clone()));
    client.fence();
    capture.release();
    probe.wait();
    let clean = LIB.replace("bool", "i32 ").replace("true", "  43");
    assert_eq!(clean.len(), LIB.len());
    fs::write(ws.scratch.0.join("lib/root.kgr"), clean).unwrap();
    changed(&client, &ws.lib_file);
    client.fence();
    probe.release();
    assert_eq!(
        client.response(&queued).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check superseded"
    );
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    client.close(&ws.lib_file);
    assert_eq!(
        client
            .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(ws.app_file.clone()))
            .unwrap()["errors"],
        0
    );
    assert!(
        !client
            .shutdown()
            .iter()
            .any(|p| p.uri == ws.app_file && !p.diagnostics.is_empty())
    );
}

#[test]
fn check_finishes_while_gated_and_only_its_outward_merge_waits() {
    let ws = Workspace::new();
    let scratch = Scratch::new();
    let other = scratch.package("other", LIB);
    let other_file = file_uri(&other.join("root.kgr"));
    let (check, hold_check) = Gate::new("closed consumer result");
    let (probe, hold_probe) = Gate::new("equal read before check finishes");
    let mut client = ws.client_with_roots(
        Hooks {
            publish_check: Some(Arc::new(move |update| {
                if app_return_error(update) {
                    hold_check();
                }
            })),
            inspected: Some(Arc::new(move |_, _| hold_probe())),
            ..Default::default()
        },
        &[&ws.scratch.0, &other],
    );
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    check.wait();
    changed(&client, &ws.lib_file);
    probe.wait();
    let queued = client.request::<GotoDefinition>(definition_at(&ws.app_file, CALL));
    check.release();
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    client.open(&other_file, 1, LIB);
    assert_eq!(
        client
            .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(other_file))
            .unwrap()["errors"],
        0
    );
    assert_eq!(client.publications(&ws.app_file).count(), 0);
    assert!(client.pending(&queued));
    probe.release();
    assert!(
        client
            .response(&queued)
            .unwrap()
            .to_string()
            .contains(ws.lib_file.as_str())
    );
    let updates: Vec<_> = client
        .shutdown()
        .into_iter()
        .filter(|p| p.uri == ws.app_file)
        .collect();
    assert_eq!(updates.len(), 1);
    assert_eq!(
        updates[0].diagnostics[0].code,
        Some(NumberOrString::String("E0229".into()))
    );
}

#[test]
fn dispatched_answer_waits_for_the_probe_but_releases_check_capacity() {
    let ws = Workspace::new();
    let scratch = Scratch::new();
    let other = scratch.package("other", LIB);
    let other_file = file_uri(&other.join("root.kgr"));
    let (worker, hold_worker) = Gate::new("root request admitted before echo");
    let (probe, hold_probe) = Gate::new("probe before reply");
    let queued = RequestId::from(9002);
    let target = queued.clone();
    let mut client = ws.client_with_roots(
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if id == &target {
                    hold_worker();
                }
            })),
            inspected: Some(Arc::new(move |_, _| hold_probe())),
            ..Default::default()
        },
        &[&ws.scratch.0, &other],
    );
    client.open(&other_file, 1, LIB);
    let other = TextDocumentIdentifier::new(other_file);
    assert_eq!(
        client.roundtrip::<CheckRoot>(other.clone()).unwrap()["errors"],
        0
    );
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    client.request_with_id::<CheckRoot>(
        queued.clone(),
        TextDocumentIdentifier::new(ws.app_file.clone()),
    );
    worker.wait();
    changed(&client, &ws.lib_file);
    probe.wait();
    worker.release();
    // One slot. The second root can only complete after Main received the
    // first reply followed by its worker-exit event.
    assert_eq!(client.roundtrip::<CheckRoot>(other).unwrap()["errors"], 0);
    assert!(client.pending(&queued));
    probe.release();
    assert_eq!(client.response(&queued).unwrap()["errors"], 1);
    client.shutdown();
}

#[test]
fn cancelled_check_and_late_probe_do_not_survive_close() {
    let ws = Workspace::new();
    let (check, hold_check) = Gate::new("check awaiting cancellation");
    let (probe, hold_probe) = Gate::new("probe awaiting close");
    let mut client = ws.client(Hooks {
        publish_check: Some(Arc::new(move |update| {
            if app_return_error(update) {
                hold_check();
            }
        })),
        inspected: Some(Arc::new(move |_, _| hold_probe())),
        ..Default::default()
    });
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    check.wait();
    changed(&client, &ws.lib_file);
    probe.wait();
    client.notify::<WorkDoneProgressCancel>(WorkDoneProgressCancelParams { token: run.clone() });
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check cancelled"
    );
    check.release();
    let queued = client.request::<GotoDefinition>(definition_at(&ws.app_file, CALL));
    client.close(&ws.lib_file);
    assert_eq!(
        client.response(&queued).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    probe.release();
    assert_eq!(
        client
            .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(ws.app_file.clone()))
            .unwrap()["errors"],
        1
    );
    assert!(!client.shutdown().iter().any(|p| p.uri == ws.app_file));
}

enum Invalidation {
    Replacement,
    Missing,
    Mixed,
}

#[rstest]
#[case::equal_bytes_new_entry(Invalidation::Replacement)]
#[case::missing_after_save(Invalidation::Missing)]
#[case::mixed_events(Invalidation::Mixed)]
fn unconfirmed_echo_invalidates_the_closed_error(#[case] reason: Invalidation) {
    let ws = Workspace::new();
    let path = ws.scratch.0.join("lib/root.kgr");
    let mut client = ws.client(Hooks::default());
    client.save(&ws.lib_file);
    let run = begin(&mut client, 1);
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    let event = |kind| FileEvent::new(ws.lib_file.clone(), kind);
    let mut changes = Vec::new();
    match reason {
        Invalidation::Replacement => {
            fs::rename(&path, path.with_extension("previous")).unwrap();
            fs::write(&path, LIB).unwrap();
        }
        Invalidation::Missing => fs::remove_file(path).unwrap(),
        Invalidation::Mixed => {
            changes.push(event(FileChangeType::DELETED));
            changes.push(event(FileChangeType::CREATED));
        }
    }
    changes.push(event(FileChangeType::CHANGED));
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams { changes });
    let clear = client.wait_publication(|p| p.uri == ws.app_file && p.diagnostics.is_empty());
    assert_eq!(clear.version, None);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_eq!(client.publications(&ws.app_file).count(), 2);
    client.shutdown();
}

enum RunCheck {}

impl RequestMethod for RunCheck {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "kagari/runCheck";
}

#[test]
fn echoes_do_not_start_checks_in_off_manual_or_external_modes() {
    let ws = Workspace::new();
    let mut client = ws.client(Hooks::default());
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"checkOnSave": {"mode": "off"}}}),
    });
    client.save(&ws.lib_file);
    changed(&client, &ws.lib_file);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    client.roundtrip::<RunCheck>(()).unwrap();
    let manual = begin(&mut client, 1);
    assert_eq!(
        ws.check_finish(&mut client, manual),
        "Workspace check complete"
    );
    changed(&client, &ws.lib_file);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_eq!(client.publications(&ws.app_file).count(), 1);
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"checkOnSave": {"mode": "external", "command": {
            "program": current_exe().unwrap(), "args": ["--help"]
        }}}}),
    });
    for expected in [2, 3] {
        client.save(&ws.lib_file);
        let run = begin(&mut client, expected);
        assert_eq!(
            ws.check_finish(&mut client, run),
            "Workspace check complete"
        );
        changed(&client, &ws.lib_file);
        assert_eq!(
            client.definition(&ws.app_file, CALL).unwrap().uri,
            ws.lib_file
        );
    }
    client.shutdown();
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
