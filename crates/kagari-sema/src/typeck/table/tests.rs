//! Test-only comparison after validating and normalizing local node identities.

use crate::typeck::table::{CallTarget, TypeTable};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::hir::ids::{BodyOwner, FieldOwner, FunctionId, HirOwner, LoweringId, StructId};
use kagari_hir::test_support::{expr_id, field_id};
use kagari_types::ty::{NominalTy, Ty};
use std::mem;

impl TypeTable {
    pub(crate) fn assert_same_source_facts(
        &self,
        other: &Self,

        arena: LoweringId,
        other_arena: LoweringId,
    ) {
        let this = self;
        // Fresh analysis must have different local identities. Compare slot facts
        // only after checking every key/receiver belongs to its actual lowering.
        fn normalized(table: &TypeTable, from: LoweringId, to: LoweringId) -> TypeTable {
            let mut result = table.clone();
            assert!(result.bodies.arena.is_none_or(|owner| owner == from));
            result.bodies.arena = result.bodies.arena.map(|_| to);
            let signature = result.signature_mut();
            signature.field_types = mem::take(&mut signature.field_types)
                .into_iter()
                .map(|(id, fact)| {
                    assert_eq!(id.arena(), from, "foreign field key");
                    (field_id(to, id.owner(), id.slot()), fact)
                })
                .collect();
            assert!(signature.arena.is_none_or(|owner| owner == from));
            signature.arena = signature.arena.map(|_| to);
            result
        }

        assert_eq!(
            normalized(this, arena, other_arena),
            normalized(other, other_arena, other_arena)
        );
    }
}

#[test]
fn body_references_include_coexisting_facts_but_skip_signature_fields() {
    let root = DefinitionId::root(ModuleIdentity::new("pkg", ["module"]).unwrap()).unwrap();
    let signature = root.child(DefinitionKind::Struct, "FieldType", 0).unwrap();
    let receiver = root.child(DefinitionKind::Struct, "Receiver", 0).unwrap();
    let callee = root
        .child(DefinitionKind::Function, "operation", 0)
        .unwrap();
    let nominal = |declaration| {
        Ty::structure(NominalTy {
            declaration,
            arguments: Vec::new(),
            associated_types: Default::default(),
        })
    };
    let arena = LoweringId::default();
    let field = field_id(arena, FieldOwner::Struct(StructId::new(0)), 0);
    let expr = expr_id(
        arena,
        HirOwner::Body(BodyOwner::Function(FunctionId::new(0))),
        0,
    );
    let mut table = TypeTable::default();
    table.insert_field_type(field, nominal(signature.clone()));
    table.insert_call(expr, CallTarget::SourceFunction(callee.clone()), None);
    table.insert_protocol_receiver(expr, nominal(receiver.clone()));

    assert_eq!(
        table.signature_facts().field_type(field),
        Some(nominal(signature))
    );
    assert_eq!(
        table.call_resolution(expr).unwrap().target,
        CallTarget::SourceFunction(callee.clone())
    );
    assert_eq!(
        table.protocol_receiver(expr),
        Some(&nominal(receiver.clone()))
    );

    let mut references = Vec::new();
    table
        .visit_body_definition_ids(
            |id| {
                references.push(id.clone());
                Ok(())
            },
            &CancellationToken::default(),
        )
        .unwrap();
    assert_eq!(references.len(), 2);
    assert!(references.contains(&callee));
    assert!(references.contains(&receiver));

    table.insert_expr(expr, Ty::error());
    let sibling = expr_id(
        arena,
        HirOwner::Body(BodyOwner::Function(FunctionId::new(1))),
        expr.index(),
    );
    let foreign = expr_id(LoweringId::default(), expr.owner(), expr.index());
    assert_eq!(table.expr_type(expr), Some(Ty::error()));
    for unowned in [sibling, foreign] {
        assert_eq!(table.expr_type(unowned), None);
        assert!(table.call_resolution(unowned).is_none());
        assert!(table.protocol_receiver(unowned).is_none());
    }
}
