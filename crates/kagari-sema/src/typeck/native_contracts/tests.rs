use super::NativeProofError;
use crate::{
    CheckedAnalysis,
    compile_input::{native::checked_native_signature, program::SourceInputError},
    db::{ProjectView, SemanticDb},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_source::identity::FileId;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    callable::CallableKind,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

#[derive(Clone)]
struct Requirements {
    callable_requirements: Vec<NativeCallableRequirement>,
    concrete_result: Option<Ty>,
}

struct Fixture {
    project: ProjectView,
    file: FileId,
    checked: CheckedAnalysis,
    root: DefinitionId,
    absent: DefinitionId,
    box_id: DefinitionId,
    native: DefinitionId,
    read: DefinitionId,
    member: DefinitionId,
    good: DefinitionId,
}

impl Fixture {
    fn new() -> Self {
        let identity = ModuleIdentity::root("contracts");
        let mut sources = SourceDatabase::default();
        sources
            .bind_module("contracts.kgr", identity.clone())
            .unwrap();
        // Retain a real definition ID with no declaration in the checked revision.
        sources
            .set(
                "contracts.kgr",
                "pub struct Absent {}".into(),
                SourceLayer::Base,
            )
            .unwrap();
        let mut db = SemanticDb::default();
        let cancel = Default::default();
        let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
        let absent = old
            .modules()
            .next()
            .unwrap()
            .declarations()
            .top_level(&identity, DefinitionKind::Struct, "Absent")
            .unwrap()
            .clone();
        let source = sources
            .set(
                "contracts.kgr",
                include_str!("../../../tests/fixtures/typeck/native_contracts.kgr").into(),
                SourceLayer::Overlay,
            )
            .unwrap();
        let snapshot = db.snapshot(sources.snapshot(), &cancel).unwrap();
        let file = snapshot.module(source).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        let definitions = file.declarations();
        let root = definitions.source_root(&identity).unwrap();
        let lookup = |kind, name| definitions.member(root, kind, name, 0).unwrap();
        let box_id = lookup(DefinitionKind::Struct, "Box");
        let native = lookup(DefinitionKind::NativeType, "Native");
        let read = lookup(DefinitionKind::Trait, "Read");
        let good = lookup(DefinitionKind::Struct, "Good");
        let member = definitions
            .member(read, DefinitionKind::Method, "read", 0)
            .unwrap();
        Self {
            checked: file
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .unwrap(),
            file: source,
            project: snapshot.clone(),
            root: root.clone(),
            absent,
            box_id: box_id.clone(),
            native: native.clone(),
            read: read.clone(),
            member: member.clone(),
            good: good.clone(),
        }
    }

    fn id(&self, kind: DefinitionKind, name: &str) -> DefinitionId {
        self.member(self.root.clone(), kind, name)
    }

    fn member(&self, owner: DefinitionId, kind: DefinitionKind, name: &str) -> DefinitionId {
        self.project
            .module(self.file)
            .unwrap()
            .declarations()
            .member(&owner, kind, name, 0)
            .unwrap()
            .clone()
    }

    fn nominal(&self, declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
        NominalTy {
            declaration,
            arguments,
            associated_types: Default::default(),
        }
    }

    fn receiver(&self) -> Ty {
        Ty::structure(self.nominal(
            self.box_id.clone(),
            vec![Ty::structure(self.nominal(self.good.clone(), vec![]))],
        ))
    }

    fn contract(&self, receiver: Ty) -> Requirements {
        Requirements {
            callable_requirements: vec![NativeCallableRequirement {
                receiver,
                interface: self.nominal(self.read.clone(), vec![]),
                member: self.member.clone(),
                arguments: vec![],
            }],
            concrete_result: None,
        }
    }

    fn prove(&self, contract: Requirements) -> Result<(), NativeProofError> {
        self.prove_for("check", contract)
    }

    fn prove_for(&self, function: &str, contract: Requirements) -> Result<(), NativeProofError> {
        self.prove_at(self.id(DefinitionKind::Function, function), contract)
    }

    fn prove_at(
        &self,
        target: DefinitionId,
        contract: Requirements,
    ) -> Result<(), NativeProofError> {
        let cancel = CancellationToken::default();
        let authored = self.checked.authored_native(&target, &cancel).unwrap();
        let proofs = authored.proofs(&cancel)?;
        for operation in contract.callable_requirements {
            proofs.prove_operation(
                &operation.receiver,
                &Ty::interface(operation.interface),
                &operation.member,
                &operation.arguments,
            )?;
        }
        if let Some(result) = contract.concrete_result {
            proofs.prove_concrete_result(&result)?;
        }
        Ok(())
    }
}

fn diagnostic_kinds(proof: &Result<(), NativeProofError>) -> Vec<&DiagnosticKind> {
    match proof {
        Err(
            NativeProofError::InvalidApplication(diagnostics)
            | NativeProofError::Unsatisfied(diagnostics),
        ) => diagnostics
            .iter()
            .map(|diagnostic| &diagnostic.kind)
            .collect(),
        _ => Vec::new(),
    }
}

#[test]
fn authored_native_projects_only_the_exact_checked_declaration() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::default();
    let declaration = fixture.id(DefinitionKind::Function, "check");
    let authored = fixture
        .checked
        .authored_native(&declaration, &cancel)
        .unwrap();
    assert_eq!(authored.declaration(), &declaration);
    assert_eq!(authored.header().id, authored.signature().id);
    let declared = authored.declared_signature(&cancel).unwrap();
    assert_eq!(
        declared,
        checked_native_signature(
            fixture.project.module(fixture.file).unwrap(),
            &declaration,
            &cancel
        )
        .unwrap()
    );
    assert_eq!(declared.kind, CallableKind::Native);
    let normalized = authored.normalized_signature(&cancel).unwrap();
    assert_eq!(normalized.kind, CallableKind::Native);
    assert_eq!(normalized.signature.params[0].ty, fixture.receiver());
    assert_eq!(
        normalized.signature.return_type,
        Ty::builtin(BuiltinType::I32)
    );
    let required = fixture.member.clone();
    assert!(matches!(
        fixture.checked.authored_native(&required, &cancel),
        Err(SourceInputError::InvalidModule(_))
    ));
    let other_occurrence = declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Function, "check", 1)
        .unwrap();
    assert!(matches!(
        fixture.checked.authored_native(&other_occurrence, &cancel),
        Err(SourceInputError::InvalidModule(_))
    ));
}

