//! Standalone publications exercised through the production main loop.
use super::harness::{Gate, Scratch, TestLspClient, definition_at, file_uri};
use crate::{handlers::REFRESH_DECLARATIONS, main_loop::Hooks, state::ContextKey};
use kagari_base::identity::ModuleIdentity;
use kagari_source::declaration_tree::profile;
use lsp_server::ErrorCode;
use lsp_types::{
    CompletionResponse, DidChangeWatchedFilesParams, DocumentFormattingParams, FileChangeType,
    FileEvent, Position, Uri, WorkspaceSymbolParams,
    notification::DidChangeWatchedFiles,
    request::{
        Completion, Formatting, GotoDefinition, HoverRequest, Request, SignatureHelpRequest,
        WorkspaceSymbolRequest,
    },
};
use serde_json::{from_value, json};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const APP: &str = include_str!("../../tests/fixtures/lsp/standalone-app.kgr");
const PLUGIN: &str = include_str!("../../tests/fixtures/lsp/standalone-plugin.kgr");
const CALL: Position = Position {
    line: 3,
    character: 5,
};

struct Refresh;

impl Request for Refresh {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = REFRESH_DECLARATIONS;
}

fn export(parent: &Path, ty: &str) -> Uri {
    let dir = parent.join(".kagari-host/declarations");
    let source = APP
        .replace("-> i32", &format!("-> {ty}"))
        .replace("value: i32", &format!("value: {ty}"));
    profile::publish(
        &dir,
        vec![(
            ModuleIdentity::new("app", Vec::<String>::new()).unwrap(),
            source,
        )],
        &[],
        None,
    )
    .unwrap();
    file_uri(&dir.join("app.kgr"))
}

fn notify(client: &TestLspClient, path: &Path, typ: FileChangeType) {
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: file_uri(path),
            typ,
        }],
    });
}

fn formatting(uri: &Uri) -> DocumentFormattingParams {
    from_value(json!({"textDocument":{"uri":uri},"options":{"tabSize":4,"insertSpaces":true}}))
        .unwrap()
}

fn signature(client: &mut TestLspClient, uri: &Uri) -> String {
    let help = client
        .roundtrip::<SignatureHelpRequest>(
            from_value(json!({"textDocument":{"uri":uri}, "position":{"line":3,"character":9}}))
                .unwrap(),
        )
        .unwrap()
        .unwrap();
    help.signatures[0].label.clone()
}

