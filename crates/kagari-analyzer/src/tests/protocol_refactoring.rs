//! Apply real LSP refactoring edits and follow the resulting bindings.

mod publication;
#[cfg(windows)]
mod windows;

use super::harness::{Scratch, TestLspClient, definition_at, file_uri};
use crate::language::{offset, range};
use kagari_base::{
    identity::{MAX_IDENTITY_PATH_BYTES, ModuleIdentity},
    span::Span,
};
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, publish},
    source::SourceFile,
};
use lsp_server::ErrorCode;
use lsp_types::{
    DidChangeWatchedFilesParams, FileChangeType, FileEvent, FileRename, GotoDefinitionResponse,
    Location, NumberOrString, Position, Range, ReferenceContext, ReferenceParams,
    RenameFilesParams, RenameParams, TextDocumentIdentifier, TextDocumentPositionParams, TextEdit,
    Uri, WorkspaceEdit, WorkspaceSymbolParams,
    notification::DidChangeWatchedFiles,
    request::{
        GotoImplementation, PrepareRenameRequest, References, Rename, WillRenameFiles,
        WorkspaceSymbolRequest,
    },
};
use std::{fs, path::PathBuf};

const LIB: &str = include_str!("../../tests/fixtures/lsp/refactor/lib.kgr");
const MATH: &str = include_str!("../../tests/fixtures/lsp/refactor/math.kgr");
const A: &str = include_str!("../../tests/fixtures/lsp/refactor/a.kgr");
const B: &str = include_str!("../../tests/fixtures/lsp/refactor/b.kgr");
const APP: &str = include_str!("../../tests/fixtures/lsp/refactor/app.kgr");
const READ_ONLY: &str = include_str!("../../tests/fixtures/lsp/refactor/read-only.kgr");
const HOST_COUNTER: &str = include_str!("../../tests/fixtures/lsp/host-counter-a.kgr");

struct Project {
    scratch: Scratch,
    app: PathBuf,
    lib: PathBuf,
    math: Uri,
    app_file: Uri,
}

impl Project {
    fn new() -> Self {
        let scratch = Scratch::new();
        let app = scratch.package("app", APP);
        let lib = scratch.package("lib", LIB);
        fs::write(
            app.join("Kagari.toml"),
            "[package]\nname = 'app'\nversion = '1.0.0'\nroot = 'root.kgr'\n[dependencies]\nlib = { path = '../lib' }\n",
        )
        .unwrap();
        for (file, source) in [("math", MATH), ("a", A), ("b", B)] {
            fs::write(lib.join(format!("{file}.kgr")), source).unwrap();
        }
        Self {
            math: file_uri(&lib.join("math.kgr")),
            app_file: file_uri(&app.join("root.kgr")),
            scratch,
            app,
            lib,
        }
    }

    fn client(&self) -> TestLspClient {
        let mut client =
            TestLspClient::start(&self.scratch.0, &[&self.app, &self.lib], Default::default());
        assert!(
            client
                .roundtrip::<WorkspaceSymbolRequest>(WorkspaceSymbolParams {
                    query: "entry".into(),
                    ..Default::default()
                })
                .unwrap()
                .is_some()
        );
        client
    }
}

