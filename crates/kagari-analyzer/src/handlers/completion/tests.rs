use super::{ResolveRequest, run as complete_request};
use crate::{
    handlers::{RequestInput, code_actions, refactoring::WorkspaceInputs},
    protocol::source_name,
    state::ContextVersion,
};
use kagari_analyzer::{
    AnalyzerQueries,
    ide::{completion::CompletionOptions, imports::shared::SharedRoutes},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::include_foundation;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use lsp_types::{
    CodeAction, CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit,
    Documentation, MarkupContent, MarkupKind, Position, Range, TextEdit, Uri,
};
use serde_json::{Value, from_value, json, to_value};
use std::sync::Arc;

const ITEMS: &str = include_str!("../../../tests/fixtures/lsp/completion-items.kgr");
const SCOPE: &str = include_str!("../../../tests/fixtures/lsp/completion-scope.kgr");
const CONTEXT: &str = include_str!("../../../tests/fixtures/lsp/completion-context.kgr");
const DEPENDENCY: &str = include_str!("../../../tests/fixtures/lsp/completion-dependency.kgr");

fn run(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    complete_request(
        input,
        &request(views, &[ContextVersion(1)]),
        position,
        cancel,
    )
}

fn resolve(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    item: CompletionItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    ResolveRequest::parse(item)?.run(input, &request(views, &[ContextVersion(1)]), cancel)
}

fn request<'a>(views: &'a [Arc<ProjectView>], versions: &'a [ContextVersion]) -> RequestInput<'a> {
    RequestInput {
        open_files: &[],
        module_files: None,
        views,
        owner_versions: versions,
        lexical: None,
        client: Default::default(),
        workspace: None,
        inlay_hints: Default::default(),
        hint_stamp: None,
        code_lens: Default::default(),
        completion: Default::default(),
        format: None,
        generation: 0,
    }
}

#[test]
fn completion_resolve_round_trips_uri_and_hydrates_only_the_issued_item() {
    for (uri, expected) in [
        (
            "FILE://localhost/C:/work/./completion%25.kgr",
            "file:///c:/work/completion%25.kgr",
        ),
        (
            "Untitled:Folder/../Completion%2fkgr?q#Frag",
            "untitled:Folder/../Completion%2fkgr?q#Frag",
        ),
    ] {
        let cancel = CancellationToken::default();
        let uri: Uri = uri.parse().unwrap();
        let mut sources = SourceDatabase::default();
        let name = source_name(&uri).unwrap();
        let id = sources
            .set(&name, ITEMS.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = sources.snapshot();
        let input = snapshot.file(id).unwrap();
        let view = analyze(snapshot.clone());
        let views = [view];
        let line = u32::try_from(
            ITEMS
                .lines()
                .position(|line| line.contains("items.length"))
                .unwrap(),
        )
        .unwrap();
        // The CJK character is one UTF-16 unit, and the emoji is two.
        assert!(
            run(input, &views, Position::new(line, 21), &cancel)
                .unwrap()
                .is_null()
        );
        let list = complete(input, &views, Position::new(line, 33));
        assert!(!list.is_incomplete);
        let mut fields = list.items.iter().filter(|item| item.label == "length");
        let item = fields.next().expect("the length field");
        assert!(fields.next().is_none());
        assert!(list.items.iter().any(|item| item.label == "measure"));
        assert_eq!(item.kind, Some(CompletionItemKind::FIELD));
        assert_eq!(
            item.text_edit,
            Some(CompletionTextEdit::Edit(TextEdit::new(
                Range::new(Position::new(line, 31), Position::new(line, 37)),
                "length".into(),
            )))
        );
        assert!(item.documentation.is_none());
        let request = ResolveRequest::parse(item.clone()).unwrap();
        let routed_uri = request.uri();
        assert_eq!(routed_uri.as_str(), expected);
        assert_eq!(sources.file_id(&source_name(routed_uri).unwrap()), Some(id));

        // Recreate the same inputs with no prepared semantic queries. The
        // Resolve handler reads the issued declaration's syntax directly.
        let resolve_views = [analyze(snapshot.clone())];
        assert!(resolve_views[0].signature_reuse().is_none());
        let mut resolved: CompletionItem =
            from_value(resolve(input, &resolve_views, item.clone(), &cancel).unwrap()).unwrap();
        assert!(resolve_views[0].signature_reuse().is_none());
        assert_eq!(
            resolved.documentation.take(),
            Some(Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value: "The **first** stored value.".into(),
            }))
        );
        assert_eq!(&resolved, item);

        let mut tampered = item.clone();
        tampered.label = "measure".into();
        assert!(
            resolve(input, &views, tampered, &cancel)
                .unwrap_err()
                .contains("identity")
        );
        let mut tampered = item.clone();
        let mut data = ResolveRequest::parse(item.clone()).unwrap().data;
        data.offset -= 1; // Same label and edit range are still offered here.
        tampered.data = Some(to_value(data).unwrap());
        assert!(
            resolve(input, &views, tampered, &cancel)
                .unwrap_err()
                .contains("identity")
        );
        let mut malformed = item.clone();
        malformed.data = None;
        assert!(
            matches!(ResolveRequest::parse(malformed), Err(error) if error.contains("missing"))
        );

        let mut tampered = item.clone();
        tampered.text_edit = Some(CompletionTextEdit::Edit(TextEdit::new(
            Range::new(Position::new(line, 31), Position::new(line, 37)),
            "different_text".into(),
        )));
        assert!(
            resolve(input, &views, tampered, &cancel)
                .unwrap_err()
                .contains("identity")
        );

        let mut changed_text = ITEMS.to_owned();
        changed_text.push('\n');
        sources
            .set(&name, changed_text, SourceLayer::Overlay)
            .unwrap();
        let changed = sources.snapshot();
        let changed_view = analyze(changed.clone());
        assert!(
            resolve(
                changed.file(id).unwrap(),
                &[changed_view],
                item.clone(),
                &cancel
            )
            .unwrap_err()
            .contains("document revision")
        );
        cancel.cancel();
        assert!(
            resolve(input, &views, item.clone(), &cancel)
                .unwrap_err()
                .contains("cancelled")
        );
    }
}