#[test]
fn closed_provider_types_use_the_checked_nominal_environment() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::default();
    let validate = fixture.checked.provider_type_validator(&cancel).unwrap();
    assert_eq!(validate(&fixture.receiver()), Ok(()));
    let ordinary = fixture.nominal(fixture.good.clone(), vec![]);
    assert_eq!(validate(&Ty::structure(ordinary.clone())), Ok(()));
    assert_eq!(
        validate(&Ty::value_struct(ordinary)),
        Err(DefinitionReferenceError::InvalidContract)
    );
    let bounded = fixture.id(DefinitionKind::Struct, "Bounded");
    let invalid = Ty::structure(fixture.nominal(bounded, vec![Ty::builtin(BuiltinType::Bool)]));
    assert_eq!(
        validate(&invalid),
        Err(DefinitionReferenceError::InvalidContract)
    );
    cancel.cancel();
    assert_eq!(
        validate(&fixture.receiver()),
        Err(DefinitionReferenceError::Cancelled)
    );
}

#[test]
fn nominal_contracts_require_exact_arity_category_and_recursive_applications() {
    let fixture = Fixture::new();
    assert!(fixture.prove(fixture.contract(fixture.receiver())).is_ok());
    let native_receiver = Ty::native_object(fixture.nominal(fixture.native.clone(), vec![]));
    let proof = fixture.prove(fixture.contract(native_receiver));
    assert!(proof.is_ok(), "{proof:?}");
    let missing = Ty::structure(fixture.nominal(fixture.box_id.clone(), vec![]));
    let nested = Ty::structure(fixture.nominal(
        fixture.box_id.clone(),
        vec![Ty::array(Box::new(missing.clone()))],
    ));
    for (name, receiver) in [
        ("missing argument", missing),
        (
            "extra argument",
            Ty::structure(fixture.nominal(
                fixture.box_id.clone(),
                vec![
                    Ty::builtin(BuiltinType::I32),
                    Ty::builtin(BuiltinType::Bool),
                ],
            )),
        ),
        (
            "wrong semantic category",
            Ty::structure(
                fixture.nominal(fixture.native.clone(), vec![Ty::builtin(BuiltinType::I32)]),
            ),
        ),
        (
            "extra native argument",
            Ty::native_object(
                fixture.nominal(fixture.native.clone(), vec![Ty::builtin(BuiltinType::I32)]),
            ),
        ),
        ("malformed nested application", nested),
    ] {
        let proof = fixture.prove(fixture.contract(receiver));
        assert!(
            matches!(proof, Err(NativeProofError::InvalidApplication(_))),
            "{name}: {proof:?}"
        );
    }
}

