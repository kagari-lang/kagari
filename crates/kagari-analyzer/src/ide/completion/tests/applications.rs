use super::{Insertion, analyze, analyze_with, with_standard_sources};
use crate::AnalyzerQueries;

const PROJECTIONS: &str = include_str!("../../../../tests/fixtures/lsp/completion-projections.kgr");
const APPLICATIONS: &str =
    include_str!("../../../../tests/fixtures/lsp/completion-applications.kgr");

#[test]
fn explicit_receiver_arguments_select_variants_not_inherent_calls() {
    let cancel = Default::default();
    for (marked, label, detail) in [
        ("HashMap<i32, bool>::n¦", "new", None),
        (
            "HashMap::n¦ /* keep */ ::<i32, bool>()",
            "new",
            Some("fn() -> HashMap<K, V>"),
        ),
        (
            "Option<i32>::So¦(1)",
            "Some",
            Some("fn(i32) -> Option<i32>"),
        ),
    ] {
        let source = format!("use std::collections::HashMap; fn f() {{ val m = {marked}; }}");
        let at = source.find('¦').unwrap();
        let mut draft = source.replace('¦', "");
        let (file, view) = analyze_with(&draft, with_standard_sources);
        let list = view
            .queries()
            .completion(file, at, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let item = list.candidates.iter().find(|item| item.label == label);
        let replacement = if let Some(detail) = detail {
            let item = item.unwrap_or_else(|| panic!("{marked}"));
            assert_eq!(item.detail.as_deref(), Some(detail));
            assert_eq!(item.choice, Insertion::Plain);
            item.insertion.as_ref().unwrap_or(&item.label).as_str()
        } else {
            assert!(item.is_none(), "{marked}");
            "new()"
        };
        draft.replace_range(list.replacement.start..list.replacement.end, replacement);
        let (file, checked) = analyze_with(&draft, with_standard_sources);
        let diagnostics = checked.diagnostics(file, &cancel).unwrap();
        if let Some(item) = item {
            assert!(diagnostics.is_empty(), "{draft}: {diagnostics:?}");
            let target = checked
                .queries()
                .definition_at(file, list.replacement.start, &cancel)
                .unwrap()
                .unwrap();
            assert_eq!(item.declaration.as_ref(), Some(&target.id));
        } else {
            assert!(
                matches!(diagnostics.as_slice(), [error] if error.kind.code() == "E0205"),
                "{diagnostics:?}"
            );
        }
    }
}

#[test]
fn partial_binding_details_are_not_checked_candidate_types() {
    let source = include_str!("../../../../tests/fixtures/lsp/presentation-partial-pairs.kgr");
    let (file, view) = analyze(source);
    let list = view
        .queries()
        .completion(
            file,
            source.find("project(1)").unwrap(),
            None,
            Default::default(),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    for (label, detail) in [
        ("concrete", Some("(i32, _)")),
        ("generic", Some("(T, _)")),
        ("hidden", Some("(_, _)")),
        ("unknown", None),
    ] {
        let item = list
            .candidates
            .iter()
            .find(|item| item.label == label)
            .unwrap();
        assert_eq!(item.detail.as_deref(), detail, "{label}");
        assert!(item.ty.is_none());
        assert_eq!(item.choice, Insertion::Plain);
    }
}

#[test]
fn trait_default_self_completion_matches_checked_calls_without_an_impl() {
    let source = include_str!("../../../../tests/fixtures/lsp/trait-default-self.kgr");
    let cancel = Default::default();
    let (original, checked) = analyze(source);
    let diagnostics = checked.diagnostics(original, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let draft = source.replace("self.read(self.offset(), true)", "self.");
    let cursor = draft.find("self.").unwrap() + "self.".len();
    let (file, view) = analyze(&draft);
    let list = view
        .queries()
        .completion(file, cursor, None, Default::default(), &cancel)
        .unwrap()
        .unwrap();
    for (name, detail) in [
        ("offset", "fn() -> i32"),
        ("read", "fn(index: i32, enabled: bool) -> i32"),
    ] {
        let call = source.find(&format!("self.{name}")).unwrap() + "self.".len();
        let target = checked
            .queries()
            .definition_at(original, call, &cancel)
            .unwrap()
            .unwrap();
        let mut matches = list.candidates.iter().filter(|item| item.label == name);
        let item = matches
            .next()
            .unwrap_or_else(|| panic!("missing self.{name}"));
        assert!(matches.next().is_none(), "duplicate self.{name}");
        assert_eq!(item.declaration.as_ref(), Some(&target.id));
        assert_eq!(item.detail.as_deref(), Some(detail));
        assert!(item.trait_import.is_none());
    }
    assert!(!list.candidates.iter().any(|item| item.label == "write"));
}

#[test]
fn trait_default_callback_checks_both_argument_and_candidate_bounds() {
    let source = include_str!("../../../../tests/fixtures/lsp/trait-default-callback.kgr");
    let cancel = Default::default();
    let (file, view) = analyze(source);
    let cursor = source.find("apply(self, keep").unwrap() + "apply(self, keep".len();
    let list = view
        .queries()
        .completion(file, cursor, None, Default::default(), &cancel)
        .unwrap()
        .unwrap();
    let item = |label: &str| {
        list.candidates
            .iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    // The argument needs Allowed for fn(Self) -> Self; passing keep as a
    // value rather than invoking it also needs the candidate's T: Reader.
    assert_eq!(item("closure").detail.as_deref(), Some("fn(Self) -> Self"));
    assert_eq!(item("keep").choice, Insertion::Plain);
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn trait_default_imports_check_each_call_in_its_own_body() {
    let source = include_str!("../../../../tests/fixtures/lsp/trait-default-imports.kgr");
    let cancel = Default::default();
    let (original, checked) = analyze(source);
    let diagnostics = checked.diagnostics(original, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let risky = source.replace("extra::Safe as _", "extra::Risky as _");
    let (file, view) = analyze(&risky);
    let errors = view.diagnostics(file, &cancel).unwrap();
    assert!(
        matches!(errors.as_slice(), [error] if error.kind.code() == "E0112"
            && error.span.unwrap().start == risky.find("self.read()").unwrap()),
        "{errors:?}"
    );

    let draft = source.strip_prefix("use crate::extra::Safe as _;").unwrap();
    let routes = |text: &str| {
        let cursor = text.find("value.extend").unwrap() + "value.ext".len();
        let (file, view) = analyze(text);
        let list = view
            .queries()
            .completion(file, cursor, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let mut paths = list
            .candidates
            .iter()
            .filter(|item| item.label == "extend")
            .map(|item| item.trait_import.as_ref().unwrap().0.path.clone())
            .collect::<Vec<_>>();
        paths.sort();
        paths
    };
    // Both blankets apply to T. In existing(), Self: Reader makes Risky::read
    // ambiguous, but suggest()'s extra Self: Special must not rule out Safe.
    assert_eq!(
        routes(&draft.replace("self.read()", "0")),
        ["crate::extra::Risky", "crate::extra::Safe"]
    );
    assert_eq!(routes(draft), ["crate::extra::Safe"]);
    let constrained = draft.replace(
        "existing(self) -> i32",
        "existing(self) -> i32 where Self: Special",
    );
    assert!(routes(&constrained).is_empty());
}

#[test]
fn projection_members_follow_the_enclosing_binder() {
    let cancel = Default::default();
    let (original, control) = analyze(PROJECTIONS);
    let diagnostics = control.diagnostics(original, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let target = control
        .queries()
        .definition_at(original, PROJECTIONS.find("Item").unwrap(), &cancel)
        .unwrap()
        .unwrap();
    for (offset, _) in PROJECTIONS.match_indices("::Item") {
        let start = offset + "::".len();
        let at = if PROJECTIONS[..offset].ends_with("selected: <T as Read>") {
            start
        } else {
            start + 2
        };
        let mut draft = PROJECTIONS.to_owned();
        draft.replace_range(at..start + 4, "");
        let (file, view) = analyze(&draft);
        let list = view
            .queries()
            .completion(file, at, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let item = list
            .candidates
            .iter()
            .find(|i| i.label == "Item")
            .unwrap_or_else(|| panic!("{}", &draft[..at]));
        assert_eq!(item.declaration.as_ref(), Some(&target.id));
        draft.replace_range(
            list.replacement.start..list.replacement.end,
            item.insertion.as_ref().unwrap_or(&item.label),
        );
        assert_eq!(draft, PROJECTIONS);
        assert_eq!(
            control
                .queries()
                .definition_at(original, start, &cancel)
                .unwrap()
                .unwrap_or_else(|| panic!("no target: {}", &draft[..at]))
                .id,
            target.id
        );
    }
    let unbounded = PROJECTIONS
        .replace("T: Source", "T")
        .replace("T: Read", "T")
        .replace(" where T;", ";");
    let (file, view) = analyze(&unbounded);
    for (offset, _) in unbounded.match_indices("::Item") {
        let list = view
            .queries()
            .completion(file, offset + 4, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        assert!(!list.candidates.iter().any(|item| item.label == "Item"));
    }
}

#[test]
fn empty_type_paths_keep_their_enclosing_declaration() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-family.kgr");
    let cancel = Default::default();
    let (original, control) = analyze_with(source, with_standard_sources);
    let diagnostics = control.diagnostics(original, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for (start, name) in source.match_indices("Item<i32>") {
        let mut text = source.to_owned();
        text.replace_range(start..start + name.len(), "");
        let (file, view) = analyze_with(&text, with_standard_sources);
        let list = view
            .queries()
            .completion(file, start, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let item = list
            .candidates
            .iter()
            .find(|item| item.label == "Item")
            .unwrap_or_else(|| panic!("missing Item after {}", &text[..start]));
        assert_eq!(item.choice, Insertion::Apply(1));
        let target = control
            .queries()
            .definition_at(original, start, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(item.declaration.as_ref(), Some(&target.id));
    }
}

#[test]
fn projection_selection_uses_the_applied_declaring_bound() {
    for (bounds, path, found) in [
        ("Source", "T::It", true),
        ("Source", "<T as Read>::It", true),
        ("Source", "<T as Source>::It", false),
        ("R<i32> + R<bool>", "T::It", false),
        ("R<i32> + R<bool>", "<T as R<bool>>::It", true),
        ("R<i32>", "<T as R<bool>>::It", false),
        (
            "R<i32, Item = bool> + R<i32, Item = i32>",
            "<T as R<i32>>::It",
            false,
        ),
        ("Source + Read", "T::It", true),
        ("Read + R<i32>", "T::It", false),
    ] {
        let text = PROJECTIONS
            .replace("    val selected: <T as Read>::Item,\n", "")
            .replace("Shelf<T: Source>", &format!("Shelf<T: {bounds}>"))
            .replace("direct: T::Item", &format!("direct: {path}"));
        let at = text.find("direct: ").unwrap() + "direct: ".len() + path.len();
        let (file, view) = analyze(&text);
        let list = view
            .queries()
            .completion(file, at, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap();
        let mut matches = list.candidates.iter().filter(|item| item.label == "Item");
        let item = matches.next();
        assert_eq!(item.is_some(), found, "{bounds}: {path}");
        assert!(matches.next().is_none());
        let mut applied = text.clone();
        applied.insert_str(at, "em");
        let (file, control) = analyze(&applied);
        let target = control
            .queries()
            .definition_at(file, at, &Default::default())
            .unwrap();
        assert_eq!(
            item.and_then(|i| i.declaration.as_ref()),
            target.as_ref().map(|d| &d.id),
            "{bounds}: {path}"
        );
    }
}

#[test]
fn only_terminal_type_slots_request_arguments() {
    for (marked, label, arity) in [
        ("type X = Re¦;", "Result", 2),
        ("type Closed = Option<i32>; type X = Clo¦;", "Closed", 0),
        ("fn f() { val n = x < Op¦ > y; }", "Option", 0),
        ("struct S { val x: Op¦, val y: bool }", "Option", 1),
        ("struct S { val x: Vec<¦> }", "Option", 1),
        ("struct S { val x: Result<i32, ¦> }", "Vec", 1),
        ("struct S { val x: Ve¦::new() }", "Vec", 0),
        ("type X = Vec<Op¦<bool>>;", "Option", 0),
        ("fn f() -> Op¦ {}", "Option", 1),
        ("fn f(x: Result<i32, Op¦>) {}", "Option", 1),
        ("fn f(x: Result<¦, bool>) {}", "Option", 1),
        ("fn f() { val n: Op¦ = None; }", "Option", 1),
        ("fn f() { id::<Op¦>(); }", "Option", 1),
        ("trait Load<T> {} fn f<U: Lo¦>() {}", "Load", 1),
        (
            "trait Read { type Item<X>; } type A<T: Read> = T::It¦;",
            "Item",
            1,
        ),
        ("type X = Op¦ /* keep */ <i32>;", "Option", 0),
        ("type X = Re¦<i32, >;", "Result", 0),
        ("type X = Op¦::Item;", "Option", 0),
        ("fn f() { Op¦::Some(1); }", "Option", 0),
        ("fn f() { val n = Op¦; }", "Option", 0),
        ("fn f() { x < Op¦; }", "Option", 0),
        (
            "struct Box<T> { val x: T } fn f() { Bo¦ { x: 1 }; }",
            "Box",
            0,
        ),
        ("fn f<Option>(x: Op¦) {}", "Option", 0),
        (
            "mod m { pub struct Box<T> {} } use crate::m::Bo¦;",
            "Box",
            0,
        ),
    ] {
        let at = marked.find('¦').unwrap();
        let (file, view) = analyze_with(&marked.replace('¦', ""), with_standard_sources);
        let list = view
            .queries()
            .completion(file, at, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap_or_else(|| panic!("{marked}"));
        let item = list
            .candidates
            .iter()
            .find(|i| i.label == label)
            .unwrap_or_else(|| panic!("missing {label} in {marked}"));
        assert_eq!(
            item.choice,
            if arity == 0 {
                Insertion::Plain
            } else {
                Insertion::Apply(arity)
            },
            "{marked}"
        );
    }
}

#[test]
fn applied_field_types_have_the_declared_arguments() {
    let (file, view) = analyze_with(APPLICATIONS, with_standard_sources);
    let cancel = Default::default();
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let module = view.queries().module(file, &cancel).unwrap().unwrap();
    for (head, expected) in [
        ("items: ", "Vec<Option<i32>>"),
        ("result: ", "Result<i32, bool>"),
        ("renamed: ", "Pair<bool, bool>"),
        ("nested: ", "Pair<Pair<bool, bool>, i32>"),
    ] {
        let ty = module
            .type_at(APPLICATIONS.find(head).unwrap() + head.len())
            .unwrap();
        assert_eq!(
            view.module(file).unwrap().declarations().display_type(&ty),
            expected
        );
    }
}
