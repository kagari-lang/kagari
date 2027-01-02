use super::{SignatureInfo, signature_help_at};
use crate::query_tests::{project_packages, with_foundation};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/signature-calls.kgr");
const VALUES: &str = include_str!("../../../tests/fixtures/lsp/signature-values.kgr");
const GENERIC: &str = include_str!("../../../tests/fixtures/lsp/signature-generic.kgr");
const UNIT: &str = include_str!("../../../tests/fixtures/lsp/signature-generic-unit.kgr");

fn signatures(source: &str) -> impl Fn(usize) -> Option<SignatureInfo> {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("signature.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    move |cursor| {
        let result = signature_help_at(&view, file, cursor, &CancellationToken::default()).unwrap();
        assert!(view.module(file).unwrap().checked_analysis().is_none());
        result
    }
}

#[test]
fn open_generic_call_uses_the_declared_contract_without_inferred_arguments() {
    let cursor = SOURCE.find("generic(1)").unwrap() + "generic(".len();
    let signature = signatures(&SOURCE[..cursor])(cursor).unwrap();
    assert_eq!(signature.active_parameter, 0);
    assert_eq!(signature.label, "fn generic(value: T) -> T");
    let parameter = signature.parameters[0].label;
    assert_eq!(&signature.label[parameter.start..parameter.end], "value: T");
    assert_eq!(
        signatures(SOURCE)(cursor).unwrap().label,
        "fn generic(value: i32) -> i32"
    );
}

#[test]
fn partial_calls_keep_checked_components_and_fill_only_template_holes() {
    const PAIRS: &str = include_str!("../../../tests/fixtures/lsp/presentation-partial-pairs.kgr");
    let source = PAIRS
        .replace("pair(1)", "pair(1, )")
        .replace("project(1)", "project(1, )");
    let at = signatures(&source);
    let call = |anchor: &str| at(source.find(anchor).unwrap() + anchor.len()).unwrap();
    let pair = call("pair(1, ");
    assert_eq!(pair.active_parameter, 1);
    assert_eq!(pair.label, "fn pair(a: i32, b: B) -> (i32, B)");
    assert_eq!(call("pair(value").label, "fn pair(a: T, b: B) -> (T, B)");
    assert_eq!(call("pair(item").label, "fn pair(a: B, b: _) -> (B, _)");
    assert_eq!(
        call("pair(model::make()").label,
        "fn pair(a: _, b: B) -> (_, B)"
    );
    let project = call("project(1, ");
    let range = project.parameters[project.active_parameter].label;
    assert_eq!(&project.label[range.start..range.end], "rest: (i32, B)");
}

#[test]
fn nested_commas_and_trailing_trivia_select_the_outer_argument_slot() {
    let call = SOURCE.find("outer(inner(a, b), true)").unwrap();
    let outer_slot = call + "outer(inner(a, b), ".len();
    let unfinished = format!("mod child {{\n{}\n\n    ", &SOURCE[..outer_slot]);
    let signature = signatures(&unfinished)(unfinished.len()).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(
        signature.label,
        "fn outer(first: (i32, i32), flag: bool) -> (i32, i32)"
    );
    assert_eq!(
        signature.documentation.as_deref(),
        Some("Select the first pair.")
    );
    let labels = signature
        .parameters
        .iter()
        .map(|parameter| &signature.label[parameter.label.start..parameter.label.end])
        .collect::<Vec<_>>();
    assert_eq!(labels, ["first: (i32, i32)", "flag: bool"]);

    let missing = SOURCE.replacen("inner(a, b), true", "inner(a, b) true", 1);
    assert_eq!(
        signatures(&missing)(outer_slot - 1)
            .unwrap()
            .active_parameter,
        1
    );

    let inner_slot = call + "outer(inner(a, ".len();
    let complete = signatures(SOURCE);
    let signature = complete(inner_slot).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(signature.label, "fn inner(a: i32, b: i32) -> (i32, i32)");
    let after_call = call + "outer(inner(a, b), true)".len();
    assert!(complete(after_call).is_none());

    // Keep the outer target valid: an unresolved inner callee must not pick it.
    let unresolved = SOURCE.replacen("outer(inner(a, b)", "outer(other(a, b)", 1);
    assert!(signatures(&unresolved)(inner_slot).is_none());
}

#[test]
fn a_diverging_argument_keeps_the_named_declaration_visible() {
    let source = SOURCE.replace("generic(1)", "inner(loop {}, 1)");
    let cursor = source.find("inner(loop {}, ").unwrap() + "inner(loop {}, ".len();
    let signature = signatures(&source)(cursor).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(signature.label, "fn inner(a: i32, b: i32) -> (i32, i32)");
}

