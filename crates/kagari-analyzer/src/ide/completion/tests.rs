use super::{CallParameters, CompletionKind};
use crate::{
    AnalyzerQueries,
    lexical_index::LexicalIndex,
    query_tests::{standard_documents, with_foundation, with_standard_sources},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_core_source::add_foundation;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_std_source::LIBRARY;

const ITEMS: &str = include_str!("../../../tests/fixtures/lsp/completion-items.kgr");
const SCOPE: &str = include_str!("../../../tests/fixtures/lsp/completion-scope.kgr");
const SCOPES: &str = include_str!("../../../tests/fixtures/lsp/completion-scope-depth.kgr");

#[test]
fn incomplete_nested_receiver_offers_accessible_fields_and_trait_methods() {
    let (file, view) = analyze(ITEMS);
    let queries = view.queries();
    let modifier = ITEMS.find("value struct").unwrap() + "value".len();
    let module = queries
        .completion(file, modifier, None, &Default::default())
        .unwrap()
        .unwrap();
    let keyword = module
        .candidates
        .iter()
        .find(|item| item.kind == CompletionKind::Keyword && item.label.starts_with("value"))
        .unwrap();
    let mut edited = ITEMS.to_owned();
    edited.replace_range(
        module.replacement.start..module.replacement.end,
        keyword.insertion.as_ref().unwrap_or(&keyword.label),
    );
    assert_eq!(edited, ITEMS);

    let cursor = ITEMS.find("container.items.").unwrap() + "container.items.".len();
    let list = queries
        .completion(file, cursor, None, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(list.replacement, Span::new(cursor, cursor));
    assert_eq!(
        list.candidates
            .iter()
            .map(|candidate| (candidate.label.as_str(), candidate.kind))
            .collect::<Vec<_>>(),
        [
            ("length", CompletionKind::Field),
            ("measure", CompletionKind::Method)
        ]
    );
    assert_eq!(list.candidates[0].detail.as_deref(), Some("i32"));
    for candidate in &list.candidates {
        let origin = candidate.origin.unwrap();
        assert_eq!(origin.file, file);
        assert_eq!(
            &ITEMS[origin.range.start..origin.range.end],
            candidate.label
        );
    }
}

#[test]
fn lexical_completion_uses_shadowing_prefix_and_cursor_context() {
    let (file, view) = analyze(SCOPE);
    let queries = view.queries();
    let start = SCOPE.find("candidate;").unwrap();
    let list = queries
        .completion(file, start, None, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        list.candidates
            .iter()
            .any(|it| it.label == "argument" && it.kind == CompletionKind::Binding)
    );
    assert!(
        list.candidates
            .iter()
            .any(|it| it.label == "val" && it.kind == CompletionKind::Keyword)
    );
    assert!(!list.candidates.iter().any(|it| it.label == "later"));

    let list = queries
        .completion(file, start + 4, None, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        list.replacement,
        Span::new(start, start + "candidate".len())
    );
    let candidate = list
        .candidates
        .iter()
        .find(|item| item.label == "candidate")
        .unwrap();
    assert_eq!(
        candidate.origin.unwrap().range.start,
        SCOPE.find("candidate = 1").unwrap()
    );

    let cursor = SCOPE.find("// candidate.").unwrap() + "// candidate.".len();
    assert!(
        queries
            .completion(file, cursor, None, &Default::default())
            .unwrap()
            .is_none()
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        queries.completion(file, cursor, None, &cancel),
        Err(AnalysisError::Cancelled)
    );
}

#[test]
fn recovered_scopes_keep_the_declaration_visible_before_the_edit() {
    for (input, expected) in [
        ("fn f(foo:i32) { val bar = fo¦", "foo:i32"),
        ("fn f(foo:i32) { val foo = fo¦ }", "foo:i32"),
        ("fn f(foo:i32) { val foo = ¦", "foo:i32"),
        ("fn f(foo:i32) { val bar = [foo; ¦", "foo:i32"),
        ("fn f(foo:i32) { val foo = foo;  ¦", "foo = foo"),
        ("mod m { fn f(foo:i32) { { val bar = foo; }  ¦", "foo:i32"),
        ("fn f(foo:i32) { for bar in ¦ {} }", "foo:i32"),
        ("fn f(foo:i32) { if val bar = fo¦", "foo:i32"),
        ("fn f(foo:i32) { while val bar = fo¦", "foo:i32"),
        ("fn f(bar:i32) { static val foo:i32 = ¦ 0; }", "foo:i32"),
        ("fn f(bar:i32) { static val foo:i32 = ¦", "foo:i32"),
        ("fn f(foo:i32) { static val seed:i32 = 0; ¦", "foo:i32"),
        ("fn f() { match Some(1) { Some(foo) if ¦", "foo)"),
        ("fn f() { match Some(1) { Some(foo) if fo¦", "foo)"),
        ("fn f() { match Some(1) { Some(foo) => ¦", "foo)"),
        (
            "fn f() { match Some(1) { Some(foo) => ¦ 1, _ => 2 } }",
            "foo)",
        ),
        ("fn f() { val g = |foo:i32| ¦ 1; }", "foo:i32"),
    ] {
        let cursor = input.find('¦').unwrap();
        let source = input.replace('¦', "");
        let (file, view) = analyze_with(&source, with_standard_sources);
        let list = view
            .queries()
            .completion(file, cursor, None, &Default::default())
            .unwrap()
            .unwrap();
        let bindings: Vec<_> = list
            .candidates
            .iter()
            .filter(|item| item.kind == CompletionKind::Binding)
            .map(|item| (item.label.as_str(), item.origin.unwrap().range.start))
            .collect();
        let mut visible = vec![("foo", source.find(expected).unwrap())];
        if let Some(seed) = source.find("seed:i32") {
            visible.push(("seed", seed));
        }
        assert_eq!(bindings, visible, "{input}");
    }
}

#[test]
fn auto_import_qualifies_shadowed_names_and_unstable_edit_positions() {
    for (marked, label) in [
        ("mod api { pub struct User {} } fn f<User>(x: Us¦", "User"),
        (
            "mod api { pub struct User {} } use crate::api::User; fn f<User>(x: Us¦",
            "User",
        ),
        ("mod api { pub struct i32 {} } fn f(x: i3¦2) {}", "i32"),
        (
            "mod api { pub fn fetch() {} } fn f(fetch:i32) { fn g() { fe¦",
            "fetch",
        ),
        (
            "mod api { pub fn fetch() {} pub fn get() {} } fn f() { fe¦; } use crate::api::{get};",
            "fetch",
        ),
    ] {
        let offset = marked.find('¦').unwrap();
        let (file, view) = analyze(&marked.replace('¦', ""));
        let list = view
            .queries()
            .completion(file, offset, None, &Default::default())
            .unwrap()
            .unwrap();
        let import = list
            .imports
            .iter()
            .find(|item| item.label == label)
            .unwrap();
        assert_eq!(
            import.replacement,
            format!("crate::api::{label}"),
            "{marked}"
        );
        assert_eq!(import.import, None);
    }
}

#[test]
fn module_names_binders_and_qualified_members_use_their_own_namespace() {
    let (file, view) = analyze_with(SCOPES, with_standard_sources);
    let queries = view.queries();
    let cancel = CancellationToken::default();
    let complete = |anchor: &str, delta| {
        let offset = SCOPES.find(anchor).unwrap() + delta;
        queries
            .completion(file, offset, None, &cancel)
            .unwrap()
            .unwrap()
    };
    let expression = complete("Some(count)", 0);
    let offered = |label, kind| {
        expression
            .candidates
            .iter()
            .any(|item| item.label == label && item.kind == kind)
    };
    for (name, kind) in [
        ("top", CompletionKind::Function),
        ("Double", CompletionKind::Binding),
        ("number", CompletionKind::Binding),
        ("Record", CompletionKind::Struct),
        ("Weight", CompletionKind::Const),
        ("LIMIT", CompletionKind::Const),
        ("Some", CompletionKind::Variant),
        ("Option", CompletionKind::Enum),
        ("None", CompletionKind::Variant),
        ("Result", CompletionKind::Enum),
        ("Ok", CompletionKind::Variant),
        ("Err", CompletionKind::Variant),
    ] {
        assert!(offered(name, kind), "missing {name}");
    }
    assert!(!offered("value", CompletionKind::Keyword));
    assert!(!offered("Double", CompletionKind::Function));
    assert!(!offered("hidden", CompletionKind::Function));

    let annotation = complete("parameter: Generic", "parameter: ".len());
    for name in ["Generic", "String", "Option"] {
        assert!(
            annotation.candidates.iter().any(|item| item.label == name),
            "{annotation:?}"
        );
    }
    assert!(!annotation.candidates.iter().any(|item| matches!(
        item.kind,
        CompletionKind::Binding | CompletionKind::Function | CompletionKind::Keyword
    )));

    let qualifier = complete("math::twice", "math::".len());
    assert!(
        qualifier
            .candidates
            .iter()
            .any(|item| item.label == "twice" && item.kind == CompletionKind::Function)
    );
    assert!(
        !qualifier
            .candidates
            .iter()
            .any(|item| item.label == "hidden")
    );
    assert!(!qualifier.allow_call);
    for (anchor, head, label, kind, detail, arguments) in [
        (
            "local = identity",
            "local = ",
            "identity",
            CompletionKind::Function,
            "fn(value: i32) -> i32",
            vec!["value".into()],
        ),
        (
            "SizedValue<i32>::same",
            "SizedValue<i32>::",
            "same",
            CompletionKind::Method,
            "fn(item: i32) -> i32",
            vec!["item".into()],
        ),
        (
            "<Reader as Read>::fallback",
            "<Reader as Read>::",
            "fallback",
            CompletionKind::Method,
            "fn() -> i32",
            vec![],
        ),
    ] {
        let list = complete(anchor, head.len());
        let mut matching = list
            .candidates
            .iter()
            .filter(|item| item.label == label && item.kind == kind);
        let candidate = matching
            .next()
            .unwrap_or_else(|| panic!("{anchor}: {list:?}"));
        assert!(
            matching.next().is_none(),
            "duplicate candidate for {anchor}"
        );
        assert_eq!(candidate.detail.as_deref(), Some(detail), "{anchor}");
        assert_eq!(
            candidate.parameters,
            Some(CallParameters::Named(arguments)),
            "{anchor}"
        );
    }
    for (anchor, head, label, kind) in [
        ("super::twice", "super::", "twice", CompletionKind::Function),
        ("crate::math", "crate::", "math", CompletionKind::Module),
        ("core::array", "core::", "array", CompletionKind::Module),
        (
            "f64::from_bits",
            "f64::",
            "from_bits",
            CompletionKind::Method,
        ),
        ("math::{Choice", "math::{", "Choice", CompletionKind::Enum),
        (
            "Reader::Output",
            "Reader::",
            "Output",
            CompletionKind::TypeAlias,
        ),
        (
            "Self::Output",
            "Self::",
            "Output",
            CompletionKind::TypeAlias,
        ),
        (
            "<Reader as Read>::Output",
            "<Reader as Read>::",
            "Output",
            CompletionKind::TypeAlias,
        ),
        (
            "SizedValue<i32>::MAX_SIZE",
            "SizedValue<i32>::",
            "MAX_SIZE",
            CompletionKind::Const,
        ),
    ] {
        let list = complete(anchor, head.len());
        assert!(
            list.candidates
                .iter()
                .any(|item| item.label == label && item.kind == kind),
            "{anchor}: {list:?}"
        );
    }
    let member = complete("Choice::oNe", "Choice::oN".len());
    assert_eq!(
        member
            .candidates
            .iter()
            .map(|item| (item.label.as_str(), item.kind))
            .collect::<Vec<_>>(),
        [
            ("One", CompletionKind::Variant),
            ("Two", CompletionKind::Variant)
        ]
    );
    let start = SCOPES.find("oNe").unwrap();
    assert_eq!(member.replacement, Span::new(start, start + "oNe".len()));

    let source = view.physical_sources().file(file).unwrap();
    let index =
        LexicalIndex::update(None, &SourceSnapshot::single_file(source.clone()), &cancel).unwrap();
    let offset = SCOPES.find("ROM_F").unwrap() + "ROM_F".len();
    let unfiltered = queries
        .completion(file, offset, None, &cancel)
        .unwrap()
        .unwrap();
    let indexed = queries
        .completion(file, offset, Some(&index), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(indexed.imports, unfiltered.imports);
    let import = indexed
        .imports
        .iter()
        .find(|item| item.path == "core::array::from_fn")
        .expect("unimported foundation function absent from the physical index");
    assert_eq!(import.label, "from_fn");
    assert!(
        import
            .import
            .as_ref()
            .is_some_and(|edit| edit.text.contains("use core::array::from_fn;"))
    );
    let (core_file, foundation) = analyze(SCOPES);
    let (std_file, standard) = analyze_with(SCOPES, |source| {
        let packages = source.package_ids();
        let mut assembly = source.assembly();
        add_foundation(&mut assembly);
        assembly.add_files(standard_documents().iter().cloned());
        assembly.add_aliases(&packages, LIBRARY.aliases());
        assembly.finish(&Default::default()).unwrap()
    });
    let standard_input = standard.physical_sources().file(std_file).unwrap();
    let standard_index = LexicalIndex::update(
        None,
        &SourceSnapshot::single_file(standard_input.clone()),
        &cancel,
    )
    .unwrap();
    for ty in ["vector: vec", "middle: ec"] {
        let offset = SCOPES.find(ty).unwrap() + ty.len();
        let find_imports = |lexical| {
            standard
                .queries()
                .completion(std_file, offset, lexical, &cancel)
                .unwrap()
                .unwrap()
                .imports
        };
        let baseline = find_imports(None);
        assert_eq!(find_imports(Some(&standard_index)), baseline);
        assert_eq!(
            baseline
                .iter()
                .filter(|suggestion| suggestion.label == "Vec")
                .count(),
            1
        );
        assert!(
            !foundation
                .queries()
                .completion(core_file, offset, None, &cancel)
                .unwrap()
                .unwrap()
                .imports
                .iter()
                .any(|suggestion| suggestion.label == "Vec")
        );
    }
}

fn analyze(text: &str) -> (FileId, ProjectView) {
    analyze_with(text, with_foundation)
}

#[test]
fn source_revision_controls_import_exclusion() {
    const ROOT: &str = include_str!("../../../tests/fixtures/lsp/actions-completion.kgr");
    const API: &str = include_str!("../../../tests/fixtures/lsp/actions-api.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let module = ModuleIdentity::root("completion-index");
    let path = "/completion-index/root.kgr";
    let provider = "/completion-index/api.kgr";
    sources.bind_module(path, module.clone()).unwrap();
    sources
        .bind_module(provider, module.child("api").unwrap())
        .unwrap();
    let file = sources
        .set(path, ROOT.into(), SourceLayer::Overlay)
        .unwrap();
    sources
        .set(provider, String::new(), SourceLayer::Overlay)
        .unwrap();
    let stale = LexicalIndex::update(None, &sources.snapshot(), &cancel).unwrap();
    sources
        .set(provider, API.into(), SourceLayer::Overlay)
        .unwrap();
    let physical = sources.snapshot();
    let current = LexicalIndex::update(Some(&stale), &physical, &cancel).unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(physical), &cancel)
        .unwrap();
    let byte = ROOT.find("hel()").unwrap() + "hel".len();
    let imports = |lexical| {
        view.queries()
            .completion(file, byte, lexical, &cancel)
            .unwrap()
            .unwrap()
            .imports
    };
    let unfiltered = imports(None);
    assert_eq!(
        unfiltered
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>(),
        ["crate::api::helper"]
    );
    assert_eq!(imports(Some(&stale)), unfiltered);
    assert_eq!(imports(Some(&current)), unfiltered);
}

fn analyze_with(
    text: &str,
    assemble: fn(SourceSnapshot) -> SourceSnapshot,
) -> (FileId, ProjectView) {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("completion.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(assemble(sources.snapshot()), &Default::default())
        .unwrap();
    (file, view)
}

mod patterns;
mod postfix;
mod slots;
