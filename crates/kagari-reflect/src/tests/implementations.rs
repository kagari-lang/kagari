use crate::{Declarations, semantics::implementations::Origin};
use kagari_base::cancellation::CancellationToken;
use kagari_core_source::include_foundation;
use kagari_sema::{aggregates::traits::MethodDefault, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::language::Protocol;
use std::sync::Arc;

#[test]
fn trait_implementations_keep_derive_sites_and_default_placements() {
    let cancel = CancellationToken::default();
    let input = Arc::new(SourceFile::new(
        "root.kgr",
        include_str!("../../tests/fixtures/implementations.kgr"),
    ));
    let sources = include_foundation(SourceSnapshot::single_file(input.clone()), &cancel).unwrap();
    let view = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let selected =
        Declarations::for_package(&view, input.module_identity().package(), &cancel).unwrap();
    let checked = selected.signatures(&cancel).unwrap();
    let module = selected.modules().next().unwrap();
    let rows = checked.implementations(module, &cancel).unwrap();
    assert_eq!(rows.len(), 2);
    let mut written = None;
    let mut derived = None;
    for row in rows {
        match row.origin() {
            Origin::Written(item) => written = Some((row, item)),
            Origin::Derived {
                owner,
                protocol,
                site,
            } => derived = Some((row, owner, protocol, site)),
        }
    }
    let (written, item) = written.unwrap();
    assert_eq!(
        checked.definition(item, &cancel).unwrap(),
        &written.signature().id
    );
    let explicit = item.methods().next().unwrap();
    let contract = selected.items().find(|i| i.name() == Some("Read")).unwrap();
    let read_id = checked.definition(contract, &cancel).unwrap();
    for (declaration, id) in [(contract, read_id), (item, &written.signature().id)] {
        let output = declaration.associated_types().next().unwrap();
        let limit = declaration.associated_consts().next().unwrap();
        let type_id = checked.associated_type_definition(output, &cancel).unwrap();
        let const_id = checked.associated_const_definition(limit, &cancel).unwrap();
        assert_eq!(type_id.parent(), Some(id));
        assert_eq!(const_id.parent(), Some(id));
        assert_eq!(type_id.name(), Some("Output"));
        assert_eq!(const_id.name(), Some("LIMIT"));
    }
    let mut methods = written.methods(&cancel).unwrap().into_iter();
    let read = methods.next().unwrap();
    assert_eq!(read.slot.name(), Some("read"));
    assert_eq!(read.target, checked.definition(explicit, &cancel).unwrap());
    assert_eq!(read.default, None);
    let fallback = methods.next().unwrap();
    assert_eq!(fallback.slot.name(), Some("fallback"));
    assert_eq!(
        fallback.slot.parent(),
        Some(&written.signature().trait_type.declaration)
    );
    assert_eq!(fallback.target.parent(), Some(&written.signature().id));
    assert_eq!(fallback.default, Some(MethodDefault::Script));
    assert!(methods.next().is_none());

    let (derived, owner, protocol, site) = derived.unwrap();
    assert_eq!(owner.name(), Some("Key"));
    assert_eq!(protocol, Protocol::Debug);
    assert_eq!(site.file, input.id());
    assert_eq!(&input.text()[site.range.start..site.range.end], "Debug");
    assert_eq!(
        derived.signature().trait_type.declaration,
        Protocol::Debug.definition()
    );
    let debug = derived
        .methods(&cancel)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(debug.slot.name(), Some("debug"));
    assert_eq!(debug.target.parent(), Some(&derived.signature().id));
    assert_eq!(debug.default, None);
    assert!(view.modules().all(|m| m.checked_analysis().is_none()));
}