#[test]
fn trait_method_slots_omit_the_checked_receiver() {
    let source = include_str!("../../../tests/fixtures/native-signature-help.kgr");
    let cursor = source.find("verify(1)").unwrap() + "verify(".len();
    let signature = signatures(source)(cursor).unwrap();
    assert_eq!(signature.label, "fn verify(flag: bool) -> i32");
    assert_eq!(signature.parameters.len(), 1);
    assert_eq!(signature.active_parameter, 0);
}

#[test]
fn tuple_constructors_use_applied_payloads_and_keep_the_template_on_inference_failure() {
    let complete = signatures(VALUES);
    let after = |anchor: &str| VALUES.find(anchor).unwrap() + anchor.len();
    let some = after("= Some(");
    let open = signatures(&VALUES[..some])(some).unwrap();
    assert_eq!(open.label, "fn Some(T) -> Option<T>");
    assert_eq!(
        open.documentation.as_deref(),
        Some("Contains one value of type `T`.")
    );
    assert_eq!(
        complete(some + 1).unwrap().label,
        "fn Some(i32) -> Option<i32>"
    );
    assert_eq!(
        complete(after("= Ok(")).unwrap().label,
        "fn Ok(i32) -> Result<i32, bool>"
    );
    assert_eq!(
        complete(after("= Err(")).unwrap().label,
        "fn Err(bool) -> Result<i32, bool>"
    );
    let partial = VALUES.replace("_ok: Result<i32, bool>", "_ok");
    let cursor = partial.find("Ok(7)").unwrap() + "Ok(".len();
    assert_eq!(
        signatures(&partial)(cursor).unwrap().label,
        "fn Ok(i32) -> Result<i32, E>"
    );
    let outer = complete(after("Event::Pair(12, Some(true)")).unwrap();
    assert_eq!(outer.active_parameter, 1);
    assert_eq!(
        outer.label,
        "fn Pair(i32, Option<bool>) -> Event<i32, bool>"
    );
    let parameter = outer.parameters[1].label;
    assert_eq!(&outer.label[parameter.start..parameter.end], "Option<bool>");
}

#[test]
fn unit_and_named_variants_do_not_offer_positional_parameters() {
    for invalid in ["Event::Empty()", "Event::Named(12)"] {
        let source = VALUES.replace("Event::Pair(12, Some(true))", invalid);
        let cursor = source.find(invalid).unwrap() + invalid.find('(').unwrap() + 1;
        assert!(signatures(&source)(cursor).is_none(), "{invalid}");
    }
}

#[test]
fn function_values_and_callable_bounds_keep_each_explicit_argument() {
    let complete = signatures(VALUES);
    let inner = VALUES.find("f(1, true)").unwrap() + "f(1, ".len();
    let bound = complete(inner).unwrap();
    assert_eq!(bound.label, "fn(i32, bool) -> i32");
    assert_eq!(bound.active_parameter, 1);
    let value = complete(inner + "true), ".len()).unwrap();
    assert_eq!(value.label, "fn callback(i32, bool) -> i32");
    assert_eq!(value.active_parameter, 1);
}

fn after(source: &str, prefix: &str) -> usize {
    source
        .find(prefix)
        .unwrap_or_else(|| panic!("missing {prefix:?}"))
        + prefix.len()
}

fn check(info: Option<SignatureInfo>, label: &str, slot: usize) -> SignatureInfo {
    let info = info.unwrap_or_else(|| panic!("expected {label} at {slot}"));
    assert_eq!(info.label, label);
    assert_eq!(info.active_parameter, slot, "{label}");
    info
}

#[test]
fn trait_default_self_calls_keep_the_applied_supertrait_and_active_slot() {
    let source = include_str!("../../../tests/fixtures/lsp/trait-default-self.kgr");
    let at = signatures(source);
    let inner = check(at(after(source, "self.offset(")), "fn offset() -> i32", 0);
    assert!(inner.parameters.is_empty());
    let outer = check(
        at(after(source, "self.read(self.offset(), ")),
        "fn read(index: i32, enabled: bool) -> i32",
        1,
    );
    assert_eq!(
        outer.declaration.unwrap().range.start,
        source.find("read(self,").unwrap()
    );
    let slot = outer.parameters[outer.active_parameter].label;
    assert_eq!(&outer.label[slot.start..slot.end], "enabled: bool");
}

