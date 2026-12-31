use std::num::NonZeroUsize;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::Patch,
    program::{CompactProgram, LocalKind},
    verify::{VerifiedCompactProgram, VerifyError},
    word::Opcode,
};
use kagari_exec::abi::representation::SlotType;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::code::{BodyIndex, PreparedFunc, Published, WatchType};

use super::{fresh, patch, verify};

const CLOSURES: &str = include_str!("../../../tests/fixtures/compact-kernel-closures.kgr");
const VALUES: &str = include_str!("../../../tests/fixtures/compact-frame-values.kgr");

fn authorize(draft: CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(draft, cancel)
        .unwrap()
        .authorize_dedicated_debug_homes(cancel)
        .unwrap()
}

fn watch<'a>(body: &'a PreparedFunc, name: &str, kind: LocalKind) -> &'a WatchType {
    let index = body
        .debug_locals()
        .iter()
        .position(|local| local.name == name && local.kind == kind)
        .unwrap();
    body.debug_local_type(index)
}

#[test]
fn cell_storage_survives_linking_but_authority_does_not_cross_the_wire() {
    let cancel = CancellationToken::default();
    let draft = fresh("closures.kgr", CLOSURES, &cancel);
    let make = draft
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("make"))
        .unwrap()
        .identity
        .clone();
    let trusted = authorize(draft, &cancel);
    let independent = verify(trusted.program().clone());
    for (product, editable) in [(trusted, true), (independent, false)] {
        let linked = Published::link(product, &cancel).unwrap();
        let slot = linked.function_ref(&make).unwrap();
        let factory = linked.revision.function(slot).unwrap();
        let op = factory
            .packed_instructions()
            .find(|op| op.opcode() == Opcode::MakeClosure)
            .unwrap();
        let closure = linked
            .revision
            .code
            .resolved(linked.revision.body_index(slot).unwrap())
            .child(BodyIndex::new(op.script_target()));
        for descriptor in [
            watch(factory, "total", LocalKind::Local),
            watch(closure.body.function(), "total", LocalKind::Capture),
        ] {
            assert_eq!(
                descriptor.storage,
                SlotType::Cell(Ty::builtin(BuiltinType::I32))
            );
            assert_eq!(descriptor.editable, editable);
        }
        let bias = watch(closure.body.function(), "bias", LocalKind::Capture);
        assert_eq!(bias.storage, SlotType::Value(Ty::builtin(BuiltinType::I32)));
        assert!(!bias.editable);
    }
}

#[test]
fn grants_are_specific_to_the_fresh_body_and_supported_storage() {
    let cancel = CancellationToken::default();
    let draft = fresh("values.kgr", VALUES, &cancel);
    let exercise = draft
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("exercise"))
        .unwrap()
        .identity
        .clone();
    let trusted = authorize(draft.clone(), &cancel);
    let rebuilt = authorize(draft.clone(), &cancel)
        .rebuild(
            Patch::default(),
            &Default::default(),
            NonZeroUsize::MIN,
            &cancel,
        )
        .unwrap();
    let mut forged = draft;
    for body in &mut forged.functions {
        for record in &mut body.debug.locals {
            record.mutable = true;
        }
    }
    for (product, editable) in [(trusted, true), (rebuilt, false), (verify(forged), false)] {
        let linked = Published::link(product, &cancel).unwrap();
        let slot = linked.function_ref(&exercise).unwrap();
        let body = linked.revision.function(slot).unwrap();
        let sum = watch(body, "sum", LocalKind::Local);
        assert_eq!(sum.storage, SlotType::Value(Ty::builtin(BuiltinType::I32)));
        assert_eq!(sum.editable, editable);
        assert!(!watch(body, "i", LocalKind::Parameter).editable);
        let current = watch(body, "current", LocalKind::Local);
        assert!(matches!(
            current.storage.semantic_type().kind(),
            TyKind::Enum(_)
        ));
        assert!(!current.editable);
        if editable {
            let changed = VALUES.replace("var sum = 0;", "var sum = 1;");
            let patch = patch::edit(&linked, "values.kgr", VALUES, &changed, &cancel);
            let replacement = patch.next.revision.function(slot).unwrap();
            assert_eq!(replacement.debug_locals(), body.debug_locals());
            assert!(!watch(replacement, "sum", LocalKind::Local).editable);
            assert!(watch(body, "sum", LocalKind::Local).editable);
        }
    }
}

#[test]
fn conflicting_slots_names_and_invalid_ranges_cannot_acquire_authority() {
    let cancel = CancellationToken::default();
    let draft = fresh("values.kgr", VALUES, &cancel);
    for conflict in ["home", "name", "interval"] {
        let mut program = draft.clone();
        let body = program
            .functions
            .iter_mut()
            .find(|body| body.identity.declaration.name() == Some("exercise"))
            .unwrap();
        let identity = body.identity.clone();
        let mut alias = body
            .debug
            .locals
            .iter()
            .find(|local| local.name == "sum")
            .unwrap()
            .clone();
        match conflict {
            "home" => alias.name = "alias".into(),
            "name" => {
                let parameter = body
                    .debug
                    .locals
                    .iter()
                    .find(|local| local.name == "i")
                    .unwrap();
                alias.slot = parameter.slot;
                alias.kind = parameter.kind;
                alias.depth = parameter.depth;
            }
            _ => alias.pcs.end = alias.pcs.start,
        }
        body.debug.locals.push(alias);
        let linked = Published::link(authorize(program, &cancel), &cancel).unwrap();
        let body = linked
            .revision
            .function(linked.function_ref(&identity).unwrap())
            .unwrap();
        assert_eq!(body.debug_locals().is_empty(), conflict == "interval");
        assert!(body.debug_local_types.iter().all(|home| !home.editable));
    }
    let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        verified.authorize_dedicated_debug_homes(&cancel),
        Err(VerifyError::Cancelled)
    ));
}
