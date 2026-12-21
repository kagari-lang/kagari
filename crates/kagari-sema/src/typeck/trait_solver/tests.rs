use super::{BoundScope, ProofGoal, ScopeKind, TraitGoal, TraitSolver, query};
use crate::{
    aggregates::{
        AggregateCatalog, CatalogView,
        implementations::{
            ImplementationSearchError, ImplementationSearchLimits,
            search::{
                BoundCheck, ProjectionFailure, ProjectionOutcome, ProofOutcome, RootSearch,
                SearchCost, SelectionOutcome,
            },
        },
    },
    language::semantics::ProtocolSemantics,
    tests::{analyze_with_foundation, analyze_with_standard, common},
    typeck::GenericBounds,
    types::NominalTyExt,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_source::source::SourceFile;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

mod properties;

fn blanket_catalog() -> AggregateCatalog {
    let source = SourceFile::new(
        "blanket-header.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/blanket-header.kgr"),
    );
    analyze_with_standard(&source)
        .unwrap()
        .into_checked()
        .unwrap()
        .aggregates
}

fn core_catalog() -> AggregateCatalog {
    let source = SourceFile::new(
        "core-traits.kgr",
        include_str!("../../../tests/fixtures/analysis/external/core_traits.kgr"),
    );
    analyze_with_foundation(&source)
        .unwrap()
        .into_checked()
        .unwrap()
        .aggregates
}

fn application(catalog: &CatalogView<'_>, name: &str, arguments: Vec<Ty>) -> NominalTy {
    let declaration = catalog
        .traits()
        .find(|contract| contract.declaration.name == name)
        .unwrap();
    NominalTy {
        declaration: declaration.id.clone(),
        arguments,
        associated_types: Default::default(),
    }
}

fn open_core_parameter(catalog: &CatalogView<'_>) -> Ty {
    let from_residual = Protocol::FromResidual.nominal(catalog).unwrap();
    catalog
        .trait_(&from_residual.declaration)
        .unwrap()
        .generic_params[0]
        .as_type()
}

fn scope(receiver: &Ty, bounds: Vec<NominalTy>) -> BoundScope {
    BoundScope(
        [(receiver.clone(), bounds)]
            .into_iter()
            .collect::<GenericBounds>()
            .into(),
    )
}

fn limits(max_checks: usize, max_depth: usize) -> ImplementationSearchLimits {
    ImplementationSearchLimits {
        max_checks,
        max_depth,
    }
}

fn projection(receiver: &Ty, interface: &NominalTy, member: &DefinitionId) -> Ty {
    Ty::new(TyKind::Projection {
        receiver: Box::new(receiver.clone()),
        interface: Box::new(interface.clone()),
        member: member.clone(),
        arguments: vec![],
    })
}

#[test]
fn assumption_proof_stays_separate_from_selection_and_empty_scope() {
    let snapshot = blanket_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let marker = application(&catalog, "Marker", vec![]);
    let receiver = catalog
        .traits()
        .find(|contract| contract.declaration.name == "Ready")
        .unwrap()
        .generic_params[0]
        .as_type();
    let bounds = scope(&receiver, vec![marker.clone()]);

    for _ in 0..2 {
        assert_eq!(
            solver.prove(&marker, &receiver, Some(&bounds), limits(0, 0)),
            Ok(ProofOutcome::Proven)
        );
        assert_eq!(
            solver.concrete_implementation(&marker, &receiver, &bounds, limits(0, 0)),
            Ok(None)
        );
        assert_eq!(
            solver.prove(&marker, &receiver, None, limits(0, 0)),
            Ok(ProofOutcome::Unsatisfied)
        );
    }
    assert_eq!(
        solver.prove(&marker, &Ty::infer(0), None, limits(0, 0)),
        Ok(ProofOutcome::Deferred)
    );
    let caches = solver.caches.borrow();
    assert_eq!(caches.proofs.len(), 2, "an inference key must run cold");
    assert_eq!(caches.selections.len(), 1);
}