#[test]
fn conflicting_exports_and_invalid_refresh_are_local_with_and_without_folders() {
    for folder in [false, true] {
        let scratch = Scratch::new();
        let a = scratch.0.join("a");
        let b = scratch.0.join("b");
        let app_a = export(&a, "i32");
        let app_b = export(&b, "bool");
        let first = file_uri(&a.join("plugin.kgr"));
        let second = file_uri(&b.join("plugin.kgr"));
        let roots = folder
            .then_some(scratch.0.as_path())
            .into_iter()
            .collect::<Vec<_>>();
        let mut client = TestLspClient::start(&scratch.0, &roots, Hooks::default());
        client.open(&first, 7, PLUGIN);
        client.open(&second, 3, &PLUGIN.replace("i32", "bool"));
        let location = client.definition(&first, CALL).unwrap();
        assert_eq!(location.uri, app_a);
        assert_eq!(location.range.start, Position::new(4, 14));
        assert_eq!(client.definition(&second, CALL).unwrap().uri, app_b);
        for (uri, app) in [(&first, &app_a), (&second, &app_b)] {
            let field = client.definition(uri, Position::new(7, 12)).unwrap();
            assert_eq!(field.uri, *app);
            assert_eq!(field.range.start, Position::new(1, 12));
        }
        assert_eq!(signature(&mut client, &first), "fn read(index: i32) -> i32");
        assert_eq!(
            signature(&mut client, &second),
            "fn read(index: i32) -> bool"
        );
        let hover = client
            .roundtrip::<HoverRequest>(
                from_value(json!({"textDocument":{"uri":first},"position":CALL})).unwrap(),
            )
            .unwrap()
            .unwrap();
        assert!(
            json!(hover.contents)
                .to_string()
                .contains("read(index: i32) -> i32")
        );
        let completion = client
            .roundtrip::<Completion>(
                from_value(
                    json!({"textDocument":{"uri":first},"position":{"line":0,"character":11}}),
                )
                .unwrap(),
            )
            .unwrap()
            .unwrap();
        let CompletionResponse::List(list) = completion else {
            panic!("expected completion list")
        };
        assert!(list.items.iter().any(|i| i.label == "read"));
        let settings = a.join(".kagari-host/std-profile.toml");
        fs::write(&settings, "modules = [").unwrap();
        notify(&client, &settings, FileChangeType::CHANGED);
        let failure = client
            .roundtrip::<GotoDefinition>(definition_at(&first, CALL))
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::RequestFailed as i32);
        let diagnostic = client.wait_diagnostics(&first, 7);
        assert!(
            diagnostic
                .diagnostics
                .iter()
                .any(|d| d.source.as_deref() == Some("kagari-host")
                    && d.message.contains("std-profile.toml")),
            "{diagnostic:?}"
        );
        assert_eq!(client.definition(&second, CALL).unwrap().uri, app_b);
        assert!(client.roundtrip::<Formatting>(formatting(&first)).is_ok());
        fs::remove_file(&settings).unwrap();
        notify(&client, &settings, FileChangeType::DELETED);
        assert!(
            client
                .roundtrip::<GotoDefinition>(definition_at(&first, CALL))
                .is_err()
        );
        export(&a, "i32");
        client.roundtrip::<Refresh>(()).unwrap();
        assert_eq!(client.definition(&first, CALL), Some(location));
        assert!(
            client
                .publications(&first)
                .last()
                .unwrap()
                .diagnostics
                .is_empty()
        );
        client.open(&app_a, 1, "bad");
        client.change(&app_a, 2, "still bad");
        assert!(
            client
                .roundtrip::<Formatting>(formatting(&app_a))
                .unwrap()
                .is_none()
        );
        assert_eq!(signature(&mut client, &first), "fn read(index: i32) -> i32");
        client.close(&app_a);
        client.shutdown();
    }
}

#[test]
fn rootless_watches_cover_missing_nearer_and_manifest_boundaries() {
    let scratch = Scratch::new();
    let plugins = scratch.0.join("plugins");
    fs::create_dir(&plugins).unwrap();
    let uri = file_uri(&plugins.join("draft.kgr"));
    let caps = from_value(json!({"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true,"relativePatternSupport":true}}})).unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[], Hooks::default(), caps);
    client.open(&uri, 4, PLUGIN);
    client.wait_registration(r#""pattern":"plugins""#, 1);
    client.wait_registration(".kagari-host/declarations/**/*", 1);
    client.wait_registration(".kagari-host/std-profile.toml", 1);
    client.wait_registration("Kagari.toml", 1);
    client.fence();
    assert!(client.definition(&uri, CALL).is_none());
    let outer = export(&scratch.0, "i32");
    notify(
        &client,
        &scratch.0.join(".kagari-host"),
        FileChangeType::CREATED,
    );
    client.wait_registration("Kagari.toml", 2);
    client.fence();
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, outer);
    let host = plugins.join(".kagari-host");
    fs::create_dir(&host).unwrap();
    notify(&client, &host, FileChangeType::CREATED);
    client.wait_registration("Kagari.toml", 3);
    client.fence();
    let error = client
        .roundtrip::<GotoDefinition>(definition_at(&uri, CALL))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("std-profile.toml"), "{error:?}");
    let nearer = export(&plugins, "bool");
    let repaired = if cfg!(windows) {
        plugins.join(".KAGARI-HOST/STD-PROFILE.TOML")
    } else {
        host.join("std-profile.toml")
    };
    notify(&client, &repaired, FileChangeType::CREATED);
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, nearer);
    fs::remove_dir_all(&host).unwrap();
    notify(&client, &host, FileChangeType::DELETED);
    client.wait_registration("Kagari.toml", 4);
    client.fence();
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, outer);
    let manifest = plugins.join("Kagari.toml");
    fs::write(&manifest, "[package").unwrap();
    notify(&client, &manifest, FileChangeType::CREATED);
    client.wait_registration("Kagari.toml", 5);
    client.fence();
    assert!(client.definition(&uri, CALL).is_none());
    fs::remove_file(&manifest).unwrap();
    notify(&client, &manifest, FileChangeType::DELETED);
    client.wait_registration("Kagari.toml", 6);
    client.fence();
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, outer);
    client.shutdown();
}

