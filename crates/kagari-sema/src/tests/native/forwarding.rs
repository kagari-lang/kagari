//! A qualified forwarding call must retain its trait and enclosing binders.
use crate::{db::SemanticDb, typeck::table::CallTarget};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::ty::{GenericParam, Ty};
use std::{slice, sync::Arc};

#[test]
fn qualified_forwarding_call_retains_its_binders() {
    let source = Arc::new(SourceFile::new(
        "forwarding.kgr",
        include_str!("../../../tests/fixtures/native/qualified-forwarding.kgr"),
    ));
    let id = source.id();
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(source), &cancel)
        .unwrap();
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    snapshot.check_program(id, &cancel).unwrap();
    let definitions = file.declarations();
    let root = definitions
        .source_root(file.source().module_identity())
        .unwrap();
    let child = |id, kind, name| definitions.member(id, kind, name, 0).unwrap().clone();
    let forward = child(root, DefinitionKind::Trait, "Forward");
    let reverse = child(root, DefinitionKind::Trait, "Reverse");
    let owner = child(root, DefinitionKind::Impl, "");
    let generic = |owner: DefinitionId, position| {
        Ty::parameter(GenericParam {
            owner: owner.into(),
            position,
        })
    };
    let s = generic(owner.clone(), 0);
    let d = generic(owner.clone(), 1);
    let m = generic(child(&owner, DefinitionKind::Method, "route").clone(), 0);
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let table = facts.typed.type_table();
    let (_, header, receiver, _, bounds, _) = table
        .signature_facts()
        .implementation_entries()
        .find(|(id, ..)| **id == owner)
        .unwrap();
    assert_eq!(
        (header.declaration.clone(), receiver),
        (reverse.clone(), &s)
    );
    assert_eq!(header.arguments.as_slice(), slice::from_ref(&d));
    assert_eq!(
        header.associated_types[&child(&reverse, DefinitionKind::AssociatedType, "Output")],
        d
    );
    let hir = &facts.lowered.module;
    let method = hir.headers.impls[0].methods[0].function;
    let body = hir.function_body(method).unwrap();
    let tail = hir.block(body).tail_expr().unwrap();
    let call = table.call_resolution(tail).unwrap();
    assert_eq!(table.protocol_receiver(tail), Some(&d));
    let CallTarget::TraitMethod { method, interface } = &call.target else {
        panic!("not an ordinary trait call: {call:?}")
    };
    assert_eq!(
        *method,
        child(&forward, DefinitionKind::Method, "route").clone()
    );
    assert_eq!(interface.declaration, forward.clone());
    assert_eq!(interface.arguments.as_slice(), slice::from_ref(&s));
    assert_eq!(bounds[&d].as_slice(), slice::from_ref(interface));
    assert!(call.receiver.is_none());
    let signature = call.signature.as_ref().unwrap();
    assert_eq!(signature.params, [s, m]);
    assert_eq!(signature.return_type, d);
}
