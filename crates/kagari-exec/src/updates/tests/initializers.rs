use super::*;
use crate::{
    exec_types::{CallableAdapterKey, ClosureKind, GeneratedEntry},
    updates::admission::validate_shape,
};

fn generated_body(
    f: &Fixture,
    entry: GeneratedEntry,
    classification: BodyClassification,
) -> BodyRecord {
    let mut body = f.body("generated", vec![]);
    body.requirement.origin = ConcreteFunctionIdentity {
        declaration: f.root.clone(),
        arguments: vec![],
        generated: Some(entry.into()),
    };
    body.classification = classification;
    if body
        .requirement
        .origin
        .enclosing_declaration()
        .is_some_and(|id| id.kind() == Some(DefinitionKind::Static))
    {
        Fixture::preserve_initializer(&mut body);
    }
    body
}

#[test]
fn lexical_generated_bodies_are_local_but_retained_calls_do_not_establish_ownership() {
    let f = Fixture::new();
    let mut old = f.initializer_evidence();
    let mut parent = old.bodies[0].requirement.origin.clone();
    let first_owned = old.bodies.len();
    for index in 0..4 {
        let owner = parent.clone().into();
        let (entry, classification) = match index {
            0 => (
                GeneratedEntry::Closure {
                    owner,
                    site: 0,
                    kind: ClosureKind::Sync,
                },
                BodyClassification::Closure(parent),
            ),
            1 => (
                GeneratedEntry::Closure {
                    owner,
                    site: 0,
                    kind: ClosureKind::AsyncFactory,
                },
                BodyClassification::Async(parent),
            ),
            2 => (
                GeneratedEntry::AsyncResume { factory: owner },
                BodyClassification::Resume(parent),
            ),
            3 => (
                GeneratedEntry::CallableAdapter(CallableAdapterKey {
                    owner,
                    site: 0,
                    receiver: Ty::builtin(BuiltinType::I32),
                    interface: NominalTy {
                        declaration: f.root.child(DefinitionKind::Trait, "Target", 0).unwrap(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    },
                }),
                BodyClassification::Adapter(parent),
            ),
            _ => unreachable!(),
        };
        let body = generated_body(&f, entry, classification);
        parent = body.requirement.origin.clone();
        old.sources[0].bodies.push(parent.clone());
        old.bodies.push(body);
    }
    let helper = f.identity("helper");
    let helper_closure = generated_body(
        &f,
        GeneratedEntry::Closure {
            owner: helper.clone().into(),
            site: 0,
            kind: ClosureKind::Sync,
        },
        BodyClassification::Closure(helper),
    );
    old.bodies[0]
        .requirement
        .calls
        .push(CallRequirement::RetainedBody(
            helper_closure.requirement.origin.clone(),
        ));
    old.bodies.push(helper_closure);
    validate_shape(&old, &mut f.budget()).unwrap();
    let mut candidate = old.clone();
    candidate.bodies.last_mut().unwrap().actual_instructions[0].opcode = 99;
    compare_initializers(&old, &candidate, &mut f.budget()).unwrap();
    let mut reordered = candidate.clone();
    reordered.sources[0].bodies.reverse();
    reordered.bodies.reverse();
    reordered.targets.reverse();
    validate_shape(&reordered, &mut f.budget()).unwrap();
    compare_initializers(&old, &reordered, &mut f.budget()).unwrap();
    for index in first_owned..first_owned + 4 {
        let mut changed = candidate.clone();
        changed.bodies[index].actual_instructions[0].opcode = 99;
        assert_eq!(
            compare_initializers(&old, &changed, &mut f.budget()),
            Err(UpdateError::InitializerChange {
                declaration: old.sources[0].declaration.clone(),
            }),
        );
    }
    let mut missing = old.clone();
    missing.bodies[first_owned].initializer_code = None;
    assert_eq!(
        validate_shape(&missing, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    let mut extra = old.clone();
    Fixture::preserve_initializer(extra.bodies.last_mut().unwrap());
    assert_eq!(
        validate_shape(&extra, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    let mut forged = old.clone();
    // The call record is not authority to claim a callee-owned closure as initializer code.
    let foreign = forged.bodies.last().unwrap().requirement.origin.clone();
    forged.sources[0].bodies.push(foreign);
    assert_eq!(
        validate_shape(&forged, &mut f.budget()),
        Err(UpdateError::InvalidEvidence),
    );
    assert_eq!(
        compare_initializers(&forged, &forged, &mut f.budget()),
        Err(UpdateError::InvalidEvidence),
    );
}

#[test]
fn static_inventory_source_and_owned_recipe_cannot_be_omitted_or_reclassified() {
    let f = Fixture::new();
    let old = f.initializer_evidence();
    validate_shape(&old, &mut f.budget()).unwrap();
    for case in 0..6 {
        let mut candidate = old.clone();
        match case {
            0 => candidate.initializers.clear(),
            1 => candidate.sources.clear(),
            2 => candidate.sources[0].bodies.clear(),
            3 => {
                candidate.bodies[0].classification = BodyClassification::Named(
                    candidate.bodies[0].requirement.origin.declaration.clone(),
                );
            }
            4 => candidate
                .initializers
                .push(candidate.initializers[0].clone()),
            5 => {
                let duplicate = candidate.sources[0].bodies[0].clone();
                candidate.sources[0].bodies.push(duplicate);
            }
            _ => unreachable!(),
        }
        assert!(validate_shape(&candidate, &mut f.budget()).is_err());
        assert!(compare_initializers(&old, &candidate, &mut f.budget()).is_err());
    }
}

#[test]
fn new_statics_are_allowed_without_replacing_existing_recipes() {
    let f = Fixture::new();
    let old = f.initializer_evidence();
    let mut candidate = old.clone();
    let mut body = f.body("new_static", vec![]);
    let declaration = f
        .root
        .child(DefinitionKind::Static, "new_static", 0)
        .unwrap();
    body.requirement.origin.declaration = declaration.clone();
    body.classification = BodyClassification::StaticInitializer(declaration.clone());
    Fixture::preserve_initializer(&mut body);
    candidate.initializers.push(StaticInitializer {
        declaration: declaration.clone(),
    });
    candidate.sources.push(SourceRecord {
        declaration: declaration.clone(),

        tokens: vec![SourceToken {
            kind: 2,
            text: "1".into(),
        }],
        inputs: vec![CanonicalOperand::Signed(1)],
        calls: vec![],
        bodies: vec![body.requirement.origin.clone()],
    });
    candidate.bodies.push(body);
    validate_shape(&candidate, &mut f.budget()).unwrap();
    compare_initializers(&old, &candidate, &mut f.budget()).unwrap();
    assert!(matches!(
        compare_initializers(&candidate, &old, &mut f.budget()),
        Err(UpdateError::InitializerChange { declaration: missing }) if missing == declaration
    ));

    // Swapping both recipe labels and source-owner edges still leaves two complete
    // recipes. The body keys, not agreement between those records, reject the swap.
    let first = candidate.sources[0].declaration.clone();
    candidate.bodies[0].classification = BodyClassification::StaticInitializer(declaration);
    candidate.bodies.last_mut().unwrap().classification =
        BodyClassification::StaticInitializer(first);
    let [first, second] = candidate.sources.as_mut_slice() else {
        unreachable!();
    };
    std::mem::swap(&mut first.bodies, &mut second.bodies);
    assert_eq!(
        validate_shape(&candidate, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
}

#[test]
fn checked_calls_preserved_instructions_and_owned_provenance_are_expression_identity() {
    let f = Fixture::new();
    let mut old = f.initializer_evidence();
    old.sources[0]
        .calls
        .push(CallRequirement::Direct(f.identity("helper")));
    for case in 0..5 {
        let mut candidate = old.clone();
        match case {
            0 => {
                candidate.sources[0].calls[0] = CallRequirement::Direct(f.identity("handler"));
            }
            1 => {
                candidate.bodies[0].requirement.calls[0] =
                    CallRequirement::Direct(f.identity("handler"));
            }
            2 => {
                candidate.bodies[0]
                    .initializer_code
                    .as_mut()
                    .unwrap()
                    .instructions[0]
                    .opcode = 99
            }
            3 => {
                candidate.bodies[0]
                    .initializer_code
                    .as_mut()
                    .unwrap()
                    .format += 1
            }
            4 => {
                let parent = old.bodies[0].requirement.origin.clone();
                let closure = generated_body(
                    &f,
                    GeneratedEntry::Closure {
                        owner: parent.clone().into(),
                        site: 0,
                        kind: ClosureKind::Sync,
                    },
                    BodyClassification::Closure(parent),
                );
                candidate.sources[0]
                    .bodies
                    .push(closure.requirement.origin.clone());
                candidate.bodies.push(closure);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            compare_initializers(&old, &candidate, &mut f.budget()),
            Err(UpdateError::InitializerChange {
                declaration: old.sources[0].declaration.clone(),
            }),
        );
    }
}