#[test]
fn selection_replay_leaves_only_the_remaining_budget_for_associated_outputs() {
    let source = SourceFile::new(
        "conditional-application.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/conditional-application.kgr"),
    );
    let analyzed = analyze_with_standard(&source)
        .unwrap()
        .into_checked()
        .unwrap();
    let cancel = CancellationToken::default();
    let catalog = analyzed.aggregates.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let structure = |name, arguments| {
        Ty::structure(NominalTy {
            declaration: common::definition(
                &analyzed.declarations,
                &analyzed.lowered,
                DefinitionKind::Struct,
                name,
            ),
            arguments,
            associated_types: Default::default(),
        })
    };
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let receiver = structure("Source", vec![i32_ty.clone()]);
    let destination = structure("Destination", vec![]);
    let requested = application(&catalog, "Reverse", vec![destination.clone()]);
    let member = catalog
        .associated_member(&requested.declaration, "Output")
        .unwrap();
    let bounds = BoundScope::default();

    // Two charges select Reverse and prove its Forward bound. Repeating the
    // call must still leave no checks for the projected Forward::Output.
    for _ in 0..2 {
        assert_eq!(
            solver.declared_interface(&requested, &receiver, &bounds, limits(2, 4)),
            Err(ImplementationSearchError::LimitExceeded)
        );
        assert_eq!(solver.caches.borrow().selections.len(), 1);
    }
    let (_, arguments) = solver
        .concrete_implementation(&requested, &receiver, &bounds, limits(2, 4))
        .unwrap()
        .unwrap();
    assert_eq!(arguments, [receiver.clone(), destination]);

    let SelectionOutcome::Unique(applied) = solver
        .declared_interface(&requested, &receiver, &bounds, limits(4, 4))
        .unwrap()
    else {
        panic!("expected the selected Reverse implementation");
    };
    assert_eq!(applied.associated_types.get(member), Some(&i32_ty));
}

#[test]
fn warm_proof_debits_checks_without_running_candidates_and_honors_cancellation() {
    let snapshot = blanket_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let receiver = Ty::builtin(BuiltinType::I32);
    let marker = application(&catalog, "Marker", vec![]);
    let ready = application(&catalog, "Ready", vec![receiver.clone()]);
    let bounds = scope(&receiver, vec![marker]);
    let exhausted = Err(ImplementationSearchError::LimitExceeded);

    // Ready requires one candidate; only its nested Marker obligation is assumed.
    assert_eq!(
        solver.prove(&ready, &receiver, Some(&bounds), limits(0, 1)),
        exhausted
    );
    assert_eq!(
        solver.prove(&ready, &receiver, Some(&bounds), limits(1, 1)),
        Ok(ProofOutcome::Proven)
    );
    assert_eq!(
        solver.prove(&ready, &receiver, Some(&bounds), limits(0, 1)),
        exhausted
    );

    let replay = |root: &mut RootSearch<'_, '_, '_>| {
        let key = TraitGoal(
            ScopeKind::Body,
            receiver.clone(),
            Ty::interface(ready.clone()),
        );
        query(
            &mut solver.caches.borrow_mut().proofs,
            Some(ProofGoal::Requirement(key)),
            root,
            |_| panic!("warm proof must not evaluate candidates"),
            |_| true,
        )
    };
    let empty = GenericBounds::default();
    let mut warm = solver.root(Some(&bounds), &empty, limits(1, 1)).unwrap();
    assert_eq!(replay(&mut warm), Ok(ProofOutcome::Proven));
    assert_eq!(
        warm.cost(),
        SearchCost {
            checks_used: 1,
            min_remaining_depth: 1,
            replay_safe: true
        }
    );

    // Cancel after root creation to exercise the hit guard, not just root admission.
    let mut interrupted = solver.root(Some(&bounds), &empty, limits(1, 1)).unwrap();
    cancel.cancel();
    assert_eq!(
        replay(&mut interrupted),
        Err(ImplementationSearchError::Cancelled)
    );
    assert_eq!(interrupted.cost().checks_used, 0);
}

