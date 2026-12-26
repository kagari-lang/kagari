//! Real case-insensitive filesystem controls through the production server loop.

use super::{
    publication::{capabilities, edits, ready},
    *,
};
use crate::{
    main_loop::Hooks,
    tests::{
        harness::{Gate, folder},
        protocol_checks::CheckRoot,
    },
};
use kagari_hir::host_declarations::Evidence;
use kagari_source::declaration_tree::load;
use lsp_server::ErrorCode;
use lsp_types::{
    DidChangeWorkspaceFoldersParams, HoverContents, HoverParams, WorkspaceFoldersChangeEvent,
    notification::DidChangeWorkspaceFolders, request::HoverRequest,
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const DISK: &str = include_str!("../../../tests/fixtures/lsp/refactor/answer.kgr");
const OVERLAY: &str = include_str!("../../../tests/fixtures/lsp/refactor/answer-overlay.kgr");
const CALLER: &str = include_str!("../../../tests/fixtures/lsp/refactor/answer-client.kgr");

fn consumer(scratch: &Scratch, name: &str) -> PathBuf {
    let app = scratch.package(name, CALLER);
    let manifest = app.join("Kagari.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap() + "[dependencies]\nlib = { path = '../lib' }\n",
    )
    .unwrap();
    app
}

fn changed(client: &TestLspClient, path: &Path) {
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent::new(file_uri(path), FileChangeType::CHANGED)],
    });
}

fn check(client: &mut TestLspClient, uri: &Uri, errors: u32) {
    let result = client
        .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(uri.clone()))
        .unwrap();
    assert_eq!(result["errors"], errors, "{result}");
}

#[test]
fn external_alias_drives_shared_owners_hover_checks_and_edits_without_typing_io() {
    let scratch = Scratch::new();
    let lib = scratch.package("lib", DISK);
    let actual = lib.join("Root.kgr");
    fs::rename(lib.join("root.kgr"), &actual).unwrap();
    assert_eq!(
        actual.canonicalize().unwrap(),
        lib.join("root.kgr").canonicalize().unwrap()
    );
    let opened = file_uri(&actual);
    let opened: Uri = opened
        .as_str()
        .replace("Root.kgr", "R%6Fot.kgr")
        .parse()
        .unwrap();
    let a = consumer(&scratch, "app");
    let b = consumer(&scratch, "other");
    let (rebound, hold_rebound) = Gate::new("both replacement discoveries started");
    let replacement_start = Arc::new(AtomicUsize::new(usize::MAX));
    let replacement_scan = replacement_start.clone();
    let scans = Arc::new(AtomicUsize::default());
    let counter = scans.clone();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&a, &b],
        Hooks {
            discover: Some(Arc::new(move |_, _| {
                if counter.fetch_add(1, Ordering::Relaxed)
                    == replacement_scan.load(Ordering::Acquire)
                {
                    hold_rebound();
                }
                Ok(())
            })),
            ..Default::default()
        },
        capabilities(true),
    );
    ready(&mut client);
    let app = file_uri(&a.join("root.kgr"));
    let other = file_uri(&b.join("root.kgr"));
    check(&mut client, &app, 1);
    client.open(&opened, 7, OVERLAY);
    ready(&mut client);
    for uri in [&app, &other] {
        check(&mut client, uri, 0);
        let call = text_position(uri, CALLER, "answer");
        let target = client.definition(uri, call.position).unwrap();
        assert_eq!(target.uri.as_str(), opened.as_str());
        assert_eq!(target.range.start, position(OVERLAY, "answer"));
        let hover = client
            .roundtrip::<HoverRequest>(HoverParams {
                text_document_position_params: call,
                work_done_progress_params: Default::default(),
            })
            .unwrap()
            .unwrap();
        let HoverContents::Markup(content) = hover.contents else {
            panic!("expected markup")
        };
        assert!(content.value.contains("bool"), "{content:?}");
    }
    let edit = client
        .roundtrip::<Rename>(rename_params(
            text_position(&app, CALLER, "answer"),
            "result",
        ))
        .unwrap()
        .unwrap();
    assert_eq!(
        apply(OVERLAY, &edits(&edit, &opened, Some(7))),
        OVERLAY.replace("answer", "result")
    );
    for uri in [&app, &other] {
        assert_eq!(
            apply(CALLER, &edits(&edit, uri, None)),
            CALLER.replace("answer", "result")
        );
    }
    let before = scans.load(Ordering::Relaxed);
    client.change(&opened, 8, DISK);
    check(&mut client, &app, 1);
    check(&mut client, &other, 1);
    assert_eq!(scans.load(Ordering::Relaxed), before);
    changed(&client, &scratch.0.join("LIB/KAGARI.TOML"));
    ready(&mut client);
    assert_eq!(scans.load(Ordering::Relaxed), before + 2);
    client.change(&opened, 9, OVERLAY);
    check(&mut client, &app, 0);
    // The saved URI, manifest and notification use three spellings. Disk
    // still differs from the overlay, but both roots observed that same base.
    client.save(&opened);
    check(&mut client, &app, 0);
    check(&mut client, &other, 0);
    let saved = scans.load(Ordering::Relaxed);
    changed(&client, &scratch.0.join("LIB/ROOT.kgr"));
    check(&mut client, &app, 0);
    check(&mut client, &other, 0);
    assert_eq!(scans.load(Ordering::Relaxed), saved);
    // Keep the observed bytes but replace the entry with a directory
    // whose case policy makes the two spellings distinct.
    let replacement = scratch.0.join("replacement");
    fs::create_dir(&replacement).unwrap();
    let status = std::process::Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&replacement)
        .arg("enable")
        .output()
        .unwrap();
    if status.status.success() {
        fs::copy(lib.join("Kagari.toml"), replacement.join("Kagari.toml")).unwrap();
        fs::write(replacement.join("root.kgr"), DISK).unwrap();
        assert!(!replacement.join("Root.kgr").exists());
        fs::write(replacement.join("Root.kgr"), DISK).unwrap();
        fs::rename(&lib, scratch.0.join("previous")).unwrap();
        fs::rename(replacement, &lib).unwrap();
        // A symbol request during either probe belongs to the old discovery.
        replacement_start.store(saved + 1, Ordering::Release);
        changed(&client, &scratch.0.join("LIB/ROOT.kgr"));
        rebound.wait();
        rebound.release();
        ready(&mut client);
        check(&mut client, &app, 1);
        check(&mut client, &other, 1);
        let target = client.definition(&app, position(CALLER, "answer")).unwrap();
        assert_eq!(target.uri, file_uri(&lib.join("root.kgr")));
        assert_eq!(target.range.start, position(DISK, "answer"));
    } else {
        eprintln!("case-sensitive replacement unavailable: {status:?}");
    }
    client.close(&opened);
    ready(&mut client);
    check(&mut client, &app, 1);
    client.shutdown();
}