#[test]
fn references_follow_reexports_while_rename_preserves_alias_spellings() {
    let project = Project::new();
    let lib = file_uri(&project.lib.join("root.kgr"));
    let mut client = project.client();
    let declaration = position(MATH, "sum()");
    let position = TextDocumentPositionParams::new(
        TextDocumentIdentifier::new(project.math.clone()),
        declaration,
    );
    let sites = client
        .roundtrip::<References>(ReferenceParams {
            text_document_position: position.clone(),
            context: ReferenceContext {
                include_declaration: false,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .unwrap();

    let spelling = |text: &str, edits: Vec<Position>| {
        let source = SourceFile::new("test.kgr", text);
        edits
            .into_iter()
            .map(|pos| {
                let start = offset(&source, pos).unwrap();
                let len = text[start..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .count();
                text[start..start + len].to_owned()
            })
            .collect::<Vec<_>>()
    };
    let app_sites = sites
        .iter()
        .filter(|site| site.uri == project.app_file)
        .map(|site| site.range.start)
        .collect();
    assert_eq!(
        spelling(APP, app_sites),
        [
            "damage",
            "downstream",
            "downstream",
            "sum",
            "sum",
            "damage",
            "damage"
        ]
    );
    assert!(
        !sites
            .iter()
            .any(|site| site.uri == project.math && site.range.start == declaration)
    );

    assert!(
        client
            .roundtrip::<PrepareRenameRequest>(position.clone())
            .unwrap()
            .is_some()
    );
    assert!(
        client
            .roundtrip::<Rename>(rename_params(position.clone(), "fn"))
            .is_err()
    );
    assert!(
        client
            .roundtrip::<Rename>(rename_params(position.clone(), "Amount"))
            .is_err()
    );
    let edits = client
        .roundtrip::<Rename>(rename_params(position, "total"))
        .unwrap()
        .unwrap();
    let edited_app = apply(APP, changes(&edits, &project.app_file));
    let edited_lib = apply(LIB, changes(&edits, &lib));
    let edited_math = apply(MATH, changes(&edits, &project.math));
    assert_eq!(edited_app, APP.replace("sum()", "total()"));
    assert_eq!(edited_lib, LIB.replace("::sum as", "::total as"));
    assert_eq!(edited_math, MATH.replace("fn sum", "fn total"));

    let alias_use = text_position(&project.app_file, APP, "downstream()");
    let alias = client
        .roundtrip::<Rename>(rename_params(alias_use, "local_alias"))
        .unwrap()
        .unwrap();
    assert_eq!(alias.changes.as_ref().unwrap().len(), 1);
    assert_eq!(
        apply(APP, changes(&alias, &project.app_file)),
        APP.replace("downstream", "local_alias")
    );
    client.shutdown();
}

#[test]
fn implementations_and_same_parent_file_rename_round_trip() {
    let project = Project::new();
    let lib = file_uri(&project.lib.join("root.kgr"));
    let mut client = project.client();
    let implementation = client
        .roundtrip::<GotoImplementation>(definition_at(&lib, position(LIB, "Compute")))
        .unwrap()
        .unwrap();
    let GotoDefinitionResponse::Array(implementation) = implementation else {
        panic!("expected all implementations: {implementation:?}");
    };
    assert_eq!(implementation.len(), 2);
    let method = client
        .roundtrip::<GotoImplementation>(definition_at(&lib, position(LIB, "run(self)")))
        .unwrap()
        .unwrap();
    let GotoDefinitionResponse::Array(method) = method else {
        panic!("expected implementation methods");
    };
    let method_starts: Vec<_> = method.iter().map(|item| item.range.start).collect();
    assert!(method_starts.contains(&position(A, "run(self)")));
    assert!(method_starts.contains(&position(B, "run(self)")));
    assert!(
        implementation
            .iter()
            .any(|location| location.uri == file_uri(&project.lib.join("a.kgr")))
    );
    assert!(
        implementation
            .iter()
            .any(|location| location.uri == file_uri(&project.lib.join("b.kgr")))
    );

    let moved = file_uri(&project.lib.join("other").join("calc.kgr"));
    assert!(
        client
            .roundtrip::<WillRenameFiles>(file_rename(&project.math, &moved))
            .unwrap()
            .is_none()
    );
    let to = project.lib.join("calc.kgr");
    let new_uri = file_uri(&to);
    let edits = client
        .roundtrip::<WillRenameFiles>(file_rename(&project.math, &new_uri))
        .unwrap()
        .unwrap();
    let app = apply(APP, changes(&edits, &project.app_file));
    let source = apply(LIB, changes(&edits, &lib));
    assert_eq!(app, APP.replace("lib::math", "lib::calc"));
    assert_eq!(
        source,
        LIB.replace("mod math", "mod calc")
            .replace("crate::math", "crate::calc")
    );
    assert!(app.contains("m::sum()"));

    fs::rename(project.lib.join("math.kgr"), &to).unwrap();
    fs::write(project.app.join("root.kgr"), &app).unwrap();
    fs::write(project.lib.join("root.kgr"), &source).unwrap();
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![
            FileEvent::new(project.math.clone(), FileChangeType::DELETED),
            FileEvent::new(new_uri.clone(), FileChangeType::CREATED),
        ],
    });
    // Wait for the rotated physical inputs before pinning the next cursor.
    client
        .roundtrip::<WorkspaceSymbolRequest>(WorkspaceSymbolParams {
            query: "sum".into(),
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    for marker in ["calc as m", "m::sum()", "calc::Amount"] {
        assert_eq!(
            client.definition(&project.app_file, position(&app, marker)),
            Some(Location::new(new_uri.clone(), Range::default())),
            "{marker}"
        );
    }
    for marker in ["sum() +", "sum()\n"] {
        let destination = client
            .definition(&project.app_file, position(&app, marker))
            .unwrap();
        assert_eq!(destination.uri, new_uri);
        assert_eq!(destination.range.start, position(MATH, "sum()"));
    }
    assert_eq!(
        client
            .definition(&project.app_file, position(&app, "Amount)"))
            .unwrap()
            .uri,
        new_uri
    );
    client.shutdown();
}

#[test]
fn unavailable_importer_blocks_both_renames_but_unrelated_recovery_does_not() {
    let project = Project::new();
    let mut client = project.client();
    let parent = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    let wide = format!("mod {parent} {{ mod child {{}} }}\n");
    let unrelated = "untitled:wide.kgr".parse().unwrap();
    let rename = || rename_params(text_position(&project.math, MATH, "sum()"), "total");
    let movement = || file_rename(&project.math, &file_uri(&project.lib.join("calc.kgr")));
    client.open(&unrelated, 1, &wide);
    client.open(&project.app_file, 1, &(APP.to_owned() + &wide));
    for uri in [&project.app_file, &unrelated] {
        assert!(
            client
                .wait_diagnostics(uri, 1)
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == Some(NumberOrString::String("E0503".into())))
        );
    }
    for error in [
        client.roundtrip::<Rename>(rename()).unwrap_err(),
        client.roundtrip::<WillRenameFiles>(movement()).unwrap_err(),
    ] {
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("consumer"), "{error:?}");
    }
    client.change(&project.app_file, 2, APP);
    let renamed = client.roundtrip::<Rename>(rename()).unwrap().unwrap();
    assert_eq!(
        apply(APP, changes(&renamed, &project.app_file)),
        APP.replace("sum()", "total()")
    );
    let moved = client
        .roundtrip::<WillRenameFiles>(movement())
        .unwrap()
        .unwrap();
    assert_eq!(
        apply(APP, changes(&moved, &project.app_file)),
        APP.replace("lib::math", "lib::calc")
    );
    client.shutdown();
}

#[test]
fn module_move_checks_both_destination_layouts_and_bound_descendants() {
    let project = Project::new();
    let mut client = project.client();
    let movement = || file_rename(&project.math, &file_uri(&project.lib.join("calc.kgr")));
    let nested = project.lib.join("calc/mod.kgr");
    client.open(&file_uri(&nested), 1, MATH);
    assert!(
        client
            .roundtrip::<WillRenameFiles>(movement())
            .unwrap()
            .is_none()
    );
    client.close(&file_uri(&nested));
    fs::create_dir(nested.parent().unwrap()).unwrap();
    fs::write(&nested, MATH).unwrap();
    publication::ready(&mut client);
    assert!(
        client
            .roundtrip::<WillRenameFiles>(movement())
            .unwrap()
            .is_none()
    );
    fs::remove_file(nested).unwrap();
    let child = project.lib.join("math/inner.kgr");
    client.open(&file_uri(&child), 1, MATH);
    client.open(&project.math, 1, &("pub mod inner;\n".to_owned() + MATH));
    assert!(
        client
            .roundtrip::<WillRenameFiles>(movement())
            .unwrap()
            .is_none()
    );
    client.change(&project.math, 2, &("pub mod inner {}\n".to_owned() + MATH));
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
fn rename_refuses_resolved_foundation_and_host_declarations() {
    let scratch = Scratch::new();
    let project = scratch.package("readonly", READ_ONLY);
    let manifest = project.join("Kagari.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap() + "[dependencies]\ngame = { host = 'game' }\n",
    )
    .unwrap();
    let directory = project.join(DEFAULT_DIRECTORY);
    publish(
        &directory,
        vec![(
            ModuleIdentity::new("game", ["api"]).unwrap(),
            HOST_COUNTER.into(),
        )],
    )
    .unwrap();
    let uri = file_uri(&project.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&project], Default::default());
    client.open(&uri, 1, READ_ONLY);
    for spelling in ["Add;", "Counter)"] {
        let position = text_position(&uri, READ_ONLY, spelling);
        let definition = client.definition(&uri, position.position).unwrap();
        assert_ne!(definition.uri, uri);
        assert!(
            client
                .roundtrip::<PrepareRenameRequest>(position.clone())
                .unwrap()
                .is_none()
        );
        assert!(
            client
                .roundtrip::<Rename>(rename_params(position, "Replacement"))
                .is_err()
        );
    }
    client.shutdown();
}

fn position(text: &str, spelling: &str) -> Position {
    let source = SourceFile::new("position.kgr", text);
    let start = text.find(spelling).unwrap();
    range(&source, Span::new(start, start)).unwrap().start
}

fn text_position(uri: &Uri, text: &str, spelling: &str) -> TextDocumentPositionParams {
    TextDocumentPositionParams::new(
        TextDocumentIdentifier::new(uri.clone()),
        position(text, spelling),
    )
}

fn rename_params(text_document_position: TextDocumentPositionParams, name: &str) -> RenameParams {
    RenameParams {
        text_document_position,
        new_name: name.into(),
        work_done_progress_params: Default::default(),
    }
}

fn file_rename(old: &Uri, new: &Uri) -> RenameFilesParams {
    RenameFilesParams {
        files: vec![FileRename {
            old_uri: old.as_str().into(),
            new_uri: new.as_str().into(),
        }],
    }
}

fn changes<'a>(edit: &'a WorkspaceEdit, uri: &Uri) -> &'a [TextEdit] {
    edit.changes.as_ref().unwrap().get(uri).unwrap()
}

fn apply(text: &str, edits: &[TextEdit]) -> String {
    let source = SourceFile::new("edit.kgr", text);
    let mut output = text.to_owned();
    let mut previous = text.len();
    for edit in edits.iter().rev() {
        let start = offset(&source, edit.range.start).unwrap();
        let end = offset(&source, edit.range.end).unwrap();
        assert!(end <= previous);
        output.replace_range(start..end, &edit.new_text);
        previous = start;
    }
    output
}