pub(crate) fn assert_ambiguity_is_not_replayed(
    catalog: &CatalogView<'_>,
    required: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
) {
    let solver = TraitSolver::new(catalog, cancel);
    let bounds = scope(receiver, vec![]);
    for _ in 0..2 {
        assert_eq!(
            solver.prove(required, receiver, Some(&bounds), limits(2, 4)),
            Ok(ProofOutcome::Ambiguous)
        );
        assert_eq!(
            solver.concrete_implementation(required, receiver, &bounds, limits(2, 4)),
            Ok(None)
        );
        let caches = solver.caches.borrow();
        assert!(caches.proofs.is_empty());
        assert!(caches.selections.is_empty());
    }
}

pub(crate) fn assert_replayed_unsatisfied(
    catalog: &CatalogView<'_>,
    required: &NominalTy,
    receiver: &Ty,
    limits: ImplementationSearchLimits,
    expected_checks: usize,
    cancel: &CancellationToken,
) {
    let solver = TraitSolver::new(catalog, cancel);
    assert_eq!(
        solver.prove(required, receiver, None, limits),
        Ok(ProofOutcome::Unsatisfied)
    );
    let empty = GenericBounds::default();
    let mut warm = solver.root(None, &empty, limits).unwrap();
    let key = TraitGoal(
        ScopeKind::Empty,
        receiver.clone(),
        Ty::interface(required.clone()),
    );
    let outcome = query(
        &mut solver.caches.borrow_mut().proofs,
        Some(ProofGoal::Requirement(key)),
        &mut warm,
        |_| panic!("warm proof must not repeat the candidate scan"),
        |_| true,
    );
    assert_eq!(outcome, Ok(ProofOutcome::Unsatisfied));
    assert_eq!(warm.cost().checks_used, expected_checks);
}

#[test]
fn standard_assumption_hit_still_requires_depth() {
    let snapshot = core_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let protocol = Protocol::PartialEq;
    let receiver = open_core_parameter(&catalog);
    let bounds = scope(&receiver, vec![protocol.nominal(&catalog).unwrap()]);
    let standard = |depth| solver.standard(protocol, &receiver, &bounds, limits(1, depth));
    let exhausted = Err(ImplementationSearchError::LimitExceeded);

    assert_eq!(standard(0), exhausted);
    assert_eq!(standard(1), Ok(ProofOutcome::Proven));
    let key = ProofGoal::Standard(ScopeKind::Body, protocol, receiver.clone());
    assert_eq!(
        solver.caches.borrow().proofs[&key].cost.min_remaining_depth,
        1
    );
    assert_eq!(standard(0), exhausted);
    assert_eq!(standard(1), Ok(ProofOutcome::Proven));
}