#[test]
fn loose_rename_cannot_edit_one_of_two_open_spellings_of_the_same_entry() {
    let scratch = Scratch::new();
    let folder = scratch.0.join("loose");
    fs::create_dir(&folder).unwrap();
    let disk = folder.join("answer.kgr");
    fs::write(&disk, DISK).unwrap();
    let original = file_uri(&disk);
    let alternate = file_uri(&scratch.0.join("LOOSE/answer.kgr"));
    for roots in [&[][..], &[folder.as_path()][..]] {
        let mut client = TestLspClient::start(&scratch.0, roots, Default::default());
        client.open(&original, 7, OVERLAY);
        ready(&mut client);
        client.open(&alternate, 1, DISK);
        let rename = || rename_params(text_position(&original, OVERLAY, "answer"), "result");
        let error = client.roundtrip::<Rename>(rename()).unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("ambiguous input"), "{error:?}");
        client.close(&alternate);
        let edit = client.roundtrip::<Rename>(rename()).unwrap().unwrap();
        assert_eq!(
            apply(OVERLAY, changes(&edit, &original)),
            OVERLAY.replace("answer", "result")
        );
        client.shutdown();
    }
}

#[test]
fn parent_alias_conflicts_in_both_open_orders_and_file_moves_use_the_same_binding() {
    for reverse in [false, true] {
        let project = Project::new();
        let parent = project.scratch.0.join("LIB");
        let alias = file_uri(&parent.join("math.kgr"));
        let third = project.scratch.0.join("Lib");
        let movement = || {
            file_rename(
                &file_uri(&third.join("Math.kgr")),
                &file_uri(&third.join("calc.kgr")),
            )
        };
        let mut client =
            TestLspClient::start(&project.scratch.0, &[&project.app], Default::default());
        ready(&mut client);
        let (first, second) = if reverse {
            (&alias, &project.math)
        } else {
            (&project.math, &alias)
        };
        client.open(first, 3, MATH);
        ready(&mut client);
        client.open(second, 7, MATH);
        let rename = || rename_params(text_position(&project.app_file, APP, "sum() +"), "total");
        let error = client.roundtrip::<Rename>(rename()).unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("ambiguous input"), "{error:?}");
        assert!(
            client
                .roundtrip::<WillRenameFiles>(movement())
                .unwrap_err()
                .message
                .contains("ambiguous input")
        );
        client.close(first);
        let edit = client.roundtrip::<Rename>(rename()).unwrap().unwrap();
        assert_eq!(
            apply(MATH, changes(&edit, second)),
            MATH.replace("fn sum", "fn total")
        );
        let parent_uri = file_uri(&parent.join("root.kgr"));
        let unsaved = LIB.replacen("mod math", "\nmod math", 1);
        client.open(&parent_uri, 8, &unsaved);
        let edit = client
            .roundtrip::<WillRenameFiles>(movement())
            .unwrap()
            .unwrap();
        assert_eq!(
            apply(APP, changes(&edit, &project.app_file)),
            APP.replace("lib::math", "lib::calc")
        );
        assert_eq!(
            apply(&unsaved, changes(&edit, &parent_uri)),
            unsaved.replace("math", "calc")
        );
        let conflict = file_uri(&project.lib.join("Calc.kgr"));
        client.open(&conflict, 1, "");
        assert!(
            client
                .roundtrip::<WillRenameFiles>(movement())
                .unwrap()
                .is_none()
        );
        client.shutdown();
    }
}

