use super::{CompletionKind, Insertion, analyze_with, with_standard_sources};
use crate::{
    AnalyzerQueries,
    ide::completion::{CompletionCandidate, CompletionList, CompletionRelevance},
};

use kagari_sema::declarations::DeclarationId;

const SOURCE: &str =
    include_str!("../../../../tests/fixtures/lsp/completion-unit-constructors.kgr");

fn menu(source: &str, at: usize) -> CompletionList {
    let (file, view) = analyze_with(source, with_standard_sources);
    view.queries()
        .completion(file, at, None, Default::default(), &Default::default())
        .unwrap()
        .unwrap()
}

fn only<'a>(list: &'a CompletionList, label: &str) -> &'a CompletionCandidate {
    let mut matches = list.candidates.iter().filter(|item| item.label == label);
    let item = matches.next().unwrap_or_else(|| panic!("missing {label}"));
    assert!(matches.next().is_none(), "duplicate {label}");
    item
}

#[test]
fn bare_values_and_patterns_preserve_the_application_and_nominal_target() {
    let cancel = Default::default();
    let (file, checked) = analyze_with(SOURCE, with_standard_sources);
    let diagnostics = checked.diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for (anchor, label, expected) in [
        ("called = ", "Token", None),
        ("explicit = ", "Tag", None),
        ("inferred: Tag<i32> = ", "Tag", Some("Tag<i32>")),
        ("wrapped: Option<Token> = Some(", "Token", Some("Token")),
        ("val saved = ", "Token", None),
        ("qualified = api::", "Token", None),
        ("match input {\n        Some(", "Token", Some("Token")),
        ("match tag {\n        ", "Tag", Some("Tag<i32>")),
        ("if val ", "Tag", Some("Tag<i32>")),
        ("if val Tag = tag {}\n    val ", "Tag", Some("Tag<i32>")),
        ("\n    for self::", "Tag", Some("Tag<i32>")),
        ("val api::", "Tag", Some("Tag<i32>")),
    ] {
        let start = SOURCE.find(anchor).unwrap() + anchor.len();
        let mut draft = SOURCE.to_owned();
        draft.replace_range(start + 2..start + label.len(), "");
        let list = menu(&draft, start + 2);
        let item = only(&list, label);
        assert_eq!(item.kind, CompletionKind::Struct, "{anchor}");
        assert_eq!(item.choice, Insertion::Plain, "{anchor}");
        if anchor == "explicit = " {
            assert_eq!(item.detail.as_deref(), Some("Tag<i32>"));
            assert!(!list.candidates.iter().any(|item| item.label == "Token"));
        }
        if let Some(ty) = expected {
            assert_eq!(item.relevance, CompletionRelevance::Expected, "{anchor}");
            assert_eq!(item.detail.as_deref(), Some(ty), "{anchor}");
        }
        draft.replace_range(
            list.replacement.start..list.replacement.end,
            item.insertion.as_ref().unwrap_or(&item.label),
        );
        assert_eq!(draft, SOURCE, "{anchor}");
        let target = checked
            .queries()
            .definition_at(file, start, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(item.declaration.as_ref(), Some(&target.id), "{anchor}");
        if anchor.starts_with("match") {
            let wrong = if label == "Token" { "Tag" } else { "Token" };
            assert!(!list.candidates.iter().any(|item| item.label == wrong));
        }
    }
}

#[test]
fn irrefutable_patterns_qualify_the_checked_value_even_when_type_differs() {
    let cancel = Default::default();
    let (file, checked) = analyze_with(SOURCE, with_standard_sources);
    for (pattern, prefix, label, declaration) in [
        ("val self::Token", "To", "Token", "Token;"),
        ("val self::Token", "Token", "Token", "Token;"),
        ("var (self::Tag", "Ta", "Tag", "Tag<T>"),
        ("for self::Tag", "Ta", "Tag", "Tag<T>"),
        ("for self::Tag", "", "Tag", "Tag<T>"),
    ] {
        let start = SOURCE.find(pattern).unwrap() + pattern.find("self::").unwrap();
        let mut draft = SOURCE.to_owned();
        draft.replace_range(start..start + "self::".len() + label.len(), prefix);
        let list = menu(&draft, start + prefix.len());
        let item = only(&list, label);
        assert_eq!(item.choice, Insertion::Plain);
        assert_eq!(item.relevance, CompletionRelevance::Expected);
        assert!(
            list.candidates
                .iter()
                .all(|item| item.kind != CompletionKind::Variant)
        );
        let edit = item.insertion.as_deref().unwrap();
        draft.replace_range(list.replacement.start..list.replacement.end, edit);
        assert_eq!(draft, SOURCE, "{pattern}");
        let target = checked
            .queries()
            .definition_at(file, start + "self::".len(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(item.declaration.as_ref(), Some(&target.id));
        assert_eq!(target.origin.range.start, SOURCE.find(declaration).unwrap());
    }
}

#[test]
fn irrefutable_patterns_need_a_known_matching_destination() {
    for pattern in [
        "val To;",
        "val To = missing;",
        "var To = by_type;",
        "for To in missing {}",
    ] {
        let draft = SOURCE.replace("val self::Token = by_value;", pattern);
        let list = menu(
            &draft,
            draft.find(pattern).unwrap() + pattern.find("To").unwrap() + 2,
        );
        assert!(
            !list
                .candidates
                .iter()
                .any(|item| item.label == "Token" || item.kind == CompletionKind::Variant),
            "{pattern}"
        );
    }
}

#[test]
fn local_shadowing_does_not_hide_types_braced_heads_or_associated_members() {
    // A conflicting parameter still binds during recovery, unlike a pattern.
    let source = SOURCE
        .replace("fn construct()", "fn construct(Token: Token)")
        .replace("stored: Token = saved", "stored: Token = Token");
    let (file, view) = analyze_with(&source, with_standard_sources);
    let at = |anchor: &str| {
        let offset = source.find(anchor).unwrap() + anchor.len();
        view.queries()
            .completion(file, offset, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap()
    };
    let stored = at("stored: Token = To");
    let local = only(&stored, "Token");
    assert_eq!(local.kind, CompletionKind::Binding);
    assert_eq!(
        local.origin.unwrap().range.start,
        source.find("Token: Token)").unwrap()
    );
    assert_eq!(
        only(&stored, "Marker").relevance,
        CompletionRelevance::Expected
    );
    for anchor in ["stored: To", "record = To", "fresh = To"] {
        assert_eq!(only(&at(anchor), "Token").kind, CompletionKind::Struct);
    }
    let members = at("fresh = Token::");
    assert_eq!(only(&members, "make").kind, CompletionKind::Method);
    assert!(!members.candidates.iter().any(|item| item.label == "Token"));
    let draft = SOURCE.replace("inferred: Tag<i32>", "inferred: Ta");
    let list = menu(
        &draft,
        draft.find("inferred: Ta").unwrap() + "inferred: Ta".len(),
    );
    assert_eq!(only(&list, "Tag").choice, Insertion::Apply(1));
}

#[test]
fn stronger_type_binding_does_not_replace_a_glob_constructor() {
    let (file, view) = analyze_with(SOURCE, with_standard_sources);
    for (anchor, label, declaration) in [
        ("by_value: api::Token = To", "Token", "Token;"),
        ("by_type: Token = To", "Token", "Token {}"),
        ("by_type: To", "Token", "Token {}"),
        ("from_glob: api::Tag<i32> = Ta", "Tag", "Tag<T>"),
        ("from_alias: Ta", "Tag", "Tag = Token"),
        ("from_alias: Tag = Ta", "Tag", "Tag = Token"),
    ] {
        let offset = SOURCE.find(anchor).unwrap() + anchor.len();
        let list = view
            .queries()
            .completion(file, offset, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap();

        let item = only(&list, label);
        assert_eq!(
            item.origin.unwrap().range.start,
            SOURCE.find(declaration).unwrap(),
            "{anchor}"
        );
    }
}

#[test]
fn written_type_arguments_filter_visible_and_auto_imported_constructors() {
    let labels = ["Tag", "Tally", "Tandem"];
    for (anchor, label) in [
        ("single = ", "Tag"),
        ("pair = ", "Tandem"),
        ("applied = ", "Tag"),
    ] {
        let start = SOURCE.find(anchor).unwrap() + anchor.len();
        let mut draft = SOURCE.to_owned();
        draft.replace_range(start + 2..start + label.len(), "");
        let visible = menu(&draft, start + 2);
        let in_scope: Vec<_> = visible
            .candidates
            .iter()
            .map(|item| item.label.as_str())
            .filter(|name| labels.contains(name))
            .collect();
        assert_eq!(in_scope, [label], "{anchor}");

        let draft = draft.replace("mod search {\n    use crate::api::*;", "mod search {");
        let imports = menu(&draft, draft.find(anchor).unwrap() + anchor.len() + 2);
        let routes: Vec<_> = imports
            .imports
            .iter()
            .filter(|route| labels.contains(&route.label.as_str()))
            .collect();
        let [route] = routes.as_slice() else {
            panic!("{anchor}: {routes:?}")
        };
        assert!(route.unit_constructor);
        assert_eq!(
            only(&visible, label).declaration.as_ref(),
            Some(&DeclarationId::Definition(route.target.clone())),
            "{anchor}"
        );
        assert_eq!(route.replacement, label);
        assert!(route.import.is_some());
    }
}

#[test]
fn constructor_details_hide_private_arguments_but_keep_the_checked_destination() {
    for anchor in ["value = Ta", "match value {\n        Ta"] {
        let list = menu(SOURCE, SOURCE.find(anchor).unwrap() + anchor.len());
        let item = only(&list, "Tag");
        assert_eq!(item.detail.as_deref(), Some("Tag<_>"), "{anchor}");
        assert_eq!(item.relevance, CompletionRelevance::Expected, "{anchor}");
        assert!(item.ty.as_ref().is_some_and(|ty| !ty.is_unresolved()));
    }
}

#[test]
fn shorthand_does_not_turn_a_field_binding_into_a_constructor_pattern() {
    let mut draft = SOURCE
        .replace("Packet { Token: _ }", "Packet { To }")
        .replace("Packet { Token: saved }", "Packet { To }");
    for anchor in ["\n        Packet { To", "val Packet { To"] {
        let at = draft.find(anchor).unwrap() + anchor.len();
        let list = menu(&draft, at);
        let field = only(&list, "Token");
        assert_eq!(field.kind, CompletionKind::Field);
        let edit = field.insertion.as_deref().unwrap();
        assert_eq!(edit, "Token: _");
        draft.replace_range(list.replacement.start..list.replacement.end, edit);
    }
    // Name the projection explicitly, then re-complete only its field label.
    draft = draft.replace("val Packet { Token: _ }", "val Packet { To: saved }");
    let at = draft.find("To: saved").unwrap() + 2;
    let list = menu(&draft, at);
    let field = only(&list, "Token");
    draft.replace_range(
        list.replacement.start..list.replacement.end,
        field.insertion.as_ref().unwrap_or(&field.label),
    );
    assert_eq!(draft, SOURCE);
    let (file, view) = analyze_with(&draft, with_standard_sources);
    let errors = view.diagnostics(file, &Default::default()).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    for (site, declaration) in [
        ("Token,\n    };", "Token;"),
        ("saved\n}", "saved } = packet"),
    ] {
        let offset = SOURCE.rfind(site).unwrap();
        let target = view
            .queries()
            .definition_at(file, offset, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(target.origin.range.start, SOURCE.find(declaration).unwrap());
    }
}