#[test]
fn rootless_refresh_cannot_adopt_a_stale_request_or_restore_an_old_overlay() {
    let scratch = Scratch::new();
    let app = export(&scratch.0, "i32");
    let path = scratch.0.join("draft.kgr");
    fs::write(&path, "").unwrap();
    let file = file_uri(&path);
    let (captured, hold) = Gate::new("standalone capture");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[],
        Hooks {
            discovered: Some(Arc::new(move |_, id| {
                if id == 2 {
                    hold();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, PLUGIN);
    assert_eq!(client.definition(&file, CALL).unwrap().uri, app);
    let refresh = client.request::<Refresh>(());
    captured.wait();
    let old = client.request::<GotoDefinition>(definition_at(&file, CALL));
    client.fence();
    export(&scratch.0, "bool");
    client.change(&file, 2, &PLUGIN.replace("i32", "bool"));
    notify(
        &client,
        &scratch.0.join(".kagari-host/declarations/app.kgr"),
        FileChangeType::CHANGED,
    );
    client.fence();
    captured.release();
    for id in [refresh, old] {
        assert_eq!(
            client.response(&id).unwrap_err().code,
            ErrorCode::ContentModified as i32
        );
    }
    assert_eq!(signature(&mut client, &file), "fn read(index: i32) -> bool");
    assert_eq!(client.definition(&file, CALL).unwrap().uri, app);
    client.shutdown();
}

#[test]
fn rootless_empty_std_and_stale_digest_do_not_fall_back() {
    const COLLECTIONS: &str = include_str!("../../tests/fixtures/collection-targets.kgr");
    let scratch = Scratch::new();
    let path = scratch.0.join("plugin.kgr");
    let uri = file_uri(&path);
    let exported = export(&scratch.0, "i32");
    let mut client = TestLspClient::start(&scratch.0, &[], Hooks::default());
    client.open(&uri, 1, COLLECTIONS);
    let vec = Position::new(0, 23);
    assert!(client.definition(&uri, vec).is_none());
    let diagnostics = client.wait_diagnostics(&uri, 1);
    assert!(
        diagnostics
            .diagnostics
            .iter()
            .any(|d| d.range.start.line == 0),
        "{diagnostics:?}"
    );
    let other = "untitled:other.kgr".parse().unwrap();
    client.open(&other, 1, COLLECTIONS);
    let target = client.definition(&other, vec).unwrap();
    assert_ne!(target.uri, exported);
    client.change(&uri, 2, PLUGIN);
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, exported);
    let source = scratch.0.join(".kagari-host/declarations/app.kgr");
    fs::write(&source, APP.replace("i32", "bool")).unwrap();
    notify(&client, &source, FileChangeType::CHANGED);
    let error = client
        .roundtrip::<GotoDefinition>(definition_at(&uri, CALL))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    let diagnostic = client.wait_diagnostics(&uri, 2);
    assert!(
        diagnostic
            .diagnostics
            .iter()
            .any(|d| d.message.contains("do not match the SDK profile")),
        "{diagnostic:?}"
    );
    assert_eq!(client.definition(&other, vec), Some(target));
    export(&scratch.0, "i32");
    notify(&client, &source, FileChangeType::CHANGED);
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, exported);
    client.shutdown();
}

#[test]
fn profile_only_refresh_rejects_late_diagnostics_at_the_same_document_version() {
    let scratch = Scratch::new();
    let uri = file_uri(&scratch.0.join("plugin.kgr"));
    let profile = scratch.0.join(".kagari-host/std-profile.toml");
    export(&scratch.0, "bool");
    let (computed, hold) = Gate::new("old provider diagnostics ready");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[],
        Hooks {
            publish_diagnostics: Some(Arc::new(move |update| {
                if update.items.iter().any(|d| d.message.contains("bool")) {
                    hold();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&uri, 5, PLUGIN);
    computed.wait();
    fs::write(&profile, vec![b' '; 1024 * 1024 + 1]).unwrap();
    let error = client.roundtrip::<Refresh>(()).unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("1 MiB"), "{error:?}");
    computed.release();
    let current = client.wait_diagnostics(&uri, 5);
    assert!(
        current
            .diagnostics
            .iter()
            .any(|d| d.source.as_deref() == Some("kagari-host") && d.message.contains("1 MiB")),
        "{current:?}"
    );
    fs::remove_file(profile).unwrap();
    let app = export(&scratch.0, "i32");
    client.roundtrip::<Refresh>(()).unwrap();
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, app);
    let transcript = client.shutdown();
    assert!(
        transcript
            .iter()
            .filter(|p| p.uri == uri)
            .flat_map(|p| &p.diagnostics)
            .all(|d| !d.message.contains("bool")),
        "{transcript:?}"
    );
}

fn settled(client: &mut TestLspClient) {
    client
        .roundtrip::<WorkspaceSymbolRequest>(WorkspaceSymbolParams::default())
        .unwrap();
}

#[test]
fn directory_only_rename_reselects_the_publication_without_editing_the_buffer() {
    for folder in [false, true] {
        let scratch = Scratch::new();
        let plugins = scratch.0.join("plugins");
        let moved = scratch.0.join("moved");
        let outer = export(&scratch.0, "i32");
        let inner = export(&plugins.join("nested"), "bool");
        let uri = file_uri(&plugins.join("nested/draft.kgr"));
        let folders: Vec<_> = folder.then_some(scratch.0.as_path()).into_iter().collect();
        let mut client = TestLspClient::start(&scratch.0, &folders, Hooks::default());
        client.open(&uri, 1, PLUGIN);
        assert_eq!(client.definition(&uri, CALL).unwrap().uri, inner);
        fs::rename(&plugins, &moved).unwrap();
        notify(&client, &plugins, FileChangeType::DELETED);
        assert_eq!(client.definition(&uri, CALL).unwrap().uri, outer);
        fs::rename(&moved, &plugins).unwrap();
        notify(&client, &plugins, FileChangeType::CREATED);
        assert_eq!(client.definition(&uri, CALL).unwrap().uri, inner);
        client.shutdown();
    }
}

#[test]
fn external_manifest_export_keeps_provider_imports_without_a_rootless_scan() {
    const LEFT: &str = include_str!("../../tests/fixtures/host-item-updated.kgr");
    const RIGHT: &str = include_str!("../../tests/fixtures/host-item.kgr");
    let scratch = Scratch::new();
    let project = scratch.package("plugin", "");
    let exports = scratch.0.join("exports");
    fs::write(
        project.join("Kagari.toml"),
        "declarations_dir = '../exports'\n[package]\nname = 'plugin'\nversion = '1.0.0'\nroot = 'root.kgr'\n[declaration_imports.left]\nright = 'right'\n",
    )
    .unwrap();
    let owner = |name: &str| ModuleIdentity::new(name, Vec::<String>::new()).unwrap();
    profile::publish(
        &exports,
        vec![(owner("left"), LEFT.into()), (owner("right"), RIGHT.into())],
        &[],
        None,
    )
    .unwrap();
    let left = file_uri(&exports.join("left.kgr"));
    let right = file_uri(&exports.join("right.kgr"));
    let extra_scan = Arc::new(AtomicBool::default());
    let observed = extra_scan.clone();
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&project],
        Hooks {
            discover: Some(Arc::new(move |path, _| {
                if path == exports {
                    observed.store(true, Ordering::Relaxed);
                }
                Ok(())
            })),
            ..Hooks::default()
        },
    );
    settled(&mut client);
    client.open(&left, 1, LEFT);
    let item = Position::new(3, 32);
    assert_eq!(client.definition(&left, item).unwrap().uri, right);
    client.roundtrip::<Refresh>(()).unwrap();
    assert_eq!(client.definition(&left, item).unwrap().uri, right);
    client.shutdown();
    assert!(!extra_scan.load(Ordering::Relaxed));
}

#[test]
fn manifest_overlay_at_standalone_spelling_survives_discovery_and_close_restores_disk() {
    let scratch = Scratch::new();
    let app = export(&scratch.0, "i32");
    let path = scratch.0.join("plugin.kgr");
    fs::write(&path, PLUGIN).unwrap();
    fs::write(scratch.0.join("Kagari.toml"), "declarations_dir = '.kagari-host/declarations'\n[package]\nname = 'plugin'\nversion = '1.0.0'\nroot = 'plugin.kgr'\n[dependencies]\napp = { host = 'app' }\n").unwrap();
    let uri = file_uri(&path);
    let (started, hold) = Gate::new("manifest not acquired");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&scratch.0],
        Hooks {
            discover: Some(Arc::new(move |_, id| {
                if id == 1 {
                    hold();
                }
                Ok(())
            })),
            ..Hooks::default()
        },
    );
    started.wait();
    client.open(&app, 1, &APP.replace("-> i32", "-> bool"));
    client.open(&uri, 1, PLUGIN);
    client.fence();
    started.release();
    assert_eq!(signature(&mut client, &uri), "fn read(index: i32) -> bool");
    client.change(&app, 2, &APP.replace("-> i32", "->i64"));
    client.roundtrip::<Refresh>(()).unwrap();
    assert_eq!(signature(&mut client, &uri), "fn read(index: i32) -> i64");
    assert!(
        !client
            .roundtrip::<Formatting>(formatting(&app))
            .unwrap()
            .unwrap()
            .is_empty()
    );
    client.close(&app);
    assert_eq!(signature(&mut client, &uri), "fn read(index: i32) -> i32");
    client.shutdown();
}