#[test]
fn projection_requires_consensus_of_strict_assumptions_and_keeps_modes_separate() {
    let snapshot = core_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let carrier = Protocol::Try.nominal(&catalog).unwrap();
    let output = catalog
        .associated_member(&carrier.declaration, "Output")
        .unwrap();
    let residual = catalog
        .associated_member(&carrier.declaration, "Residual")
        .unwrap();
    let receiver = open_core_parameter(&catalog);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let mut required = carrier.clone();
    required
        .associated_types
        .insert(residual.clone(), projection(&receiver, &carrier, residual));
    let with_output = |mut bound: NominalTy, ty: Ty| {
        bound.associated_types.insert(output.clone(), ty);
        bound
    };
    // The first bound proves the reflexive Residual equality, but has no
    // Residual binding of its own and must not supply Output for this projection.
    let reflexive_only = with_output(carrier.clone(), bool_ty.clone());
    assert!(reflexive_only.satisfies_for(&required, &receiver));
    assert!(!reflexive_only.satisfies(&required));
    let bounds = scope(
        &receiver,
        vec![
            reflexive_only,
            with_output(required.clone(), i32_ty.clone()),
            with_output(required.clone(), i32_ty.clone()),
        ],
    );
    let projected = projection(&receiver, &required, output);
    let checked = BoundCheck::VerifyBounds;
    let header = BoundCheck::HeaderOnly;
    let enough = limits(8, 4);

    assert_eq!(
        solver.normalize(&projected, header, Some(&bounds), limits(0, 0)),
        Ok(projected.clone())
    );
    // HeaderOnly ignores caller assumptions. A checked empty-scope query has
    // the same projection key except for mode, and still has to pay for rewrites.
    assert_eq!(
        solver.normalize(&projected, checked, None, limits(0, 2)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    for _ in 0..2 {
        assert_eq!(
            solver.normalize(&projected, checked, None, enough),
            Ok(projected.clone())
        );
        assert_eq!(
            solver.normalize(&projected, checked, Some(&bounds), enough),
            Ok(i32_ty.clone())
        );
        assert_eq!(
            solver.normalize(&projected, header, Some(&bounds), limits(0, 0)),
            Ok(projected.clone())
        );
    }
    assert_eq!(solver.caches.borrow().projections.len(), 3);

    let mut conflict = [
        with_output(required.clone(), i32_ty),
        with_output(required, bool_ty),
    ];
    for _ in 0..2 {
        let other = scope(&receiver, conflict.to_vec());
        assert_eq!(
            solver.normalize(&projected, checked, Some(&other), enough),
            Ok(Ty::error())
        );
        let empty = GenericBounds::default();
        let mut root = solver.root(Some(&other), &empty, enough).unwrap();
        assert_eq!(
            root.normalize(&projected, checked),
            Ok(ProjectionOutcome::Failed(
                ProjectionFailure::Conflict,
                Ty::error()
            ))
        );
        assert!(!root.cost().replay_safe);
        conflict.reverse();
    }
    assert_eq!(solver.caches.borrow().projections.len(), 3);
}

#[test]
fn projection_recovery_output_does_not_enter_cache() {
    let snapshot = core_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let carrier = Protocol::Try.nominal(&catalog).unwrap();
    let output = catalog
        .associated_member(&carrier.declaration, "Output")
        .unwrap();
    let receiver = open_core_parameter(&catalog);
    let projected = projection(&receiver, &carrier, output);
    let mut recovery = carrier.clone();
    recovery
        .associated_types
        .insert(output.clone(), Ty::error());
    let bounds = scope(&receiver, vec![recovery]);

    assert!(!projected.is_unresolved());
    assert_eq!(
        solver.normalize(
            &projected,
            BoundCheck::VerifyBounds,
            Some(&bounds),
            limits(1, 1)
        ),
        Ok(Ty::error())
    );
    assert!(solver.caches.borrow().projections.is_empty());

    let expected = Ty::builtin(BuiltinType::I32);
    let mut known = carrier;
    known
        .associated_types
        .insert(output.clone(), expected.clone());
    // The receiver starts at depth 1, so its leaf exceeds the header walk's
    // depth limit. The explicit binding then discards the recovered receiver.
    let deep_receiver = (0..64).fold(expected.clone(), |ty, _| Ty::tuple(vec![ty]));
    let projected = projection(&deep_receiver, &known, output);
    assert!(!projected.is_unresolved());
    assert_eq!(
        solver.normalize(&projected, BoundCheck::HeaderOnly, None, limits(0, 0)),
        Ok(expected)
    );
    assert!(solver.caches.borrow().projections.is_empty());
}

#[test]
fn cyclic_impl_obligations_do_not_enter_root_cache() {
    let source = SourceFile::new(
        "cyclic-obligation.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/cyclic-obligation.kgr"),
    );
    let analyzed = analyze_with_standard(&source)
        .unwrap()
        .into_checked()
        .unwrap();
    let cancel = CancellationToken::default();
    let catalog = analyzed.aggregates.scope(&cancel).unwrap();
    let solver = TraitSolver::new(&catalog, &cancel);
    let loop_type = Ty::structure(NominalTy {
        declaration: common::definition(
            &analyzed.declarations,
            &analyzed.lowered,
            DefinitionKind::Struct,
            "Loop",
        ),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let reverse = application(&catalog, "Reverse", vec![loop_type]);
    let receiver = Ty::builtin(BuiltinType::I32);

    // Reverse<Loop> for i32 requires Forward<i32> for Loop, which reaches
    // the original obligation again. Reject the cycle, not the search budget.
    for _ in 0..2 {
        assert_eq!(
            solver.prove(&reverse, &receiver, None, limits(3, 2)),
            Ok(ProofOutcome::Unsatisfied)
        );
        assert!(solver.caches.borrow().proofs.is_empty());
    }
}