#[test]
fn derived_method_resolves_core_docs_from_the_issued_request_site() {
    const MODEL: &str = include_str!("../../../tests/fixtures/lsp/derive-model.kgr");
    const CLIENT: &str = include_str!("../../../tests/fixtures/lsp/derive-client.kgr");
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("/model.kgr", ModuleIdentity::new("pkg", ["model"]).unwrap())
        .unwrap();
    sources
        .bind_module("/lib.kgr", ModuleIdentity::root("pkg"))
        .unwrap();
    let model = sources
        .set("/model.kgr", MODEL.into(), SourceLayer::Base)
        .unwrap();
    let file = sources
        .set("/lib.kgr", CLIENT.into(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = sources.snapshot();
    let input = snapshot.file(file).unwrap();
    let views = [analyze(snapshot.clone())];
    let line = CLIENT
        .lines()
        .position(|line| line.contains("value.hash()"))
        .unwrap();
    let item = complete(input, &views, Position::new(line as u32, 11))
        .items
        .into_iter()
        .find(|item| item.label == "hash")
        .unwrap();
    assert!(item.documentation.is_none());
    let issued = ResolveRequest::parse(item.clone())
        .unwrap()
        .data
        .origin
        .unwrap();
    assert_eq!(issued.file, model);
    assert_eq!(&MODEL[issued.range.start..issued.range.end], "Hash");
    let hydrated = resolve(input, &views, item, &Default::default()).unwrap();
    assert!(
        hydrated["documentation"]["value"]
            .as_str()
            .is_some_and(|text| text.contains("Returns this value's hash code")),
        "{hydrated}"
    );
}

#[test]
fn completion_resolve_identifies_shadowed_bindings_by_authored_site() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("/binding.kgr", SCOPE.into(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = sources.snapshot();
    let input = snapshot.file(file).unwrap();
    let views = [analyze(snapshot.clone())];
    let cursor = Position::new(4, 12);
    let list = complete(input, &views, cursor);
    let mut bindings = list.items.iter().filter(|item| item.label == "candidate");
    let item = bindings.next().expect("the visible candidate binding");
    assert!(bindings.next().is_none());
    let request = ResolveRequest::parse(item.clone()).unwrap();
    let origin = request.data.origin.unwrap();
    assert_eq!(origin.range.start, SCOPE.find("candidate = 1").unwrap());

    let independently_lowered = analyze(snapshot.clone());
    let declaration = |view: &ProjectView| {
        let list = view
            .queries()
            .completion(
                file,
                request.data.offset,
                None,
                Default::default(),
                &Default::default(),
            )
            .unwrap()
            .unwrap();
        list.candidates
            .into_iter()
            .find(|candidate| candidate.label == "candidate")
            .expect("candidate binding at the original cursor")
            .declaration
    };
    assert_ne!(declaration(&views[0]), declaration(&independently_lowered));
    let result: CompletionItem = from_value(
        resolve(
            input,
            &[independently_lowered],
            item.clone(),
            &Default::default(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(&result, item);
}

#[test]
fn completion_does_not_choose_a_same_named_member_from_conflicting_contexts() {
    let mut sources = SourceDatabase::default();
    for (name, package, text) in [
        ("/editor.kgr", "app", CONTEXT),
        ("/left.kgr", "left", DEPENDENCY),
        ("/right.kgr", "right", DEPENDENCY),
    ] {
        sources
            .bind_module(name, ModuleIdentity::root(package))
            .unwrap();
        sources
            .set(name, text.into(), SourceLayer::Overlay)
            .unwrap();
    }
    let file = sources.file_id("/editor.kgr").unwrap();
    let snapshot = sources.snapshot();
    let input = snapshot.file(file).unwrap();
    let left = analyze(with_alias(&snapshot, "left"));
    let right = analyze(with_alias(&snapshot, "right"));
    let cursor = Position::new(1, 10);
    let left_items = complete(input, std::slice::from_ref(&left), cursor).items;
    let right_items = complete(input, std::slice::from_ref(&right), cursor).items;
    for items in [&left_items, &right_items] {
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "length");
        assert_eq!(items[1].label, "measure");
        assert_eq!(
            items[1].additional_text_edits.as_ref().unwrap()[0].new_text,
            "use dep::Measure as _;\n"
        );
    }
    let right_request = request(std::slice::from_ref(&right), &[ContextVersion(2)]);
    let cancel = CancellationToken::default();
    assert!(
        ResolveRequest::parse(left_items[0].clone())
            .unwrap()
            .run(input, &right_request, &cancel)
            .unwrap_err()
            .contains("identity")
    );
    let views = [left.clone(), right];
    let versions = [ContextVersion(1), ContextVersion(2)];
    let list: CompletionList =
        from_value(complete_request(input, &request(&views, &versions), cursor, &cancel).unwrap())
            .unwrap();
    assert!(list.items.is_empty());

    // Both owners agree until exactly one changes its dependency selection.
    // Reordering the original owners must preserve the issued target.
    let second_left = analyze(with_alias(&snapshot, "left"));
    let equivalent = [left.clone(), second_left.clone()];
    let list: CompletionList = from_value(
        complete_request(input, &request(&equivalent, &versions), cursor, &cancel).unwrap(),
    )
    .unwrap();
    assert_eq!(list.items.len(), 2);
    let item = &list.items[1];
    assert_eq!(item.label, "measure");
    assert_eq!(
        item.additional_text_edits,
        left_items[1].additional_text_edits
    );
    let reordered = [second_left, left];
    let reversed_versions = [versions[1], versions[0]];
    let response: CompletionItem = from_value(
        ResolveRequest::parse(item.clone())
            .unwrap()
            .run(input, &request(&reordered, &reversed_versions), &cancel)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response.label, item.label);
    assert_eq!(response.text_edit, item.text_edit);
    let changed = [versions[0], ContextVersion(3)];
    assert!(
        ResolveRequest::parse(item.clone())
            .unwrap()
            .run(input, &request(&views, &changed), &cancel)
            .unwrap_err()
            .contains("identity")
    );
}

#[test]
fn shared_imports_refill_after_a_disagreed_invocation_and_keep_later_routes() {
    for count in [65, 66] {
        let mut sources = SourceDatabase::default();
        let mut source = String::from("mod choices {\n    pub fn proposed_000() {}\n");
        for i in 1..count {
            source.push_str(&format!("    pub fn proposed_{i:03}(x:i32) {{}}\n"));
        }
        source.push_str("}\nfn run() { dep::take(proposed); }\n");
        for (path, package, text) in [
            ("/app.kgr", "app", source.as_str()),
            ("/left.kgr", "left", "pub fn take(cb:fn()) {}"),
            ("/right.kgr", "right", "pub fn take(cb:bool) {}"),
        ] {
            sources
                .bind_module(path, ModuleIdentity::root(package))
                .unwrap();
            sources
                .set(path, text.into(), SourceLayer::Overlay)
                .unwrap();
        }
        let snapshot = sources.snapshot();
        let file = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
        let views = [
            analyze(with_alias(&snapshot, "left")),
            analyze(with_alias(&snapshot, "right")),
        ];
        let versions = [ContextVersion(1), ContextVersion(2)];
        let mut input = request(&views, &versions);
        input.client.completion_snippets = true;
        let cursor = Position::new(count + 2, "fn run() { dep::take(proposed".len() as u32);
        let list: CompletionList =
            from_value(complete_request(file, &input, cursor, &Default::default()).unwrap())
                .unwrap();
        let labels = list
            .items
            .iter()
            .filter(|item| item.label.starts_with("proposed_"))
            .map(|item| item.label.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            (1..=64)
                .map(|i| format!("proposed_{i:03}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(list.is_incomplete, count == 66);
        if count == 65 {
            input.client.completion_snippets = false;
            let plain: CompletionList =
                from_value(complete_request(file, &input, cursor, &Default::default()).unwrap())
                    .unwrap();
            assert!(!plain.items.iter().any(|item| item.label == "proposed_000"));
            assert!(!plain.is_incomplete);
        }
    }
}

#[test]
fn shared_routes_require_agreement_even_on_the_other_namespace() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-shared.kgr");
    for (source, marker, left_kind) in [
        (
            SOURCE.replace("bridge::fetch", "bridge::fe"),
            "bridge::fe",
            CompletionItemKind::STRUCT,
        ),
        (
            SOURCE
                .replace("use crate::bridge::fetch;\n", "")
                .replace("    fetch();", "    fe();"),
            "    fe",
            CompletionItemKind::FUNCTION,
        ),
    ] {
        let mut sources = SourceDatabase::default();
        for (path, package, text) in [
            ("/app.kgr", "app", source.as_str()),
            ("/left.kgr", "left", "pub struct fetch {}"),
            ("/right.kgr", "right", "pub struct Other {}"),
        ] {
            sources
                .bind_module(path, ModuleIdentity::root(package))
                .unwrap();
            sources
                .set(path, text.into(), SourceLayer::Overlay)
                .unwrap();
        }
        let snapshot = sources.snapshot();
        let file = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
        let views = [
            analyze(with_alias(&snapshot, "left")),
            analyze(with_alias(&snapshot, "right")),
        ];
        let line = source
            .lines()
            .position(|line| line.contains(marker))
            .unwrap();
        let column = source.lines().nth(line).unwrap().find(marker).unwrap() + marker.len();
        let cursor = Position::new(line as u32, column as u32);
        let fetch_kinds = |owners: &[Arc<ProjectView>]| {
            let versions = [ContextVersion(1), ContextVersion(2)];
            let input = request(owners, &versions[..owners.len()]);
            let list: CompletionList =
                from_value(complete_request(file, &input, cursor, &Default::default()).unwrap())
                    .unwrap();
            list.items
                .into_iter()
                .filter(|item| item.label == "fetch")
                .map(|item| item.kind)
                .collect::<Vec<_>>()
        };
        for (view, kind) in views.iter().zip([left_kind, CompletionItemKind::FUNCTION]) {
            assert_eq!(
                fetch_kinds(std::slice::from_ref(view)),
                [Some(kind)],
                "{source}"
            );
        }
        assert!(fetch_kinds(&views).is_empty(), "{source}");
    }
}

fn gateway_sources(left: &str, right: &str, provider: &str) -> SourceDatabase {
    let mut sources = SourceDatabase::default();
    let source = "fn run() { fetch(); }";
    for (path, package, text) in [
        ("/app.kgr", "app", source),
        ("/left.kgr", "left", left),
        ("/right.kgr", "right", right),
        ("/provider.kgr", "provider", provider),
    ] {
        sources
            .bind_module(path, ModuleIdentity::root(package))
            .unwrap();
        sources
            .set(path, text.into(), SourceLayer::Overlay)
            .unwrap();
    }
    sources
}

fn gateway_owner(snapshot: &SourceSnapshot, alias: &str) -> Arc<ProjectView> {
    let scope = |name: &str, package: &str| PackageScope {
        dependency_aliases: [(name.into(), PackageId::new(package))].into(),
        ..Default::default()
    };
    analyze(
        snapshot.clone().with_packages(
            PackageEnvironment::from_projection(
                [
                    (PackageId::new("app"), scope("dep", alias)),
                    (PackageId::new("left"), scope("provider", "provider")),
                    (PackageId::new("right"), scope("provider", "provider")),
                    (PackageId::new("provider"), PackageScope::default()),
                ]
                .into(),
            )
            .unwrap(),
        ),
    )
}

#[test]
fn shared_gateway_keeps_nested_aliases_for_completions_and_fixes() {
    const LEFT: &str = include_str!("../../../tests/fixtures/lsp/completion-gateway.kgr");
    let right = LEFT.replace("as a;", "as b;");
    let mut sources = gateway_sources(LEFT, &right, "pub mod service { pub fn fetch() {} }");
    let snapshot = sources.snapshot();
    let file = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
    let views = [
        gateway_owner(&snapshot, "left"),
        gateway_owner(&snapshot, "right"),
    ];
    let versions = [ContextVersion(1), ContextVersion(2)];
    let cancel = Default::default();
    let workspace = WorkspaceInputs {
        views: views.to_vec(),
        physical: snapshot.clone(),
        graphs: Vec::new(),
        open: Default::default(),
        touched: Default::default(),
    };
    let mut input = request(&views, &versions);
    input.workspace = Some(&workspace);
    let range = Range::new(Position::new(0, 11), Position::new(0, 16));
    let diagnostic = views[0]
        .diagnostics(file.id(), &cancel)
        .unwrap()
        .into_iter()
        .find(|d| d.span.is_some_and(|s| s.start == 11 && s.end == 16))
        .unwrap();
    let params = from_value(json!({
        "textDocument":{"uri":"file:///app.kgr"}, "range":range,
        "context":{"only":["quickfix"], "diagnostics":[{
            "source":"kagari", "code":diagnostic.kind.code(), "range":range, "message":"unknown fetch"
        }]}
    })).unwrap();
    let actions: Vec<CodeAction> =
        from_value(code_actions::run(file, &input, params, &cancel).unwrap()).unwrap();
    let list: CompletionList =
        from_value(complete_request(file, &input, Position::new(0, 14), &cancel).unwrap()).unwrap();
    let [action] = actions.as_slice() else {
        panic!("{actions:?}")
    };
    let [item] = list
        .items
        .iter()
        .filter(|i| i.label == "fetch")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let expected = "use dep::gateway::z::fetch;\n";
    let mut changes = action
        .edit
        .as_ref()
        .unwrap()
        .changes
        .as_ref()
        .unwrap()
        .iter();
    let (uri, edits) = changes.next().unwrap();
    assert_eq!(*uri, workspace.uri(file).unwrap());
    assert!(changes.next().is_none());
    assert_eq!(
        item.text_edit,
        Some(CompletionTextEdit::Edit(TextEdit::new(
            range,
            "fetch".into()
        )))
    );
    assert_eq!(edits, &[TextEdit::new(Range::default(), expected.into())]);
    assert_eq!(item.additional_text_edits.as_ref(), Some(edits));
    let accepted = format!("{}{}", edits[0].new_text, file.text());
    sources
        .set("/app.kgr", accepted.clone(), SourceLayer::Overlay)
        .unwrap();
    let edited = sources.snapshot();
    for alias in ["left", "right"] {
        let checked = gateway_owner(&edited, alias);
        let diagnostics = checked.diagnostics(file.id(), &cancel).unwrap();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let location = checked
            .queries()
            .definition_location(file.id(), accepted.rfind("fetch").unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(location.file, sources.file_id("/provider.kgr").unwrap());
        assert_eq!(
            &checked.source(location.file).unwrap().text()
                [location.range.start..location.range.end],
            "fetch"
        );
    }
}

#[test]
fn shared_alias_diamonds_keep_distinct_owner_tuples() {
    const LAYERS: usize = 20;
    let left = "pub use provider::service as a; pub use provider::service as z;";
    let right = left.replace("service as a", "decoy as a");
    let mut provider = String::from("pub mod decoy {}\nmod hidden {\n");
    for i in 0..LAYERS {
        let next = i + 1;
        provider.push_str(&format!(
            "pub mod level{i} {{ pub use super::level{next} as x; pub use super::level{next} as y; }}\n"
        ));
    }
    provider.push_str(&format!("pub mod level{LAYERS} {{ pub fn fetch() {{}} }}\n}}\npub use crate::hidden::level0 as service;\n"));
    let sources = gateway_sources(left, &right, &provider);
    let snapshot = sources.snapshot();
    let file = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
    let views = [
        gateway_owner(&snapshot, "left"),
        gateway_owner(&snapshot, "right"),
    ];
    let versions = [ContextVersion(1), ContextVersion(2)];
    let list: CompletionList = from_value(
        complete_request(
            file,
            &request(&views, &versions),
            Position::new(0, 14),
            &Default::default(),
        )
        .unwrap(),
    )
    .unwrap();
    let mut matches = list.items.iter().filter(|i| i.label == "fetch");
    let item = matches.next().unwrap();
    assert!(matches.next().is_none());
    assert_eq!(
        item.additional_text_edits.as_ref().unwrap()[0].new_text,
        format!("use dep::z::{}fetch;\n", "x::".repeat(LAYERS))
    );
}

#[test]
fn shared_alias_limit_counts_targets_not_facades() {
    let mut source = String::from("mod api {\n");
    for index in 0..65 {
        source.push_str(&format!("pub fn nominal_boundary_{index:03}() {{}}\n"));
    }
    source.push_str("fn nominal_boundary_hidden() {}\n}\n");
    for index in 0..12 {
        source.push_str(&format!(
            "mod facade_{index} {{ pub use crate::api::*; }}\n"
        ));
    }
    let cursor = Position::new(
        source.lines().count() as u32,
        "fn fetch() { NOMINAL_BOUNDARY".len() as u32,
    );
    source.push_str("fn fetch() { NOMINAL_BOUNDARY; }");
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("/app.kgr", ModuleIdentity::root("app"))
        .unwrap();
    let offset = source.rfind(';').unwrap();
    let file = sources
        .set("/app.kgr", source, SourceLayer::Overlay)
        .unwrap();
    let snapshot = sources.snapshot();
    let views = [analyze(snapshot.clone()), analyze(snapshot.clone())];
    let cancel = Default::default();
    let mut search = SharedRoutes::new(views.iter().map(AsRef::as_ref));
    for (index, view) in views.iter().enumerate() {
        let routes = view
            .queries()
            .completion(
                file,
                offset,
                None,
                CompletionOptions {
                    shared: search.owner(index),
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap()
            .unwrap()
            .imports;
        assert_eq!(routes.len(), 13 * 65);
    }
    let versions = [ContextVersion(1), ContextVersion(2)];
    let input = snapshot.file(file).unwrap();
    let mut request = request(&views, &versions);
    request.client.completion_snippets = true;
    let list: CompletionList =
        from_value(complete_request(input, &request, cursor, &cancel).unwrap()).unwrap();
    let labels = list
        .items
        .iter()
        .filter(|item| item.label.starts_with("nominal_boundary_"))
        .map(|item| item.label.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        (0..64)
            .map(|i| format!("nominal_boundary_{i:03}"))
            .collect::<Vec<_>>()
    );
    assert!(list.is_incomplete);
}

#[test]
fn type_edits_require_a_shared_declaration_even_for_plain_clients() {
    let mut sources = SourceDatabase::default();
    let source = "type A = dep::Par;\ntype B = Par;";
    for (path, package, text) in [
        ("/app.kgr", "app", source),
        ("/left.kgr", "left", "pub type Parcel<T> = T;"),
        ("/right.kgr", "right", "pub type Parcel<T, U> = T;"),
    ] {
        sources
            .bind_module(path, ModuleIdentity::root(package))
            .unwrap();
        sources
            .set(path, text.into(), SourceLayer::Overlay)
            .unwrap();
    }
    let snapshot = sources.snapshot();
    let input = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
    let owner = |package| analyze(with_alias(&snapshot, package));
    let left = owner("left");
    let versions = [ContextVersion(1), ContextVersion(2)];
    for (other, agreed) in [(owner("left"), true), (owner("right"), false)] {
        let views = [left.clone(), other];
        for snippets in [true, false] {
            let mut input_request = request(&views, &versions);
            input_request.client.completion_snippets = snippets;
            for (line, head) in source.lines().enumerate() {
                let at = Position::new(line as u32, head.find(';').unwrap() as u32);
                let list: CompletionList = from_value(
                    complete_request(input, &input_request, at, &Default::default()).unwrap(),
                )
                .unwrap();
                let mut matches = list.items.iter().filter(|item| item.label == "Parcel");
                if !agreed {
                    assert!(matches.next().is_none());
                    continue;
                }
                let item = matches.next().unwrap();
                assert!(matches.next().is_none());
                let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                    panic!()
                };
                assert_eq!(
                    edit.new_text,
                    if snippets { "Parcel<$1>$0" } else { "Parcel" }
                );
                assert_eq!(
                    item.additional_text_edits
                        .as_ref()
                        .map(|edits| edits[0].new_text.as_str()),
                    (line == 1).then_some("use dep::Parcel;\n")
                );
            }
        }
    }
}

#[test]
fn shared_routes_intersect_before_selecting_an_alias() {
    let mut sources = SourceDatabase::default();
    let source = "fn run() { fet(); }";
    for (path, package, text) in [
        ("/app.kgr", "app", source),
        ("/left.kgr", "left", "pub fn fetch() {}"),
        ("/right.kgr", "right", "pub fn fetch() {}"),
    ] {
        sources
            .bind_module(path, ModuleIdentity::root(package))
            .unwrap();
        sources
            .set(path, text.into(), SourceLayer::Overlay)
            .unwrap();
    }
    let snapshot = sources.snapshot();
    let file = snapshot.file(sources.file_id("/app.kgr").unwrap()).unwrap();
    let view = |alias: &str| {
        let app = PackageScope {
            dependency_aliases: [
                (alias.into(), PackageId::new("left")),
                ("shared".into(), PackageId::new("left")),
            ]
            .into(),
            ..Default::default()
        };
        analyze(
            snapshot.clone().with_packages(
                PackageEnvironment::from_projection(
                    [
                        (PackageId::new("app"), app),
                        (PackageId::new("left"), PackageScope::default()),
                        (PackageId::new("right"), PackageScope::default()),
                    ]
                    .into(),
                )
                .unwrap(),
            ),
        )
    };
    let views = [view("alpha"), view("beta")];
    let versions = [ContextVersion(1), ContextVersion(2)];
    let list: CompletionList = from_value(
        complete_request(
            file,
            &request(&views, &versions),
            Position::new(0, 14),
            &Default::default(),
        )
        .unwrap(),
    )
    .unwrap();
    let [item] = list
        .items
        .iter()
        .filter(|item| item.label == "fetch")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        item.additional_text_edits.as_ref().unwrap()[0].new_text,
        "use shared::fetch;\n"
    );
}

fn complete(input: &SourceFile, views: &[Arc<ProjectView>], cursor: Position) -> CompletionList {
    from_value(run(input, views, cursor, &Default::default()).unwrap()).unwrap()
}

fn analyze(snapshot: SourceSnapshot) -> Arc<ProjectView> {
    let cancel = CancellationToken::default();
    let snapshot = include_foundation(snapshot, &cancel).unwrap();
    Arc::new(SemanticDb::default().snapshot(snapshot, &cancel).unwrap())
}

fn with_alias(snapshot: &SourceSnapshot, dependency: &str) -> SourceSnapshot {
    let app = PackageScope {
        dependency_aliases: [("dep".into(), PackageId::new(dependency))].into(),
        ..PackageScope::default()
    };
    let packages = PackageEnvironment::from_projection(
        [
            (PackageId::new("app"), app),
            (PackageId::new("left"), PackageScope::default()),
            (PackageId::new("right"), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    snapshot.clone().with_packages(packages)
}
