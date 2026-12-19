use crate::{
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, MAX_EXECUTABLE_NESTING},
    ids::FunctionRef,
    updates::{
        admission::{Inventory, validate_inventory},
        shape::LeafShape,
        *,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
};
use std::sync::Arc;

struct Fixture {
    root: DefinitionId,
    cancel: CancellationToken,
}

impl Fixture {
    fn new() -> Self {
        let root = DefinitionId::root(ModuleIdentity::single_file("update.kgr")).unwrap();
        Self {
            root,
            cancel: CancellationToken::default(),
        }
    }

    fn identity(&self, name: &str) -> ConcreteFunctionIdentity {
        ConcreteFunctionIdentity {
            generated: None,
            declaration: self.root.child(DefinitionKind::Function, name, 0).unwrap(),
            arguments: vec![],
        }
    }

    fn body(&self, name: &str, calls: Vec<CallRequirement>) -> BodyRecord {
        let origin = self.identity(name);
        BodyRecord {
            classification: BodyClassification::Named(origin.declaration.clone()),
            requirement: BodyRequirement { origin, calls },
            signature: Signature {
                params: vec![],
                result: Ty::builtin(BuiltinType::I32),
            },
            captures: vec![],
            initializer_code: None,
        }
    }

    fn evidence(&self) -> UpdateEvidence {
        let helper = self.body("helper", vec![]);
        let hash = self.body(
            "hash",
            vec![CallRequirement::Direct(helper.requirement.origin.clone())],
        );
        let handler = self.body(
            "handler",
            vec![CallRequirement::Direct(helper.requirement.origin.clone())],
        );
        let sources = vec![SourceRecord {
            declaration: hash.requirement.origin.declaration.clone(),

            tokens: vec![],
            inputs: vec![],
            calls: vec![],
            bodies: vec![hash.requirement.origin.clone()],
        }];
        let bodies = vec![hash, helper, handler];
        let targets = bodies
            .iter()
            .enumerate()
            .map(|(index, body)| CurrentTarget {
                application: body.requirement.origin.clone(),
                body: body.requirement.origin.clone(),
                module: 0,
                function: FunctionRef::new(index),
            })
            .collect();
        UpdateEvidence {
            reloadable: true,
            source_manifest: None,
            sources,
            bodies,
            initializers: vec![],
            targets,
            selections: vec![],
        }
    }
}

#[test]
fn executable_keys_are_bounded_before_inventory_hashes() {
    let f = Fixture::new();
    let mut body = f.identity("base");
    let wrap = |owner, site| ConcreteFunctionIdentity {
        declaration: f.root.clone(),
        arguments: vec![],
        generated: Some(Arc::new(GeneratedEntry::Closure {
            owner: Arc::new(owner),
            site,
            kind: ClosureKind::Sync,
        })),
    };
    for site in 1..MAX_EXECUTABLE_NESTING {
        body = wrap(body, site as u32);
    }
    body.check_leaf(&f.cancel).unwrap();
    let open = wrap(
        ConcreteFunctionIdentity {
            arguments: vec![
                GenericParam {
                    owner: f.identity("base").declaration.into(),
                    position: 0,
                }
                .as_type(),
            ],
            ..f.identity("base")
        },
        1,
    );
    assert_eq!(
        open.check_leaf(&f.cancel),
        Err(UpdateError::InvalidEvidence)
    );

    body = wrap(body, MAX_EXECUTABLE_NESTING as u32);
    assert_eq!(body.check_leaf(&f.cancel), Err(UpdateError::LimitExceeded));

    let mut candidate = f.evidence();
    candidate.bodies[0].requirement.origin = body;
    assert_eq!(
        admission::validate_shape(&candidate, &f.cancel),
        Err(UpdateError::LimitExceeded)
    );
}

#[test]
fn missing_unused_body_is_not_an_empty_certificate() {
    let f = Fixture::new();
    let old = f.evidence();
    let sources: Vec<_> = old
        .sources
        .iter()
        .map(|record| record.declaration.clone())
        .collect();
    let bodies: Vec<_> = old
        .bodies
        .iter()
        .map(|record| record.requirement.origin.clone())
        .collect();
    let inventory = Inventory {
        sources: &sources,
        bodies: &bodies,
        initializers: &old.initializers,
        constructions: &[],
    };
    validate_inventory(&old, &inventory, &f.cancel).unwrap();
    let mut candidate = old.clone();
    let missing = candidate.bodies.pop().unwrap().requirement.origin;
    candidate.targets.pop();
    assert_eq!(
        validate_inventory(&candidate, &inventory, &f.cancel),
        Err(UpdateError::MissingBody(missing))
    );
}

#[test]
fn evidence_preserves_local_operand_bounds() {
    let f = Fixture::new();
    let mut evidence = f.evidence();
    evidence.bodies[0].captures = vec![Ty::builtin(BuiltinType::I32); admission::MAX_NESTED];
    admission::validate_shape(&evidence, &f.cancel).unwrap();
    evidence.bodies[0]
        .captures
        .push(Ty::builtin(BuiltinType::I32));
    assert_eq!(
        admission::validate_shape(&evidence, &f.cancel),
        Err(UpdateError::LimitExceeded)
    );
}
