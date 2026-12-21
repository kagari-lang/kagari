use super::*;
use crate::tests::{edit_source, insert_import_test_source};
use kagari_types::language::Protocol;

#[test]
fn derive_headers_own_their_parameters_and_bind_checked_core_members() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let id = insert_import_test_source(
        &mut sources,
        "keys",
        "use core::cmp::Eq; trait Hash {} #[derive(Hash, Eq, Debug, PartialEq)] struct Key<T: Eq> { val id: i32, }",
    );
    let view = query(&mut SemanticDb::default(), &sources);
    let file = view.module(id).unwrap();
    let diagnostics = file.signature_diagnostics(&cancel).unwrap();
    assert!(
        matches!(diagnostics, [d] if matches!(d.kind, DiagnosticKind::UnknownAttribute {..})),
        "{diagnostics:?}"
    );
    let declarations = file.signature_declarations(&cancel).unwrap();
    let aggregates = file.aggregates(&cancel).unwrap();
    let catalog = aggregates.scope(&cancel).unwrap();
    let ids = declarations.implementation_ids();
    assert_eq!(ids.len(), 4);
    for (id, (protocol, member)) in ids.iter().zip([
        (Protocol::Debug, Some("debug")),
        (Protocol::PartialEq, Some("eq")),
        (Protocol::Eq, None),
        (Protocol::Hash, Some("hash")),
    ]) {
        let row = catalog.implementation_signature(id).unwrap();
        assert_eq!(row.trait_type.declaration, protocol.definition());
        let param = &row.generic_params[0];
        assert_eq!(param.identity.owner.authored(), Some(id));
        assert_eq!(
            row.bounds[&param.as_type()][0].declaration,
            Protocol::Eq.definition()
        );
        assert_eq!(row.methods.len(), usize::from(member.is_some()));
        for (slot, target) in &row.methods {
            assert_eq!(slot.parent(), Some(&protocol.definition()));
            assert_eq!(target.parent(), Some(id));
            assert_eq!(target.name(), member);
            assert!(declarations.owns_definition(target));
            assert_eq!(
                catalog.implementation_method_target(row, slot),
                Some(target)
            );
        }
    }
}

#[test]
fn derive_rejects_an_incomplete_core_without_publishing_siblings_and_retries() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let id =
        insert_import_test_source(&mut sources, "keys", "#[derive(Debug, Hash)] struct Key {}");
    let core = with_foundation_sources(sources.snapshot());
    let provider = core.module(&Protocol::Hash.module()).unwrap();
    for (from, to) in [
        (r#"#[lang = "hash"]"#, ""),
        (
            r#"#[lang = "hash"]"#,
            r#"#[lang = "hash"] #[lang = "hash"]"#,
        ),
        ("fn hash(self) -> i64;", "fn hash(self) -> i32;"),
        ("pub trait Hash {", "pub trait Hash: Missing {"),
        ("fn hash(self) -> i64;", "fn hash(self -> i64;"),
        ("}", ""),
        (
            "fn hash(self) -> i64;",
            "fn hash(self) -> i64 where Self: Missing;",
        ),
    ] {
        let (invalid, _) = edit_source(&core, provider, |s| s.replace(from, to));
        let view = db.snapshot(invalid, &cancel).unwrap();
        let file = view.module(id).unwrap();
        let diagnostics = file.signature_diagnostics(&cancel).unwrap();
        assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidLanguageRole {role, ..} if role == "Hash") && d.span == Some(Span::new(16, 20))), "{diagnostics:?}");
        let catalog = file.aggregates(&cancel).unwrap();
        for id in file.declarations().implementation_ids() {
            assert!(catalog.implementation_signature(id).is_none());
        }
    }
    let retry = db.snapshot(core, &cancel).unwrap();
    let file = retry.module(id).unwrap();
    let catalog = file.aggregates(&cancel).unwrap();
    let ids = file.declarations().implementation_ids();
    assert_eq!(ids.len(), 2);
    for id in ids {
        assert!(catalog.implementation_signature(id).is_some());
    }
}