#[test]
fn generated_tab_alone_retains_the_repair_route_after_disk_removal() {
    for folder in [false, true] {
        let scratch = Scratch::new();
        let app = export(&scratch.0, "i32");
        let uri = file_uri(&scratch.0.join("plugin.kgr"));
        let folders: Vec<_> = folder.then_some(scratch.0.as_path()).into_iter().collect();
        let mut client = TestLspClient::start(&scratch.0, &folders, Hooks::default());
        client.open(&uri, 1, PLUGIN);
        assert_eq!(client.definition(&uri, CALL).unwrap().uri, app);
        client.close(&uri);
        settled(&mut client);
        client.open(&app, 2, "not authoritative");
        settled(&mut client);
        let host = scratch.0.join(".kagari-host");
        fs::remove_dir_all(host.join("declarations")).unwrap();
        let failure = client.roundtrip::<Refresh>(()).unwrap_err();
        assert_eq!(failure.code, ErrorCode::RequestFailed as i32);
        assert!(
            failure.message.contains("declaration directory")
                && failure.message.contains("does not exist"),
            "{failure:?}"
        );
        fs::remove_dir_all(&host).unwrap();
        notify(&client, &host, FileChangeType::DELETED);
        settled(&mut client);
        client.roundtrip::<Refresh>(()).unwrap();
        let hover = || {
            from_value(json!({"textDocument":{"uri":app},"position":{"line":4,"character":15}}))
                .unwrap()
        };
        assert!(client.roundtrip::<HoverRequest>(hover()).unwrap().is_none());
        export(&scratch.0, "bool");
        notify(&client, &host, FileChangeType::CREATED);
        settled(&mut client);
        let restored = client.roundtrip::<HoverRequest>(hover()).unwrap().unwrap();
        assert!(
            json!(restored.contents)
                .to_string()
                .contains("read(index: i32) -> bool")
        );
        client.close(&app);
        client.shutdown();
    }
}

