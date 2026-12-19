//! Seeded dependent equations. The oracle constructs concrete types without
//! asking the solver, walking implementation metadata or reducing projections.
use super::{
    BoundCheck, BoundScope, CancellationToken, CatalogView, GenericBounds,
    ImplementationSearchError, ProofOutcome, Protocol, ProtocolSemantics, TraitSolver,
    core_catalog, limits, projection,
};
use fastrand::Rng;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
};
use std::env;

#[derive(Clone, Copy, Debug)]
enum Shape {
    Identity,
    Array,
    Pair,
}

impl Shape {
    fn apply(self, value: Ty) -> Ty {
        match self {
            Self::Identity => value,
            Self::Array => Ty::array(Box::new(value)),
            Self::Pair => Ty::tuple(vec![value, Ty::builtin(BuiltinType::Bool)]),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Step {
    distance: usize,
    shape: Shape,
}

fn check(
    catalog: &CatalogView<'_>,
    cancel: &CancellationToken,
    steps: &[Step],
) -> Result<(), String> {
    let root = DefinitionId::root(ModuleIdentity::single_file("proofs.kgr")).unwrap();
    let source = Protocol::Iterable.nominal(catalog).unwrap();
    let cursor = Protocol::Iterator.nominal(catalog).unwrap();
    let item = catalog
        .associated_member(&source.declaration, "Item")
        .unwrap();
    let iter = catalog
        .associated_member(&source.declaration, "Iter")
        .unwrap();
    let pulled = catalog
        .associated_member(&cursor.declaration, "Item")
        .unwrap();
    let solver = TraitSolver::new(catalog, cancel);
    let budget = limits(128, 32);
    let mode = BoundCheck::VerifyBounds;

    // Two binders share positions. Exchange their outputs while keeping the
    // solver alive, then return to the original scope with redundant evidence.
    for pass in 0..3 {
        let mut facts = Vec::new();
        let mut claims = Vec::new();
        for (index, name) in ["Outer", "Inner"].into_iter().enumerate() {
            let owner = root.child(DefinitionKind::Function, name, 0).unwrap();
            let parameter = |position| {
                Ty::parameter(GenericParam {
                    owner: (&owner).into(),
                    position,
                })
            };
            let base = Ty::builtin(if (index + pass) % 2 == 0 {
                BuiltinType::I32
            } else {
                BuiltinType::U64
            });
            let mut values = vec![base.clone()];
            for (i, step) in steps.iter().enumerate() {
                let upstream = (i + 1).saturating_sub(step.distance);
                let previous = if upstream == 0 {
                    base.clone()
                } else {
                    projection(&parameter(2 * (upstream - 1)), &source, item)
                };
                let value = step.shape.apply(values[upstream].clone());
                values.push(value.clone());
                let container = parameter(2 * i);
                let iterator = parameter(2 * i + 1);
                let mut cursor_fact = cursor.clone();
                cursor_fact
                    .associated_types
                    .insert(pulled.clone(), step.shape.apply(previous));
                let mut source_fact = source.clone();
                source_fact
                    .associated_types
                    .insert(iter.clone(), iterator.clone());
                facts.push((iterator, cursor_fact));
                facts.push((container.clone(), source_fact.clone()));
                if pass == 2 {
                    facts.push((container.clone(), source_fact.clone()));
                    source_fact
                        .associated_types
                        .insert(item.clone(), value.clone());
                    facts.push((container.clone(), source_fact));
                }
                claims.push((container, value));
            }
        }
        if pass != 0 {
            facts.reverse();
        }
        let mut declared = GenericBounds::default();
        for (receiver, fact) in facts {
            declared.entry(receiver).or_default().push(fact);
        }
        let scope = BoundScope::derive(catalog, &declared, cancel)
            .map_err(|err| format!("derive {err:?}"))?;
        let again = BoundScope::derive(catalog, scope.assumptions(), cancel)
            .map_err(|err| format!("repeat {err:?}"))?;
        if scope.assumptions() != again.assumptions() {
            return Err("non-idempotent scope".into());
        }
        let cold = TraitSolver::new(catalog, cancel);
        for (receiver, value) in claims {
            let ty = projection(&receiver, &source, item);
            for checker in [&solver, &cold, &solver] {
                let result = checker.normalize(&ty, mode, Some(&scope), budget);
                if result != Ok(value.clone()) {
                    return Err(format!("{ty:?} reduced to {result:?}, expected {value:?}"));
                }
                let mut required = source.clone();
                required
                    .associated_types
                    .insert(item.clone(), value.clone());
                if checker.prove(&required, &receiver, Some(&scope), budget)
                    != Ok(ProofOutcome::Proven)
                {
                    return Err(format!("missing output proof for {ty:?}"));
                }
                required
                    .associated_types
                    .insert(item.clone(), Ty::builtin(BuiltinType::Bool));
                if checker.prove(&required, &receiver, Some(&scope), budget)
                    != Ok(ProofOutcome::Unsatisfied)
                {
                    return Err(format!("wrong output accepted for {ty:?}"));
                }
                if checker.normalize(&ty, mode, Some(&scope), limits(0, 2))
                    != Err(ImplementationSearchError::LimitExceeded)
                {
                    return Err("unpaid projection".into());
                }
            }
        }
    }
    Ok(())
}

fn reduce(steps: &mut Vec<Step>, fails: impl Fn(&[Step]) -> bool) {
    let mut i = 0;
    while i < steps.len() {
        let removed = steps.remove(i);
        if !steps.is_empty() && fails(steps) {
            continue;
        }
        steps.insert(
            i,
            Step {
                distance: 1,
                shape: Shape::Identity,
            },
        );
        if !fails(steps) {
            steps[i] = removed;
        }
        i += 1;
    }
}

#[test]
fn dependent_equations_preserve_binders_order_and_cost() {
    let seed = env::var("KAGARI_PROOF_SEED").map_or(0x4b_47_52, |s| s.parse::<u64>().unwrap());
    let mut rng = Rng::with_seed(seed);
    let snapshot = core_catalog();
    let cancel = CancellationToken::default();
    let catalog = snapshot.scope(&cancel).unwrap();
    for case in 0..32 {
        let mut steps = (0..rng.usize(1..=6))
            .map(|i| Step {
                distance: rng.usize(1..=i + 1),
                shape: *rng
                    .choice([Shape::Identity, Shape::Array, Shape::Pair].iter())
                    .unwrap(),
            })
            .collect::<Vec<_>>();
        if check(&catalog, &cancel, &steps).is_err() {
            reduce(&mut steps, |candidate| {
                check(&catalog, &cancel, candidate).is_err()
            });
            let error = check(&catalog, &cancel, &steps);
            panic!("KAGARI_PROOF_SEED={seed}, case {case}, reduced {steps:?}: {error:?}");
        }
    }
}
