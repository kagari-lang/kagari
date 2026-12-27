use super::*;
use crate::{
    db::SemanticDb,
    language::semantics::intrinsic_holds,
    tests::{edit_source, with_foundation_sources},
};
use kagari_core_source::packaged_modules;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

fn check_core(mutate_source: impl Fn(&mut String)) -> DiagnosticBuffer {
    let mut sources = with_foundation_sources(SourceSnapshot::default());
    for input in packaged_modules() {
        let mut text = input.text().to_owned();
        mutate_source(&mut text);
        if text != input.text() {
            (sources, _) = edit_source(&sources, input, |_| text);
        }
    }
    let snapshot = SemanticDb::default()
        .snapshot(sources, &Default::default())
        .unwrap();
    snapshot
        .modules()
        .flat_map(|file| {
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .cloned()
        })
        .collect()
}

#[test]
fn every_core_role_is_collected_from_source_and_has_a_checked_shape() {
    assert_eq!(LangRole::ALL.len(), 31);
    assert!(check_core(|_| {}).is_empty());
}

#[test]
fn index_set_requires_a_declared_implementation() {
    assert!(!Protocol::IndexSet.operator());
    assert!(!intrinsic_holds(
        Protocol::IndexSet,
        &Ty::builtin(BuiltinType::I32),
        None,
        &Default::default(),
        &Default::default(),
    ));
}

#[test]
fn missing_duplicate_unknown_and_malformed_roles_are_rejected() {
    for (from, to, reason) in [
        (
            "#[lang = \"eq\"]",
            "#[meta = \"eq\"]",
            "missing required role",
        ),
        (
            "#[lang = \"eq\"]",
            "#[lang = \"??\"]",
            "unknown reserved role",
        ),
        ("#[lang = \"eq\"]", "#[lang(\"eq\")] ", "expected #[lang"),
        (
            "#[lang = \"eq\"]",
            "#[lang = \"eq\"] pub const MISPLACED: i32 = 0;",
            "role requires a trait declaration",
        ),
    ] {
        let diagnostics = check_core(|source| *source = source.replace(from, to));
        assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { reason: actual, .. } if actual.contains(reason))), "{diagnostics:?}");
    }
    let diagnostics = check_core(|source| {
        *source = source.replace("#[lang = \"eq\"]", "#[lang = \"eq\"]\n#[lang = \"eq\"]")
    });
    assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { reason, .. } if reason == "duplicate role")), "{diagnostics:?}");
}

#[test]
fn malformed_sibling_header_preserves_the_parser_error_and_explains_role_rejection() {
    let diagnostics = check_core(|source| {
        if source.contains("pub trait Hash") {
            source.push_str("\ntrait Broken {");
        }
    });
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ExpectedBlockEnd)),
        "{diagnostics:?}"
    );
    assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "hash" && reason.contains("header"))), "{diagnostics:?}");
}

#[test]
fn incorrect_language_member_types_are_rejected() {
    let diagnostics = check_core(|source| {
        *source = source.replace("fn hash(self) -> i64;", "fn hash(self) -> i32;")
    });
    assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "hash" && reason.contains("member shapes"))), "{diagnostics:?}");
}

#[test]
fn incorrect_role_visibility_binders_parents_and_members_are_rejected() {
    for (from, to, role) in [
        ("pub trait Hash", "trait Hash", "hash"),
        ("pub trait Add<Rhs>", "pub trait Add<Rhs, Extra>", "add"),
        ("pub trait Eq: PartialEq", "pub trait Eq", "eq"),
        (
            "pub trait IndexSet<Key, Value>",
            "pub trait IndexSet<Key, Value, Extra>",
            "index_set",
        ),
        (
            "pub trait IndexSet<Key, Value>",
            "pub trait IndexSet<Value, Key>",
            "index_set",
        ),
        (": Index<Key, Output = Value>", ": Index<Key>", "index_set"),
        (
            ": Index<Key, Output = Value>",
            ": Index<Value, Output = Value>",
            "index_set",
        ),
        (
            ": Index<Key, Output = Value>",
            ": Index<Key, Output = Key>",
            "index_set",
        ),
        (
            "fn index_set(self, key: Key, value: Value);",
            "fn index_set(self, key: Key, value: Key);",
            "index_set",
        ),
        (
            "fn index_set(self, key: Key, value: Value);",
            "fn index_set(self, key: Key, value: Value) -> Value;",
            "index_set",
        ),
        (
            "fn next(self) -> Option<Self::Item>;",
            "fn before(self) {} fn next(self) -> Option<Self::Item>;",
            "iterator",
        ),
        (
            "fn iter(self) -> Self::Iter;",
            "fn iter(self) -> Self::Item;",
            "iterable",
        ),
        (
            "type Iter: Iterator<Item = Self::Item>;",
            "type Iter;",
            "iterable",
        ),
        (
            "type Iter: Iterator<Item = Self::Item>;",
            "type Iter: Iterator<Item = i32>;",
            "iterable",
        ),
        (
            "pub trait Iterable {",
            "pub trait Iterable { type Extra;",
            "iterable",
        ),
        (
            "pub trait PartialEq {",
            "pub trait PartialEq { type Extra<T>;",
            "partial_eq",
        ),
        ("Some(T),", "Some(T, T),", "Option"),
        ("Err(E),", "Err(T),", "Result"),
        ("pub enum Ordering", "enum Ordering", "Ordering"),
        (
            "fn hash(self) -> i64;",
            "fn hash(self, extra: i32) -> i64;",
            "hash",
        ),
        ("type Output;", "type Output; type Extra;", "add"),
        ("pub trait Try:", "trait Try:", "try"),
        ("type Residual;", "type Residual; type Extra;", "try"),
        (
            "pub trait FromResidual<R>",
            "pub trait FromResidual<R, Extra>",
            "from_residual",
        ),
        (
            "fn put(self, key: Self::Key, value: Self::Value);",
            "fn put(self, key: Self::Value, value: Self::Key);",
            "from_entries",
        ),
        (
            "pub trait FromRepeat: FromElements {",
            "pub trait FromRepeat: CollectionLiteral { type Element;",
            "from_repeat",
        ),
    ] {
        let diagnostics = check_core(|source| *source = source.replace(from, to));
        assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role: actual, .. } if actual == role)), "{diagnostics:?}");
    }
}

#[test]
fn canonical_module_identity_still_requires_the_complete_role_set() {
    let source = Arc::new(SourceFile::new_in_module(
        "memory://counterfeit.kgr",
        "#[lang = \"add\"] pub trait Add<Rhs> { type Output; fn add(self, rhs: Rhs) -> Self::Output; }",
        Protocol::Add.module(),
    ).unwrap());
    let id = source.id();
    let declared = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(source), &Default::default())
        .unwrap();
    let diagnostics = declared
        .module(id)
        .unwrap()
        .signature_diagnostics(&Default::default())
        .unwrap();
    assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "sub" && reason == "missing required role")), "{diagnostics:?}");
}

#[test]
fn application_traits_cannot_claim_roles() {
    let source = SourceFile::new(
        "memory://application-role.kgr",
        "#[lang = \"add\"] trait Add<Rhs> { type Output; fn add(self, rhs: Rhs) -> Self::Output; }",
    );
    let result = crate::analyze_source(&source).expect("installed declaration analysis");
    assert!(
        result.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic.kind,
            DiagnosticKind::InvalidLanguageRole { .. }
        ))
    );
}