#[test]
fn moving_a_child_cannot_create_a_second_layout_for_its_parent() {
    let scratch = Scratch::new();
    let app = scratch.package("app", "pub mod foo;\n");
    let parent = app.join("foo.kgr");
    let child = app.join("foo/math.kgr");
    fs::create_dir(app.join("foo")).unwrap();
    fs::write(&parent, "pub mod math;\n").unwrap();
    fs::write(&child, MATH).unwrap();
    let mut client = TestLspClient::start(&scratch.0, &[&app], Default::default());
    ready(&mut client);
    let movement = |name| file_rename(&file_uri(&child), &file_uri(&child.with_file_name(name)));
    let edit = client
        .roundtrip::<WillRenameFiles>(movement("calc.kgr"))
        .unwrap()
        .unwrap();
    assert_eq!(
        apply("pub mod math;\n", changes(&edit, &file_uri(&parent))),
        "pub mod calc;\n"
    );
    assert!(
        client
            .roundtrip::<WillRenameFiles>(movement("Mod.kgr"))
            .unwrap()
            .is_none()
    );
    client.shutdown();
}

#[test]
fn first_failed_discovery_routes_an_open_of_the_closed_external_parent() {
    let scratch = Scratch::new();
    let lib = scratch.package("lib", "pub mod math;\n");
    let app = consumer(&scratch, "app");
    let child = lib.join("math.kgr");
    fs::write(&child, MATH).unwrap();
    let mut client = TestLspClient::start(&scratch.0, &[], Default::default());
    client.open(&file_uri(&child), 1, MATH);
    client.open(&file_uri(&lib.join("Math.kgr")), 1, MATH);
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![folder(&app)],
            removed: vec![],
        },
    });
    let error = client
        .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(file_uri(&child)))
        .unwrap_err();
    assert!(error.message.contains("ambiguous input"), "{error:?}");
    let parent = file_uri(&lib.join("Root.kgr"));
    client.open(&parent, 7, OVERLAY);
    ready(&mut client);
    let caller = file_uri(&app.join("root.kgr"));
    let target = client
        .definition(&caller, position(CALLER, "answer"))
        .unwrap();
    assert_eq!(target.uri, parent);
    assert_eq!(target.range.start, position(OVERLAY, "answer"));
    check(&mut client, &caller, 0);
    client.shutdown();
}

#[test]
fn failed_lookup_retries_only_when_parent_topology_changes() {
    for external in [true, false] {
        remove_conflicting_edge(external);
    }
}

fn remove_conflicting_edge(external: bool) {
    let scratch = Scratch::new();
    let lib = scratch.package("lib", DISK);
    let app = consumer(&scratch, "app");
    let math = lib.join("math.kgr");
    fs::write(&math, MATH).unwrap();
    let parent = file_uri(&lib.join("root.kgr"));
    let caller = if external {
        file_uri(&app.join("root.kgr"))
    } else {
        parent.clone()
    };
    let root = if external { &app } else { &lib };
    let scans = Arc::new(AtomicUsize::default());
    let counter = scans.clone();
    let mut client = TestLspClient::start(
        &scratch.0,
        &[],
        Hooks {
            discover: Some(Arc::new(move |_, _| {
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(())
            })),
            ..Default::default()
        },
    );
    client.open(&parent, 1, &("pub mod math;\n".to_owned() + OVERLAY));
    client.open(&file_uri(&math), 1, MATH);
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![folder(root)],
            removed: vec![],
        },
    });
    ready(&mut client);
    client.open(&file_uri(&lib.join("Math.kgr")), 1, MATH);
    let query = || TextDocumentIdentifier::new(caller.clone());
    assert!(
        client
            .roundtrip::<CheckRoot>(query())
            .unwrap_err()
            .message
            .contains("ambiguous input")
    );
    let before = scans.load(Ordering::Relaxed);
    client.change(&parent, 2, &("pub mod math;\n".to_owned() + DISK));
    assert!(
        client
            .roundtrip::<CheckRoot>(query())
            .unwrap_err()
            .message
            .contains("ambiguous input")
    );
    assert_eq!(scans.load(Ordering::Relaxed), before);
    client.change(&parent, 3, OVERLAY);
    check(&mut client, &caller, 0);
    assert_eq!(scans.load(Ordering::Relaxed), before + 1);
    client.shutdown();
}