#[test]
fn declared_order_survives_alias_expansion_and_body_selection() {
    let at = signatures(GENERIC);
    let header = check(
        at(after(GENERIC, "value: Flip<bool, ")),
        "Flip<Failure, Value>",
        1,
    );
    assert_eq!(header.documentation.as_deref(), Some("Errors come first."));
    assert_eq!(
        header.declaration.unwrap().range.start,
        after(GENERIC, "type ")
    );
    assert_eq!(
        header
            .parameters
            .iter()
            .map(|p| &header.label[p.label.start..p.label.end])
            .collect::<Vec<_>>(),
        ["Failure", "Value"]
    );
    assert_eq!(at(after(GENERIC, "local: Flip<bool, ")), Some(header));
    let core = check(at(after(GENERIC, "result: Result<")), "Result<T, E>", 0);
    assert!(core.documentation.is_some());
    assert!(at(after(GENERIC, "type Flip<")).is_none());
    assert!(at(after(GENERIC, "fn pair<A, ")).is_none());
    check(
        at(after(GENERIC, "1 < ")),
        "fn pair(a: bool, b: bool) -> (bool, bool)",
        0,
    );
}

#[test]
fn written_slots_follow_separator_and_recovery_edges() {
    for (arguments, prefix, slot) in [
        ("<>", "<", 0),
        ("<, bool>", "<, ", 1),
        ("<i32 bool>", "<i32", 0),
        ("<i32 bool>", "<i32 ", 1),
    ] {
        let source = GENERIC.replace(
            "result: Result<i32, bool>",
            &format!("result: Result{arguments}"),
        );
        let cursor = after(&source, "result: Result") + prefix.len();
        check(signatures(&source)(cursor), "Result<T, E>", slot);
    }
    // A bare `i32 = value` would instead start an associated binding.
    let binding = GENERIC.replace("local: Flip<bool, i32>", "local: Flip<bool, i32");
    assert!(signatures(&binding)(after(&binding, "local: Flip<bool, i32 ")).is_none());
    let damaged = GENERIC.replace("local: Flip<bool, i32>", "local: Flip<bool, (i32) /*gap*/");
    let at = signatures(&damaged);
    let anchor = after(&damaged, "/*gap*/ ");
    check(at(anchor), "Flip<Failure, Value>", 1);
    assert!(at(anchor + 1).is_none());
    assert!(at(after(&damaged, "val saved")).is_none());
}

#[test]
fn open_applications_keep_the_name_before_the_closer_or_call_exists() {
    for (prefix, label, slot) in [
        ("result: Result<", "Result<T, E>", 0),
        ("result: Result<i32,", "Result<T, E>", 1),
        ("saved = pair::<", "pair<A, B>", 0),
        ("saved = pair::<i32,", "pair<A, B>", 1),
        ("nested = pair::<Result<i32,", "Result<T, E>", 1),
    ] {
        let unfinished = format!(
            "{} /* still typing */\n    ",
            &GENERIC[..after(GENERIC, prefix)]
        );
        check(signatures(&unfinished)(unfinished.len()), label, slot);
    }
}

#[test]
fn applied_path_becomes_a_call_without_reindexing_declared_slots() {
    let at = signatures(GENERIC);
    let saved = check(at(after(GENERIC, "saved = pair::<i32, ")), "pair<A, B>", 1);
    assert_eq!(saved.documentation.as_deref(), Some("Make a pair."));
    let comma = after(GENERIC, "called = pair::<i32");
    check(at(comma), "pair<A, B>", 0);
    assert_eq!(at(comma + 1), Some(saved.clone()));
    let close = after(GENERIC, "called = pair::<i32, bool");
    assert_eq!(at(close), Some(saved));
    assert!(at(close + 1).is_none());
    check(at(close + 2), "fn pair(a: i32, b: bool) -> (i32, bool)", 0);
    for arguments in [", bool", "_, bool"] {
        let source = GENERIC.replace(
            "called = pair::<i32, bool>",
            &format!("called = pair::<{arguments}>"),
        );
        let cursor = after(&source, "called = pair::<") + arguments.find("bool").unwrap();
        check(signatures(&source)(cursor), "pair<A, B>", 1);
    }
    let extra = GENERIC.replace("(1, true);", "(1, true, 2);");
    check(
        signatures(&extra)(after(&extra, "(1, true, ")),
        "fn pair(a: i32, b: bool) -> (i32, bool)",
        2,
    );
}