#[test]
fn provisional_external_overlay_never_publishes_a_loose_context() {
    for broken_publication in [false, true] {
        check_provisional_binding(broken_publication);
    }
}

fn check_provisional_binding(broken_publication: bool) {
    let scratch = Scratch::new();
    let app = scratch.package(
        "caller",
        include_str!("../../tests/fixtures/lsp/refactor/answer-client.kgr"),
    );
    let manifest = app.join("Kagari.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap() + "[dependencies]\nlib = { path = '../lib' }\n",
    )
    .unwrap();
    let lib = scratch.package("lib", "");
    fs::write(
        lib.join("Kagari.toml"),
        "[package]\nname = 'lib'\nversion = '1.0.0'\nroot = 'src/root.kgr'\n",
    )
    .unwrap();
    fs::create_dir(lib.join("src")).unwrap();
    if broken_publication {
        fs::create_dir(lib.join("src/.kagari-host")).unwrap();
    }
    let loose_build = Arc::new(AtomicBool::default());
    let observed = loose_build.clone();
    let source = include_str!("../../tests/fixtures/lsp/refactor/answer-overlay.kgr");
    let disk = lib.join("src/root.kgr");
    fs::write(&disk, source).unwrap();
    let external = file_uri(&disk);
    let (started, hold) = Gate::new("package capture not yet bound");
    let blocked = app.clone();
    let caps = from_value(json!({"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true,"relativePatternSupport":true}}})).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&app],
        Hooks {
            build: Some(Arc::new(move |key, _| {
                if matches!(key, ContextKey::RootLoose(_) | ContextKey::Standalone(..)) {
                    observed.store(true, Ordering::Relaxed);
                }
            })),
            discover: Some(Arc::new(move |path, _| {
                if path == blocked {
                    hold();
                }
                Ok(())
            })),
            ..Hooks::default()
        },
        caps,
    );
    started.wait();
    client.open(&external, 1, source);
    client.wait_registration(".kagari-host/std-profile.toml", 1);
    client.fence();
    started.release();
    assert!(
        client
            .messages
            .iter()
            .all(|msg| !msg.message.contains("std-profile.toml")),
        "{:?}",
        client.messages
    );
    let caller = file_uri(&app.join("root.kgr"));
    client.wait_registration("\"pattern\":\"target\"", 1);
    client.fence();
    settled(&mut client);
    assert_eq!(
        client
            .definition(&caller, Position::new(1, 11))
            .unwrap()
            .uri,
        external
    );
    assert!(client.shutdown().iter().all(|p| {
        p.diagnostics
            .iter()
            .all(|d| d.source.as_deref() != Some("kagari-host"))
    }));
    assert!(!loose_build.load(Ordering::Relaxed));
}

#[cfg(any(unix, windows))]
#[test]
fn rejected_source_ancestor_is_watched_at_its_safe_parent_until_repaired() {
    let scratch = Scratch::new();
    let outside = scratch.0.join("outside");
    export(&outside, "bool");
    let link = scratch.0.join("redirect");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J", "redirect", "outside"])
            .current_dir(&scratch.0)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let uri = file_uri(&link.join("plugin.kgr"));
    let caps = from_value(json!({"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true,"relativePatternSupport":true}}})).unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[], Hooks::default(), caps);
    client.open(&uri, 1, PLUGIN);
    client.wait_registration("\"pattern\":\"redirect\"", 1);
    // Let the acknowledgement's rescan finish before removing the link;
    // repair must arrive through the registered entry, not a racing probe.
    settled(&mut client);
    let error = client.wait_diagnostics(&uri, 1);
    assert!(
        error
            .diagnostics
            .iter()
            .any(|d| d.message.contains("links and reparse points")),
        "{error:?}"
    );
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    let app = export(&link, "i32");
    notify(&client, &link, FileChangeType::CREATED);
    client.wait_registration(".kagari-host/std-profile.toml", 1);
    client.fence();
    assert_eq!(client.definition(&uri, CALL).unwrap().uri, app);
    client.shutdown();
}