#[test]
fn possible_routes_do_not_inherit_a_distinct_roots_failure() {
    let scratch = Scratch::new();
    let a = scratch.package("aaa", DISK);
    let b = scratch.0.join("中文名");
    fs::rename(scratch.package("bbb", DISK), &b).unwrap();
    let mut client = TestLspClient::start(&scratch.0, &[&a, &b], Default::default());
    // Establish both candidate indexes before opening the overlapping spellings.
    ready(&mut client);
    let one = file_uri(&a.join("root.kgr"));
    let other = file_uri(&b.join("root.kgr"));
    client.open(&one, 1, DISK);
    client.open(&other, 1, OVERLAY);
    ready(&mut client);
    client.open(&file_uri(&a.join("ROOT.kgr")), 1, DISK);
    let error = client
        .roundtrip::<CheckRoot>(TextDocumentIdentifier::new(one))
        .unwrap_err();
    assert!(error.message.contains("ambiguous input"), "{error:?}");
    check(&mut client, &other, 0);
    client.shutdown();
}

#[test]
fn file_rename_checks_stale_consumers_of_the_bound_id_not_the_old_disk_id() {
    const HOST: &str = include_str!("../../../tests/fixtures/native-echo-input.kgr");
    const STALE: &str = include_str!("../../../tests/fixtures/native-echo.kgr");
    let project = Project::new();
    let manifest = project.app.join("Kagari.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap() + "demo = { host = 'vendor' }\n",
    )
    .unwrap();
    let directory = project.app.join(DEFAULT_DIRECTORY);
    let owner = ModuleIdentity::root("vendor");
    let provider = SourceFile::new_in_module("host.kgr", HOST, owner.clone()).unwrap();
    let evidence = Evidence::capture(&provider, &Default::default(), &Default::default()).unwrap();
    publish(&directory, vec![(owner, evidence.header() + HOST)]).unwrap();
    let host = file_uri(load(&directory, true).unwrap()[0].key.as_ref());
    let mut client = project.client();
    client.open(&file_uri(&project.lib.join("Math.kgr")), 7, MATH);
    client.open(&host, 1, STALE);
    let movement = || file_rename(&project.math, &file_uri(&project.lib.join("calc.kgr")));
    let error = client.roundtrip::<WillRenameFiles>(movement()).unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(
        error.message.contains("stale Host declaration vendor"),
        "{error:?}"
    );
    client.close(&host);
    let edit = client
        .roundtrip::<WillRenameFiles>(movement())
        .unwrap()
        .unwrap();
    assert_eq!(
        apply(APP, changes(&edit, &project.app_file)),
        APP.replace("lib::math", "lib::calc")
    );
    client.shutdown();
}

#[test]
fn first_capture_rechecks_new_alias_then_close_and_equal_byte_replacement() {
    let scratch = Scratch::new();
    let lib = scratch.package("lib", DISK);
    let app = consumer(&scratch, "app");
    let opened = file_uri(&lib.join("Root.kgr"));
    let (first, hold_first) = Gate::new("first external lookup");
    let (second, hold_second) = Gate::new("external overlay captured");
    let (third, hold_third) = Gate::new("closed disk captured");
    let (retry, hold_retry) = Gate::new("same bytes, replacement entry");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&app],
        Hooks {
            discovered: Some(Arc::new(move |_, id| match id {
                1 => hold_first(),
                2 => hold_second(),
                3 => hold_third(),
                4 => hold_retry(),
                _ => {}
            })),
            ..Default::default()
        },
    );
    first.wait();
    client.open(&opened, 7, OVERLAY);
    let queued = client.request::<CheckRoot>(TextDocumentIdentifier::new(opened.clone()));
    client.fence();
    first.release();
    second.wait();
    assert_eq!(
        client.response(&queued).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    client.close(&opened);
    client.fence();
    second.release();
    third.wait();
    fs::rename(lib.join("root.kgr"), lib.join("former.kgr")).unwrap();
    fs::write(lib.join("root.kgr"), DISK).unwrap();
    changed(&client, &scratch.0.join("LIB/ROOT.kgr"));
    client.fence();
    third.release();
    retry.wait();
    retry.release();
    ready(&mut client);
    let caller = file_uri(&app.join("root.kgr"));
    check(&mut client, &caller, 1);
    let target = client
        .definition(&caller, position(CALLER, "answer"))
        .unwrap();
    assert_eq!(target.uri, file_uri(&lib.join("root.kgr")));
    assert_eq!(target.range.start, position(DISK, "answer"));
    client.shutdown();
}