#[test]
fn supplied_contract_types_retain_binder_scope_and_declared_bounds() {
    let fixture = Fixture::new();
    let check = fixture.id(DefinitionKind::Function, "check");
    let parameter = Ty::parameter(GenericParam {
        owner: (&check).into(),
        position: 0,
    });
    let generic_receiver =
        Ty::structure(fixture.nominal(fixture.box_id.clone(), vec![parameter.clone()]));
    assert!(matches!(
        fixture.prove(fixture.contract(generic_receiver)),
        Err(NativeProofError::InvalidApplication(_))
    ));
    let bounded_method = fixture.member(fixture.read.clone(), DefinitionKind::Method, "bounded");
    let good = Ty::structure(fixture.nominal(fixture.good.clone(), vec![]));
    let mut method_contract = fixture.contract(fixture.receiver());
    method_contract.callable_requirements[0].member = bounded_method.clone();
    for arguments in [vec![good.clone()], vec![]] {
        method_contract.callable_requirements[0].arguments = arguments;
        let proof = fixture.prove(method_contract.clone());
        assert!(proof.is_ok(), "{proof:?}");
    }
    method_contract.callable_requirements[0].arguments = vec![good.clone(), good.clone()];
    assert!(matches!(
        fixture.prove(method_contract.clone()),
        Err(NativeProofError::InvalidApplication(_))
    ));
    method_contract.callable_requirements[0].arguments = vec![Ty::builtin(BuiltinType::Bool)];
    let proof = fixture.prove(method_contract);
    assert!(
        diagnostic_kinds(&proof)
            .into_iter()
            .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{proof:?}"
    );

    let proof = fixture.prove(fixture.contract(good.clone()));
    assert!(
        diagnostic_kinds(&proof)
            .into_iter()
            .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{proof:?}"
    );
    for (name, receiver) in [
        (
            "out of range binder",
            Ty::parameter(GenericParam {
                owner: check.into(),
                position: 1,
            }),
        ),
        (
            "foreign method binder",
            Ty::parameter(GenericParam {
                owner: bounded_method.into(),
                position: 0,
            }),
        ),
        (
            "missing semantic declaration",
            Ty::structure(fixture.nominal(fixture.absent.clone(), vec![])),
        ),
        (
            "unsatisfied nominal bound",
            Ty::structure(fixture.nominal(
                fixture.id(DefinitionKind::Struct, "Bounded"),
                vec![Ty::builtin(BuiltinType::Bool)],
            )),
        ),
    ] {
        let proof = fixture.prove(fixture.contract(receiver));
        assert!(
            matches!(proof, Err(NativeProofError::InvalidApplication(_))),
            "{name}: {proof:?}"
        );
    }
}

#[test]
fn provider_proofs_reject_written_projections_but_admit_closed_output_bindings() {
    let fixture = Fixture::new();
    let family = fixture.id(DefinitionKind::Trait, "Family");
    let output = fixture.member(family.clone(), DefinitionKind::AssociatedType, "Output");
    let good = Ty::structure(fixture.nominal(fixture.good.clone(), vec![]));
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(good.clone()),
        interface: Box::new(fixture.nominal(family.clone(), vec![good.clone()])),
        member: output,
        arguments: vec![good.clone()],
    });
    let receiver = |ty| Ty::structure(fixture.nominal(fixture.box_id.clone(), vec![ty]));
    let proof = fixture.prove(fixture.contract(receiver(projection.clone())));
    assert!(matches!(
        proof,
        Err(NativeProofError::InvalidApplication(_))
    ));
    let mut output_binding = fixture.contract(fixture.receiver());
    output_binding.callable_requirements[0]
        .interface
        .associated_types
        .insert(
            fixture.member(fixture.read.clone(), DefinitionKind::AssociatedType, "Item"),
            good,
        );
    let proof = fixture.prove(output_binding.clone());
    assert!(proof.is_ok(), "{proof:?}");
    let malformed_output = Ty::structure(fixture.nominal(fixture.box_id.clone(), vec![]));
    *output_binding.callable_requirements[0]
        .interface
        .associated_types
        .values_mut()
        .next()
        .unwrap() = malformed_output;
    let proof = fixture.prove(output_binding);
    assert!(
        matches!(proof, Err(NativeProofError::InvalidApplication(_))),
        "{proof:?}"
    );
}

#[test]
fn concrete_results_use_the_same_recursive_nominal_validation() {
    let fixture = Fixture::new();
    let proof = fixture.prove_for(
        "produce",
        Requirements {
            callable_requirements: vec![],
            concrete_result: Some(fixture.receiver()),
        },
    );
    assert!(proof.is_ok(), "{proof:?}");
    let malformed = Ty::structure(fixture.nominal(fixture.box_id.clone(), vec![]));
    let proof = fixture.prove_for(
        "produce",
        Requirements {
            callable_requirements: vec![],
            concrete_result: Some(malformed),
        },
    );
    assert!(
        matches!(proof, Err(NativeProofError::InvalidApplication(_))),
        "{proof:?}"
    );
}
