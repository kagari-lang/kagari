//! Notification routes not known at the time a check or query was admitted.

use super::*;
use lsp_types::{WorkspaceSymbolParams, request::WorkspaceSymbolRequest};
#[cfg(windows)]
use std::process::Command;

fn created(client: &TestLspClient, path: &Path) {
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent::new(file_uri(path), FileChangeType::CREATED)],
    });
}

fn symbols() -> WorkspaceSymbolParams {
    WorkspaceSymbolParams {
        query: "lib::value".into(),
        ..Default::default()
    }
}

#[rstest]
#[case::after_failure(false)]
#[case::during_capture(true)]
fn new_glob_member_repairs_an_external_parent_workspace(#[case] raced: bool) {
    let scratch = Scratch::new();
    let app = scratch.package("app", LIB);
    let caller = TextDocumentIdentifier::new(file_uri(&app.join("root.kgr")));
    fs::write(
        scratch.0.join("Kagari.toml"),
        "[workspace]\nmembers = ['app', 'plugins/*']\ndefault-members = ['plugins/extra']\n",
    )
    .unwrap();
    let (initial, hold_initial) = Gate::new("first parent scan");
    let (capture, hold_capture) = Gate::new("empty glob observed");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&app],
        Hooks {
            discover: Some(Arc::new(move |_, id| {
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
    client.open(&caller.uri, 1, LIB);
    capture.wait();
    initial.release();
    let pending = client.request::<CheckRoot>(caller.clone());
    let mut capture = Some(capture);
    if !raced {
        capture.take().unwrap().release();
        let error = client.response(&pending).unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("default member"), "{error:?}");
    }
    let extra = scratch.0.join("plugins/extra");
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("root.kgr"), LIB).unwrap();
    let manifest = extra.join("Kagari.toml");
    fs::write(
        &manifest,
        "[package]\nname = 'extra'\nversion = '1.0.0'\nroot = 'root.kgr'\n",
    )
    .unwrap();
    created(&client, &manifest);
    if let Some(capture) = capture {
        client.fence();
        capture.release();
        assert_eq!(
            client.response(&pending).unwrap_err().code,
            ErrorCode::ContentModified as i32
        );
    }
    assert_eq!(client.roundtrip::<CheckRoot>(caller).unwrap()["errors"], 0);
    client.shutdown();
}

#[cfg(any(windows, unix))]
#[test]
fn approved_manifest_alias_repairs_without_rebinding_the_source() {
    let ws = Workspace::new();
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    let logical = ws.scratch.0.join("lib");
    let physical = ws.scratch.0.join("physical");
    fs::rename(&logical, &physical).unwrap();
    #[cfg(windows)]
    {
        let junction = Command::new("cmd")
            .current_dir(&ws.scratch.0)
            .args(["/C", "mklink", "/J", "lib", "physical"])
            .output()
            .unwrap();
        assert!(junction.status.success(), "{junction:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&physical, &logical).unwrap();
    let manifest = physical.join("Kagari.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, "[package").unwrap();
    let mut client = ws.start(Hooks::default(), &[&ws.scratch.0.join("app")]);
    client.open(&ws.app_file, 1, APP);
    let caller = TextDocumentIdentifier::new(ws.app_file.clone());
    let error = client.roundtrip::<CheckRoot>(caller.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("physical"), "{error:?}");
    fs::write(&manifest, original).unwrap();
    changed(&client, &file_uri(&manifest));
    assert_eq!(client.roundtrip::<CheckRoot>(caller).unwrap()["errors"], 1);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    client.shutdown();
}

#[rstest]
#[case::pending(false)]
#[case::cancelled(true)]
fn raced_lock_replaces_only_an_undispatched_check_not_its_queries(#[case] cancelled: bool) {
    let ws = Workspace::new();
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    fs::write(&ws.manifest, &ws.base_manifest).unwrap();
    let independent = Scratch::new();
    let other = independent.package("other", LIB);
    let (capture, hold) = Gate::new("new dependency acquired");
    let other_scans = Arc::new(AtomicUsize::default());
    let scans = other_scans.clone();
    let sibling = other.clone();
    let mut client = ws.start(
        Hooks {
            discovered: Some(Arc::new(move |path, id| {
                if path == sibling {
                    scans.fetch_add(1, Ordering::Relaxed);
                } else if id == 2 {
                    hold();
                }
            })),
            ..Default::default()
        },
        &[&ws.scratch.0.join("app"), &other],
    );
    client
        .roundtrip::<WorkspaceSymbolRequest>(symbols())
        .unwrap();
    ws.alias("dep");
    changed(&client, &file_uri(&ws.manifest));
    let run = begin(&mut client, 1);
    capture.wait();
    let query = client.request::<WorkspaceSymbolRequest>(symbols());
    let check = client.request::<CheckRoot>(TextDocumentIdentifier::new(ws.app_file.clone()));
    let lock = ws.scratch.0.join("lib/Kagari.lock");
    fs::write(&lock, "").unwrap();
    created(&client, &lock);
    if cancelled {
        client
            .notify::<WorkDoneProgressCancel>(WorkDoneProgressCancelParams { token: run.clone() });
    }
    client.fence();
    capture.release();
    assert_eq!(
        client.response(&check).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    let reply = client.response(&query);
    let end = ws.check_finish(&mut client, run);
    assert_eq!(reply.unwrap_err().code, ErrorCode::ContentModified as i32);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_eq!(other_scans.load(Ordering::Relaxed), 1);
    if cancelled {
        assert_eq!(end, "Workspace check cancelled");
        assert_eq!(client.publications(&ws.app_file).count(), 0);
    } else {
        assert_eq!(end, "Workspace check complete");
        assert_closed_error(&client, &ws.app_file);
    }
    client.shutdown();
}

fn assert_closed_error(client: &TestLspClient, uri: &Uri) {
    let last = client
        .publications(uri)
        .last()
        .expect("closed caller diagnostic");
    assert_eq!(last.version, None);
    assert!(
        last.diagnostics
            .iter()
            .any(|item| item.code == Some(NumberOrString::String("E0229".into()))),
        "{last:?}"
    );
}

#[test]
fn loose_overlay_edit_and_save_reobserve_the_other_saved_input() {
    let ws = Workspace::new();
    let path = ws.scratch.0.join("extra.kgr");
    let loose = file_uri(&path);
    let mut client = ws.client(Hooks::default());
    client.open(&loose, 1, "");
    client.save(&ws.lib_file);
    let first = begin(&mut client, 1);
    assert_eq!(
        ws.check_finish(&mut client, first),
        "Workspace check complete"
    );
    assert_closed_error(&client, &ws.app_file);
    client.change(&loose, 2, LIB);
    fs::write(path, LIB).unwrap();
    client.save(&loose);
    let second = begin(&mut client, 2);
    assert_eq!(
        ws.check_finish(&mut client, second),
        "Workspace check complete"
    );
    assert_closed_error(&client, &ws.app_file);
    let count = client.publications(&ws.app_file).count();
    changed(&client, &ws.lib_file);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_closed_error(&client, &ws.app_file);
    assert_eq!(client.publications(&ws.app_file).count(), count);
    client.shutdown();
}

#[rstest]
#[case::watcher_first(Some(true))]
#[case::save_first(Some(false))]
#[case::save_only(None)]
fn provisional_external_save_gets_a_fresh_capture(#[case] watcher_first: Option<bool>) {
    let ws = Workspace::new();
    fs::remove_file(ws.scratch.0.join("Kagari.toml")).unwrap();
    let (initial, hold_initial) = Gate::new("external dependency not yet routed");
    let (retry, hold_retry) = Gate::new("open overlay acquired before save");
    let mut client = ws.start(
        Hooks {
            discovered: Some(Arc::new(move |_, id| match id {
                1 => hold_initial(),
                2 => hold_retry(),
                _ => {}
            })),
            ..Default::default()
        },
        &[&ws.scratch.0.join("app")],
    );
    initial.wait();
    client.open(&ws.lib_file, 1, LIB);
    client.fence();
    initial.release();
    retry.wait();
    if watcher_first == Some(true) {
        changed(&client, &ws.lib_file);
    }
    client.save(&ws.lib_file);
    if watcher_first == Some(false) {
        changed(&client, &ws.lib_file);
    }
    let run = begin(&mut client, 1);
    client.fence();
    retry.release();
    assert_eq!(
        ws.check_finish(&mut client, run),
        "Workspace check complete"
    );
    assert_closed_error(&client, &ws.app_file);
    changed(&client, &ws.lib_file);
    assert_eq!(
        client.definition(&ws.app_file, CALL).unwrap().uri,
        ws.lib_file
    );
    assert_eq!(client.publications(&ws.app_file).count(), 1);
    client.shutdown();
}