#[test]
fn grouped_callee_keeps_its_binders_during_recovery() {
    let source = GENERIC.replace("outer = pair(pair::<", "outer = pair((pair)::<");
    let cursor = after(&source, "outer = pair((pair)::<i32, ");
    let at = signatures(&source);
    let expected = check(at(after(&source, "called = pair::<i32, ")), "pair<A, B>", 1);
    assert_eq!(at(cursor), Some(expected));
    check(
        at(after(&source, "(pair)::<i32, bool>(1, ")),
        "fn pair(a: i32, b: bool) -> (i32, bool)",
        1,
    );
    check(signatures(&source[..cursor])(cursor), "pair<A, B>", 1);
    let missing = source.replace("(pair)::<i32, bool>", "(pair)::<i32, bool");
    check(signatures(&missing)(cursor), "pair<A, B>", 1);
    let nested = source.replace("(pair)::<", "((pair))::<");
    check(
        signatures(&nested)(after(&nested, "((pair))::<i32, ")),
        "pair<A, B>",
        1,
    );
    let unresolved = source.replace("(pair)::<", "(lost)::<");
    assert!(signatures(&unresolved)(cursor).is_none());
}

#[test]
fn nested_applications_mask_only_while_active_even_in_recovery() {
    let damaged = GENERIC.replace(
        "nested = pair::<Result<i32, bool>",
        "nested = pair::<Result<i32, >",
    );
    let at = signatures(&damaged);
    let inner = after(&damaged, "nested = pair::<Result<i32, ");
    check(at(inner), "Result<T, E>", 1);
    check(at(inner + 1), "pair<A, B>", 0);
    check(at(inner + 2), "pair<A, B>", 1);
    let at = signatures(GENERIC);
    check(
        at(after(GENERIC, "bool>, bool>(result, ")),
        "fn pair(a: Result<i32, bool>, b: bool) -> (Result<i32, bool>, bool)",
        1,
    );
    for (replacement, prefix) in [
        ("pair::<Unknown<i32>, bool>", "pair::<Unknown<"),
        ("other::<i32, bool>", "other::<"),
        ("pair::<i32, bool, i32>", "pair::<i32, bool, "),
        (
            "pair::<Item = Result<i32, bool>, bool>",
            "pair::<Item = Result<",
        ),
    ] {
        let source = GENERIC.replace(
            "outer = pair(pair::<i32, bool>",
            &format!("outer = pair({replacement}"),
        );
        let at = signatures(&source);
        let outer = after(&source, "outer = pair(");
        assert!(at(outer).unwrap().label.starts_with("fn pair("));
        assert!(at(outer + prefix.len()).is_none(), "{replacement}");
    }
}

#[test]
fn associated_bindings_end_positional_help_but_not_nested_types() {
    let source = GENERIC.replace(
        "Read<i32, bool, i32, Item = Result<i32, bool>>",
        "Read<i32, Item = Result<i32, bool>, bool>",
    );
    let at = signatures(&source);
    check(at(after(&source, "R: Read<")), "Read<A, B, C>", 0);
    assert!(at(after(&source, "R: Read<i32, ")).is_none());
    check(at(after(&source, "Item = Result<i32, ")), "Result<T, E>", 1);
    assert!(at(after(&source, "Item = Result<i32, bool>, ")).is_none());
}

#[test]
fn split_import_keeps_the_value_constructor_separate_from_type_and_fn() {
    let at = signatures(UNIT);
    let fresh = check(at(after(UNIT, "fresh = T::<")), "Tag<T>", 0);
    assert_eq!(
        fresh.declaration.unwrap().range.start,
        after(UNIT, "pub struct ")
    );
    assert_eq!(at(after(UNIT, "called = T::<")), Some(fresh.clone()));
    assert_eq!(
        at(after(UNIT, "direct = first::Tag::<")),
        Some(fresh.clone())
    );
    check(at(after(UNIT, "called = T::<i32>(")), "fn() -> i32", 0);
    let ty = check(at(after(UNIT, "for Tag<")), "Tag<T>", 0);
    assert_eq!(ty.declaration, fresh.declaration);
    assert_ne!(ty, fresh);
    let invalid = UNIT.replace("record: T", "record: T<i32>");
    assert!(signatures(&invalid)(after(&invalid, "record: T<")).is_none());
    let hidden = UNIT.replace("pub use super::first::*;", "");
    assert!(signatures(&hidden)(after(&hidden, "called = T::<")).is_none());
    let changed = UNIT.replace("super::first::*", "super::other::*");
    let retargeted = check(
        signatures(&changed)(after(&changed, "called = T::<")),
        "Tag<T>",
        0,
    );
    assert_eq!(
        retargeted.declaration.unwrap().range.start,
        changed.rfind("Tag<T>;").unwrap()
    );
}

