use super::{EditPlan, empty_match, semantic_fixes};
use crate::{
    AnalyzerQueries,
    query_tests::{
        fixture_module, project_packages, set_fixture, with_foundation, with_standard_sources,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_sema::{
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceSnapshot},
};

use std::convert::identity;

const EMPTY: &str = include_str!("../../../tests/fixtures/lsp/match-arms.kgr");
const AGGREGATES: &str = include_str!("../../../tests/fixtures/lsp/actions-missing.kgr");

fn analyze(text: &str, assemble: fn(SourceSnapshot) -> SourceSnapshot) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
    let view = SemanticDb::default()
        .snapshot(assemble(sources.snapshot()), &Default::default())
        .unwrap();
    (view, file)
}

fn diagnostic_plan(view: &ProjectView, file: FileId, at: usize) -> Option<EditPlan> {
    let cancel = CancellationToken::default();
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    let diagnostic = diagnostics
        .iter()
        .find(|d| d.kind.code() == "E0301" && d.span.is_some_and(|s| s.start == at))
        .unwrap_or_else(|| panic!("expected E0301 at {at}: {diagnostics:?}"));
    let mut plans = semantic_fixes(
        view,
        view.source(file).unwrap(),
        diagnostic,
        Default::default(),
        &cancel,
    )
    .unwrap();
    assert!(plans.len() <= 1, "{plans:?}");
    plans.pop()
}

