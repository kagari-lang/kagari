//! Physical sources and edit application shared by the inverse local actions.

use super::{EditPlan, EditTarget, extract, inline, invert_if, local::Semantics, recheck};
use crate::{
    ide::{
        imports::SourceEdit,
        type_origins::tests::{APP, owners},
    },
    query_tests::{fixture_module, project_packages, set_fixture, with_foundation},
};
use kagari_base::span::Span;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{identity::FileId, source_database::SourceDatabase};
use std::iter;

pub(super) fn project(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    (view, file)
}

pub(super) fn checked(text: &str) -> (ProjectView, FileId) {
    let (view, file) = project(text);
    let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
    assert!(diagnostics.is_empty(), "{text}\n{diagnostics:?}");
    (view, file)
}

pub(super) fn select(text: &str, part: &str) -> Span {
    let start = text.find(part).unwrap();
    Span::new(start, start + part.len())
}

pub(super) fn apply_edits(text: &str, plan: &EditPlan) -> String {
    let mut result = text.to_owned();
    let mut next = usize::MAX;
    for edit in plan.edits.iter().rev() {
        assert!(edit.span.end <= next && edit.span.start < next);
        next = edit.span.start;
        result.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    result
}

const MOVEMENT: &str = include_str!("../../../tests/fixtures/lsp/local-movement.kgr");

#[test]
fn prepared_drafts_branch_independently_from_the_same_document() {
    let mut text = MOVEMENT.to_owned();
    text.extend(iter::repeat_n(
        ' ',
        recheck::DOCUMENT_BYTES - text.len() - 1,
    ));
    let (view, file) = project(&text);
    let cancel = Default::default();
    let mut drafts = recheck::prepare(&view, file, &cancel).unwrap();
    let insert = |value: &str| SourceEdit {
        span: Span::new(0, 0),
        text: value.into(),
    };
    let probe = drafts.edited(&[insert(" ")]).unwrap();
    assert!(drafts.edited(&[insert("  ")]).is_none());
    let final_view = drafts.edited(&[insert("\n")]).unwrap();
    let revision = |draft: &ProjectView| draft.source(file).unwrap().revision();
    assert_ne!(revision(&probe), revision(&final_view));
    assert_eq!(probe.source(file).unwrap().text(), format!(" {text}"));
    assert_eq!(final_view.source(file).unwrap().text(), format!("\n{text}"));
    assert_eq!(view.source(file).unwrap().text(), text);
    cancel.cancel();
    assert!(drafts.edited(&[insert(" ")]).is_none());
}

#[test]
fn rechecked_fragments_round_trip_without_publishing_the_draft() {
    let (view, file) = project(MOVEMENT);
    let source = view.source(file).unwrap();
    for part in [
        "identity(m.reset().tick()) + n",
        "m.reset().tick()",
        "m.reset()",
        "Meter { count: composed }",
        "initial.tick()",
        "\"result {result}\"",
        "-128i8",
    ] {
        let selection = select(MOVEMENT, part);
        let action = extract(&view, source, selection, &Default::default())
            .unwrap()
            .unwrap_or_else(|| panic!("{part}"));
        let Some(EditTarget::Local(evidence)) = &action.target else {
            panic!()
        };
        assert!(matches!(evidence.semantics, Semantics::Checked(_)));
        let edited = apply_edits(MOVEMENT, &action);
        assert_eq!(edited.matches(part).count(), MOVEMENT.matches(part).count());
        assert!(edited.contains(&format!("val extracted = {part};")));
        let (updated, file) = checked(&edited);
        let inverse = inline(
            &updated,
            updated.source(file).unwrap(),
            select(&edited, "extracted"),
            &Default::default(),
        )
        .unwrap()
        .unwrap_or_else(|| panic!("{part}"));
        assert_eq!(apply_edits(&edited, &inverse), MOVEMENT);
        assert_eq!(
            extract(&view, source, selection, &Default::default())
                .unwrap()
                .unwrap(),
            action
        );
    }
    assert!(view.module(file).unwrap().checked_analysis().is_none());
    assert_eq!(view.physical_sources().file(file).unwrap().text(), MOVEMENT);
}

#[test]
fn only_extract_can_skip_a_frozen_scalar_and_neither_action_crosses_effects() {
    let (view, file) = checked(MOVEMENT);
    let source = view.source(file).unwrap();
    let after = |prefix: &str, part: &str| {
        let start = select(MOVEMENT, &format!("{prefix}{part}")).start + prefix.len();
        extract(
            &view,
            source,
            Span::new(start, start + part.len()),
            &Default::default(),
        )
        .unwrap()
    };
    let action = after("pair(n, ", "m.tick()").unwrap();
    let edited = apply_edits(MOVEMENT, &action);
    assert!(edited.contains("val extracted = m.tick();\n    val first = pair(n, extracted);"));
    let (updated, id) = checked(&edited);
    assert_eq!(
        inline(
            &updated,
            updated.source(id).unwrap(),
            select(&edited, "extracted"),
            &Default::default()
        )
        .unwrap(),
        None
    );
    for prefix in [
        "pair(current, ",
        "m.count + ",
        "n / n + ",
        "enabled || ",
        "pair(m.tick(), ",
        "current += ",
        "|| ",
    ] {
        assert_eq!(after(prefix, "m.tick()"), None, "{prefix}");
    }
    assert_eq!(after("wide: i64 = ", "identity(3)"), None);
    assert_eq!(after("minimum = -", "128i8"), None);
}

#[test]
fn inline_restores_the_shadowed_receiver_and_groups_the_initializer() {
    let (view, file) = checked(MOVEMENT);
    for (binding, before, after) in [
        (
            "m = m.reset",
            "val m = m.reset();\n    m.tick()",
            "m.reset().tick()",
        ),
        (
            "product =",
            "val product = m.tick() + n;\n    product * n",
            "(m.tick() + n) * n",
        ),
    ] {
        let at = select(MOVEMENT, binding).start;
        let action = inline(
            &view,
            view.source(file).unwrap(),
            Span::new(at, at),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
        let edited = apply_edits(MOVEMENT, &action);
        assert_eq!(edited, MOVEMENT.replace(before, after));
        checked(&edited);
    }
}

#[test]
fn contextual_interface_coercion_is_not_an_independent_call() {
    let text = include_str!("../../../tests/fixtures/lsp/annotation-locals.kgr");
    let (view, file) = checked(text);
    let source = view.source(file).unwrap();
    let action = |prefix: &str| {
        let start = select(text, prefix).end;
        extract(
            &view,
            source,
            Span::new(start, start + "m::make()".len()),
            &Default::default(),
        )
        .unwrap()
    };
    assert!(action("val concrete = ").is_some());
    assert_eq!(action("val erased: Item = "), None);
}

#[test]
fn local_edits_agree_only_on_the_physical_type_providers_they_use() {
    let (file, [left, same, right]) = owners(APP);
    for (binding, prefix, value, agree) in [
        ("plain", "val plain = ", "keep(42)", true),
        ("token", "val token = ", "input", false),
        ("count", "val count = ", "keep::<dep::Count>(n)", false),
        // Only the destination depends on the provider.
        ("first", "val pair = (", "first", false),
        ("amount", "val annotated: dep::Count = ", "amount", false),
    ] {
        let start = select(APP, prefix).end;
        let selection = Span::new(start, start + value.len());
        assert_eq!(&APP[selection.start..selection.end], value);
        let actions = |view: &ProjectView| {
            let source = view.source(file).unwrap();
            let name = select(APP, binding);
            [
                extract(view, source, selection, &Default::default()),
                inline(view, source, name, &Default::default()),
            ]
            .map(|plan| plan.unwrap().unwrap_or_else(|| panic!("{binding}")))
        };
        let plans = actions(&left);
        assert_eq!(plans, actions(&same));
        for (a, b) in plans.into_iter().zip(actions(&right)) {
            assert_eq!(a.edits, b.edits);
            assert_eq!(a.target == b.target, agree, "{binding}: {}", a.title);
        }
    }
}

#[test]
fn swapped_fragments_keep_annotation_origins_only_inside_the_rewrite() {
    for (app, agree) in [
        (APP.to_owned(), false),
        (APP.replace("right: dep::Count", "right: i32"), true),
    ] {
        let (file, [left, same, right]) = owners(&app);
        let selection = select(&app, "if flag");
        let plan = |view: &ProjectView| {
            invert_if(
                view,
                view.source(file).unwrap(),
                selection,
                &Default::default(),
            )
            .unwrap()
            .unwrap()
        };
        let a = plan(&left);
        assert_eq!(a, plan(&same));
        let b = plan(&right);
        assert_eq!(a.edits, b.edits);
        assert_eq!(a.target == b.target, agree);
    }
}

#[test]
fn same_text_and_return_type_do_not_hide_a_changed_call_target() {
    let mut sources = SourceDatabase::default();
    let text = MOVEMENT
        .replace(
            "identity(m.reset().tick()) + n",
            "identity(dep::answer()) + n",
        )
        .replace("m.tick() + n", "m.tick() + dep::answer()");
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), &text);
    for package in ["a", "b"] {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            include_str!("../../../tests/fixtures/lsp/context-lib-before.kgr"),
        );
    }
    let action = |package, part| {
        let view = SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &Default::default(),
            )
            .unwrap();
        let mut selection = select(&text, part);
        if part.starts_with("m.tick()") {
            // Only the destination contains the disputed target.
            selection.end = selection.start + "m.tick()".len();
        }
        extract(
            &view,
            view.source(file).unwrap(),
            selection,
            &Default::default(),
        )
        .unwrap()
        .unwrap()
    };
    for part in [
        "identity(dep::answer())",
        "dep::answer()",
        "m.tick() + dep::answer()",
    ] {
        let a = action("a", part);
        let b = action("b", part);
        assert_eq!(a.edits, b.edits);
        assert_eq!(a.target, action("a", part).target);
        assert_ne!(a.target, b.target);
    }
}