#[test]
fn braced_construction_uses_the_type_side_of_a_split_import() {
    let source = UNIT
        .replace(
            "pub struct Tag {}",
            "pub struct Tag<Field> { val item: Field, }",
        )
        .replace("record: T", "record: T<i32>")
        .replace("val fresh = T::<i32>;", "val fresh = T::<i32> { item: 1 };");
    let at = signatures(&source);
    let record = check(at(after(&source, "record: T<")), "Tag<Field>", 0);
    assert_eq!(at(after(&source, "fresh = T::<")), Some(record));
    check(at(after(&source, "called = T::<")), "Tag<T>", 0);
}

#[test]
fn imported_function_paths_and_calls_respect_lexical_shadowing() {
    let at = signatures(UNIT);
    let function = check(at(after(UNIT, "callback = forward::<")), "carry<A>", 0);
    assert_eq!(
        function.declaration.unwrap().range.start,
        after(UNIT, "pub fn ")
    );
    assert_eq!(at(after(UNIT, "answer = forward::<")), Some(function));
    let source = UNIT.replace("val callback =", "val forward = 1; val callback =");
    let at = signatures(&source);
    assert!(at(after(&source, "callback = forward::<")).is_none());
    assert!(at(after(&source, "answer = forward::<")).is_none());
}

#[test]
fn selected_methods_use_only_their_own_binders() {
    let source = include_str!("../../../tests/fixtures/method-bounds-completion.kgr")
        .replace("ints.choose(1)", "ints.choose::<i32>(1)");
    let at = signatures(&source);
    let selected = check(at(after(&source, "ints.choose::<")), "choose<U>", 0);
    assert_eq!(
        selected.declaration.unwrap().range.start,
        source.find("choose<U>").unwrap()
    );
    assert_eq!(at(after(&source, "pending.choose::<")), Some(selected));
}

#[test]
fn callable_units_compare_applied_receivers_and_physical_providers() {
    const SHARED: &str = include_str!("../../../tests/fixtures/lsp/signature-generic-shared.kgr");
    const BACKEND: &str = include_str!("../../../tests/fixtures/lsp/signature-generic-backend.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut put =
        |path: &str, text: &str| sources.set(path, text.into(), SourceLayer::Base).unwrap();
    let left = put("a/backend.kgr", BACKEND);
    let right = put("b/backend.kgr", BACKEND);
    let caller = put("shared.kgr", SHARED);
    let cursor = after(SHARED, "Tag::<i32>(");
    let physical = sources.snapshot();
    let open = physical
        .replace_text(caller, SHARED[..cursor].into())
        .unwrap();
    for input in [physical, open] {
        let project = |root: &str, provider| {
            let selected = input
                .project_modules(
                    |file| {
                        if file.id() == caller {
                            Some(ModuleIdentity::root(root))
                        } else {
                            (file.id() == provider).then(|| ModuleIdentity::root("backend"))
                        }
                    },
                    Default::default(),
                    &cancel,
                )
                .unwrap();
            let view = SemanticDb::default()
                .snapshot(
                    project_packages(selected, &[(root, "backend", "backend")]),
                    &cancel,
                )
                .unwrap();
            let at = |offset| signature_help_at(&view, caller, offset, &cancel).unwrap();
            let generic = check(at(after(SHARED, "Tag::<i32")), "Tag<T>", 0);
            assert_eq!(generic.declaration.unwrap().file, provider);
            let call = check(at(cursor), "fn() -> i32", 0);
            let other = check(at(after(SHARED, "Tag::<bool>(")), "fn() -> i32", 0);
            (generic, call, other)
        };
        let a = project("alpha", left);
        assert_eq!(a, project("beta", left));
        let b = project("beta", right);
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1, "different physical providers");
        assert_ne!(a.1, a.2, "different applications of the same constructor");
    }
}

#[test]
fn equal_labels_and_physical_origins_do_not_erase_logical_ownership() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("shared.kgr", GENERIC.into(), SourceLayer::Base)
        .unwrap();
    let cancel = CancellationToken::default();
    let project = |name: &str| {
        let input = sources
            .snapshot()
            .project_modules(
                |_| Some(ModuleIdentity::root(name)),
                Default::default(),
                &cancel,
            )
            .unwrap();
        SemanticDb::default()
            .snapshot(with_foundation(input), &cancel)
            .unwrap()
    };
    let a = project("alpha");
    let same = project("alpha");
    let b = project("beta");
    for prefix in ["called = pair::<", "called = pair::<i32, bool>("] {
        let at = |view| {
            signature_help_at(view, file, after(GENERIC, prefix), &cancel)
                .unwrap()
                .unwrap()
        };
        let first = at(&a);
        assert_eq!(first, at(&same));
        let second = at(&b);
        assert_eq!(first.label, second.label);
        assert_eq!(first.declaration, second.declaration);
        assert_ne!(first, second);
    }
}