fn apply(text: &str, plan: &EditPlan) -> String {
    assert_eq!(plan.title, "Add missing match arms with TODOs");
    let mut fixed = text.to_owned();
    for edit in plan.edits.iter().rev() {
        fixed.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    fixed
}

fn check_calls(text: &str, count: usize, assemble: fn(SourceSnapshot) -> SourceSnapshot) {
    let (view, file) = analyze(text, assemble);
    let cancel = CancellationToken::default();
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{text}\n{diagnostics:?}");
    assert_eq!(text.matches("todo()").count(), count);
    for (at, _) in text.match_indices("todo()") {
        let target = view
            .queries()
            .definition_at(file, at, &cancel)
            .unwrap()
            .unwrap();
        let DeclarationId::Definition(id) = &target.id else {
            panic!("{target:?}")
        };
        assert_eq!(id.module(), &fixture_module("kagari-core", &["panic"]));
        assert_eq!(id.kind(), Some(DefinitionKind::Function));
        assert_eq!(id.name(), Some("todo"));
    }
}

#[test]
fn partial_payload_and_guard_coverage_keep_written_arms_and_applied_alias() {
    let suffix = "        Signal::Pair(..) => 2,\n        Signal::Hit { .. } => 3,\n        Signal::Done => 4,\n";
    let partial = AGGREGATES.replace(suffix, "");
    let expected = suffix
        .replace("=> 2", "=> todo()")
        .replace("=> 3", "=> todo()")
        .replace("=> 4", "=> todo()");
    let aliases = partial.replace("Signal<i32>", "Signal").replace(
        "use crate::events::Signal;",
        "type Other = crate::events::Signal<bool>;\ntype Signal = crate::events::Signal<i32>;",
    );
    for source in [partial, aliases] {
        let (view, file) = analyze(&source, with_standard_sources);
        let at = source.find("match input").unwrap() + "match ".len();
        let close = source.rfind("    }").unwrap();
        assert!(
            empty_match(
                &view,
                view.source(file).unwrap(),
                close,
                &Default::default()
            )
            .unwrap()
            .is_none()
        );
        let fixed = apply(&source, &diagnostic_plan(&view, file, at).unwrap());
        assert_eq!(
            fixed,
            format!("{}{expected}{}", &source[..close], &source[close..])
        );
        check_calls(&fixed, 3, with_standard_sources);
    }
}

#[test]
fn caret_selects_only_its_intact_empty_list_without_module_analysis() {
    let source = EMPTY.replace('\n', "\r\n");
    let (view, file) = analyze(&source, with_standard_sources);
    let caret = |at| {
        empty_match(&view, view.source(file).unwrap(), at, &Default::default())
            .unwrap()
            .and_then(|site| site.plan)
    };
    let first = source.find("match input {").unwrap() + "match input ".len();
    let last = source.rfind("{};").unwrap();
    for at in [
        first - 1,
        first,
        last,
        last + 2,
        source.find("fn other").unwrap(),
    ] {
        assert_eq!(caret(at), None, "at {at}");
    }
    let a = caret(first + 1).unwrap();
    let b = caret(last + 1).unwrap();
    assert!(view.module(file).unwrap().checked_analysis().is_none());
    assert_eq!(
        Some(&a),
        diagnostic_plan(&view, file, first - "input ".len()).as_ref()
    );
    assert_eq!(
        Some(&b),
        diagnostic_plan(&view, file, last - "input ".len()).as_ref()
    );
    let fixed = apply(&apply(&source, &b), &a);
    let multiline = concat!(
        "// Keep this note.\r\n",
        "        Event::Ready => todo(),\r\n",
        "        Event::Data(..) => todo(),\r\n",
        "        Event::Error { .. } => todo(),",
    );
    let inline =
        "{ Event::Ready => todo(), Event::Data(..) => todo(), Event::Error { .. } => todo() };";
    assert_eq!(
        fixed,
        source
            .replace("// Keep this note.", multiline)
            .replace("{};", inline)
    );
    check_calls(&fixed, 6, with_standard_sources);

    for broken in [source[..last + 1].to_owned(), source.replace("{};", "{,};")] {
        let (view, file) = analyze(&broken, with_standard_sources);
        assert!(
            empty_match(
                &view,
                view.source(file).unwrap(),
                last + 1,
                &Default::default()
            )
            .unwrap()
            .is_none()
        );
    }
}

fn both(text: &str, assemble: fn(SourceSnapshot) -> SourceSnapshot) -> Option<EditPlan> {
    let (view, file) = analyze(text, assemble);
    let at = text.find("match input {").unwrap() + "match ".len();
    let caret = empty_match(
        &view,
        view.source(file).unwrap(),
        at + "input {".len(),
        &Default::default(),
    )
    .unwrap()
    .expect("the complete empty list owns the caret")
    .plan;
    assert_eq!(caret, diagnostic_plan(&view, file, at));
    caret
}

#[test]
fn both_routes_require_core_and_respect_lexical_shadowing() {
    let single = EMPTY.split_once("fn other").unwrap().0;
    let shadow = single.replace("match input", "val todo = || 0; match input");
    for (source, assemble) in [
        (shadow.as_str(), with_standard_sources as fn(_) -> _),
        (single, with_foundation),
    ] {
        let fixed = apply(source, &both(source, assemble).unwrap());
        assert_eq!(fixed.matches("core::panic::todo()").count(), 3, "{fixed}");
        check_calls(&fixed, 3, assemble);
    }
    assert!(
        both(
            &shadow.replace("fn read(", "fn read<core>("),
            with_standard_sources
        )
        .is_none()
    );
    assert!(
        both(
            &shadow.replace("val todo", "val core = 1; val todo"),
            with_standard_sources
        )
        .is_none()
    );
    assert!(both(single, identity).is_none());
}

#[test]
fn inaccessible_enum_requires_a_visible_path() {
    let hidden = include_str!("../../../tests/fixtures/lsp/match-arms-hidden.kgr");
    assert!(both(hidden, with_standard_sources).is_none());
    let visible = hidden.replace("mod detail", "pub mod detail");
    let fixed = apply(&visible, &both(&visible, with_standard_sources).unwrap());
    assert!(
        fixed.contains("crate::api::detail::Event::Idle => todo()"),
        "{fixed}"
    );
    check_calls(&fixed, 1, with_standard_sources);
}

#[test]
fn large_enum_is_one_ordered_edit_not_a_truncated_completion_list() {
    let variants = (0..512)
        .map(|index| format!("V{index}"))
        .collect::<Vec<_>>();
    let source = format!(
        "enum E {{ {} }} fn f(input: E) {{ match input {{}}; }}",
        variants.join(", ")
    );
    let plan = both(&source, with_standard_sources).unwrap();
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    let arms = variants
        .iter()
        .map(|name| format!("E::{name} => todo()"))
        .collect::<Vec<_>>();
    assert_eq!(edit.text, format!(" {} ", arms.join(", ")));
    let (view, file) = analyze(&apply(&source, &plan), with_standard_sources);
    let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn identical_edits_on_the_same_enum_require_the_same_applied_type() {
    let mut sources = SourceDatabase::default();
    let source = EMPTY.replace("Event<i32>", "Event<dep::Item>");
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), &source);
    for (name, ty) in [("number", "i32"), ("flag", "bool")] {
        set_fixture(
            &mut sources,
            name,
            fixture_module(name, &[]),
            &format!("pub type Item = {ty};"),
        );
    }
    let [left, right] = ["number", "flag"].map(|package| {
        let view = SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &Default::default(),
            )
            .unwrap();
        let at = source.find("match input").unwrap() + "match ".len();
        let caret = empty_match(
            &view,
            view.source(file).unwrap(),
            at + "input {".len(),
            &Default::default(),
        )
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
        assert_eq!(Some(&caret), diagnostic_plan(&view, file, at).as_ref());
        caret
    });
    assert_eq!(left.edits, right.edits);
    assert_ne!(left.target, right.target);
}
