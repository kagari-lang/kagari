use super::{InferVar, InferVarKind, InferenceTable, VarSlot};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

fn fresh(table: &mut InferenceTable, kind: InferVarKind) -> Ty {
    let var = InferenceTable::allocate(&mut table.slots, kind);
    table.shallow_variable(var)
}

#[test]
fn later_constraints_resolve_nested_types_without_conflating_recovery() {
    let mut table = InferenceTable::default();
    let a = fresh(&mut table, InferVarKind::General);
    let b = fresh(&mut table, InferVarKind::General);
    let array = Ty::array(Box::new(b.clone()));
    let cancel = CancellationToken::default();
    assert_eq!(table.equate(&a, &array, &cancel), Ok(true));
    assert_eq!(table.equate(&b, &Ty::unknown(), &cancel), Ok(true));
    assert_eq!(table.deep_resolve(&b), b);
    let integer = Ty::builtin(BuiltinType::I32);
    assert_eq!(table.equate(&b, &integer, &cancel), Ok(true));
    assert_eq!(table.deep_resolve(&a), Ty::array(Box::new(integer)));
}

#[test]
fn recovering_callable_results_do_not_poison_inference_variables() {
    let mut table = InferenceTable::default();
    let variable = fresh(&mut table, InferVarKind::General);
    let cancel = CancellationToken::default();
    for recovery in [Ty::unknown(), Ty::error()] {
        let signature = Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(recovery),
        });
        assert_eq!(table.equate(&variable, &signature, &cancel), Ok(true));
        assert_eq!(table.deep_resolve(&variable), variable);
    }
    let signature = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(Ty::builtin(BuiltinType::I32)),
    });
    assert_eq!(table.equate(&variable, &signature, &cancel), Ok(true));
    assert_eq!(table.deep_resolve(&variable), signature);
}

#[test]
fn recursive_constraints_are_rejected_through_aliases_and_structured_bindings() {
    let mut table = InferenceTable::default();
    let [a, b, alias] = [(); 3].map(|()| fresh(&mut table, InferVarKind::General));
    let cancel = CancellationToken::default();
    assert_eq!(
        table.equate(&a, &Ty::tuple(vec![a.clone()]), &cancel),
        Ok(false)
    );
    assert_eq!(table.deep_resolve(&a), a);
    assert_eq!(
        table.equate(&a, &Ty::array(Box::new(alias.clone())), &cancel),
        Ok(true)
    );
    assert_eq!(table.equate(&b, &alias, &cancel), Ok(true));
    let revision = table.revision;
    assert_eq!(
        table.equate(&alias, &Ty::tuple(vec![a.clone()]), &cancel),
        Ok(false)
    );
    assert_eq!(table.revision, revision);
    let boolean = Ty::builtin(BuiltinType::Bool);
    assert_eq!(table.equate(&b, &boolean, &cancel), Ok(true));
    assert_eq!(table.deep_resolve(&a), Ty::array(Box::new(boolean)));
}

#[test]
fn structural_conflicts_keep_lifo_bindings_and_continue() {
    let mut table = InferenceTable::default();
    let [t, u] = [(); 2].map(|()| fresh(&mut table, InferVarKind::General));
    let i64 = Ty::builtin(BuiltinType::I64);
    let boolean = Ty::builtin(BuiltinType::Bool);
    let left = Ty::tuple(vec![u.clone(), t.clone(), t.clone()]);
    let right = Ty::tuple(vec![
        boolean.clone(),
        Ty::builtin(BuiltinType::I32),
        i64.clone(),
    ]);
    assert_eq!(
        table.equate(&left, &right, &CancellationToken::default()),
        Ok(false)
    );
    assert_eq!(table.deep_resolve(&t), i64);
    assert_eq!(table.deep_resolve(&u), boolean);
}

#[test]
fn aliased_defaults_keep_numeric_restrictions_and_divergence() {
    let mut table = InferenceTable::default();
    let [general, integer, diverging, float, also_diverging] = [
        InferVarKind::General,
        InferVarKind::Int,
        InferVarKind::General,
        InferVarKind::Float,
        InferVarKind::General,
    ]
    .map(|kind| fresh(&mut table, kind));
    let cancel = CancellationToken::default();
    table.defer_never(&general);
    table.defer_never(&diverging);
    assert_eq!(table.equate(&general, &integer, &cancel), Ok(true));
    assert_eq!(table.equate(&integer, &float, &cancel), Ok(false));
    // Marked divergence must survive even when the other class remains root.
    assert_eq!(table.equate(&also_diverging, &diverging, &cancel), Ok(true));
    assert!(table.apply_numeric_defaults());
    assert!(table.apply_never_defaults());
    assert_eq!(table.deep_resolve(&general), Ty::builtin(BuiltinType::I32));
    assert_eq!(table.deep_resolve(&float), Ty::builtin(BuiltinType::F64));
    assert_eq!(
        table.deep_resolve(&also_diverging),
        Ty::builtin(BuiltinType::Never)
    );
}

#[test]
fn projections_use_nested_solutions_but_do_not_infer_through_members() {
    let root = DefinitionId::root(ModuleIdentity::new("pkg", ["mod"]).unwrap()).unwrap();
    let declaration = root.child(DefinitionKind::Trait, "Trait", 0).unwrap();
    let member = declaration
        .child(DefinitionKind::TypeAlias, "Item", 0)
        .unwrap();
    let projection = |receiver| {
        Ty::new(TyKind::Projection {
            receiver: Box::new(receiver),
            interface: Box::new(NominalTy {
                declaration: declaration.clone(),
                arguments: vec![],
                associated_types: Default::default(),
            }),
            member: member.clone(),
            arguments: vec![],
        })
    };
    let mut table = InferenceTable::default();
    let receiver = fresh(&mut table, InferVarKind::General);
    let known = Ty::builtin(BuiltinType::I32);
    let left = projection(receiver.clone());
    let right = projection(known.clone());
    let cancel = CancellationToken::default();
    assert_eq!(table.equate(&left, &right, &cancel), Ok(false));
    assert_eq!(table.deep_resolve(&receiver), receiver);
    assert_eq!(table.equate(&receiver, &known, &cancel), Ok(true));
    assert_eq!(table.equate(&left, &right, &cancel), Ok(true));
}

#[test]
fn compression_does_not_signal_another_inference_round() {
    let mut table = InferenceTable::default();
    let [a, b, c, d] = [(); 4].map(|()| fresh(&mut table, InferVarKind::General));
    let cancel = CancellationToken::default();
    for (left, right) in [(&a, &b), (&c, &d), (&a, &c)] {
        assert_eq!(table.equate(left, right, &cancel), Ok(true));
    }
    let revision = table.revision;
    assert_eq!(table.equate(&d, &a, &cancel), Ok(true));
    assert_eq!(table.revision, revision);
    let id = InferVar::of(&d).unwrap();
    assert!(
        matches!(table.slots[id.index()], VarSlot::Link(parent) if Some(parent) == InferVar::of(&a))
    );
}

#[test]
fn cancelled_constraints_do_not_change_bindings() {
    let mut table = InferenceTable::default();
    let variable = fresh(&mut table, InferVarKind::General);
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        table.equate(&variable, &Ty::builtin(BuiltinType::I32), &cancel),
        Err(Cancelled)
    );
    assert_eq!(table.deep_resolve(&variable), variable);
    assert_eq!(table.revision, 0);
}
