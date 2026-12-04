use super::{NativeContractCheck, trait_self_owner};
use crate::{
    analysis::{AnalysisDatabase, FileAnalysis},
    resolver::resolved::ResolvedName,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    declaration::requirement::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::sync::Arc;

#[derive(Clone)]
struct Requirements {
    callable_requirements: Vec<NativeCallableRequirement>,
    concrete_result: Option<Ty>,
}

struct Fixture {
    file: Arc<FileAnalysis>,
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
        let mut db = AnalysisDatabase::default();
        let cancel = Default::default();
        let old = db.declarations(sources.snapshot(), &cancel).unwrap();
        let absent = old
            .files()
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
        let file = snapshot.file(source).unwrap();
        assert!(
            file.result().diagnostics().is_empty(),
            "{:?}",
            file.result().diagnostics()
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
            file: file.clone(),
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
        self.file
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
        Ty::Struct(self.nominal(
            self.box_id.clone(),
            vec![Ty::Struct(self.nominal(self.good.clone(), vec![]))],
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

    fn diagnostics(&self, contract: Requirements) -> Vec<DiagnosticKind> {
        self.diagnostics_for("check", contract)
    }

    fn diagnostics_for(&self, function: &str, contract: Requirements) -> Vec<DiagnosticKind> {
        self.diagnostics_at(self.id(DefinitionKind::Function, function), contract)
    }

    fn diagnostics_at(&self, target: DefinitionId, contract: Requirements) -> Vec<DiagnosticKind> {
        let facts = self.file.result().facts();
        let function = facts
            .lowered
            .module
            .functions
            .iter()
            .find(|f| facts.declarations.definition(ResolvedName::Function(f.id)) == Some(&target))
            .unwrap();
        let signatures = self.file.signatures().facts();
        let signature = signatures
            .functions()
            .iter()
            .find(|sig| sig.id == function.id)
            .unwrap();
        let cancel = Default::default();
        let check = NativeContractCheck {
            declarations: &facts.declarations,
            catalog: &facts.aggregates,
            cancel: &cancel,
        };
        let mut diagnostics = Default::default();
        check.validate(
            signature,
            trait_self_owner(check.declarations, function.id, check.catalog),
            &contract.callable_requirements,
            contract.concrete_result.as_ref(),
            function.origin.diagnostic_span(),
            &mut diagnostics,
        );
        diagnostics.into_iter().map(|d| d.kind).collect()
    }
}

#[test]
fn nominal_contracts_require_exact_arity_category_and_recursive_applications() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .diagnostics(fixture.contract(fixture.receiver()))
            .is_empty()
    );
    let native_receiver = Ty::NativeObject(fixture.nominal(
        fixture.native.clone(),
        vec![Ty::Struct(fixture.nominal(fixture.good.clone(), vec![]))],
    ));
    let diagnostics = fixture.diagnostics(fixture.contract(native_receiver));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let missing = Ty::Struct(fixture.nominal(fixture.box_id.clone(), vec![]));
    let nested = Ty::Struct(fixture.nominal(
        fixture.box_id.clone(),
        vec![Ty::Array(Box::new(missing.clone()))],
    ));
    for (name, receiver) in [
        ("missing argument", missing),
        (
            "extra argument",
            Ty::Struct(fixture.nominal(
                fixture.box_id.clone(),
                vec![
                    Ty::Builtin(BuiltinType::I32),
                    Ty::Builtin(BuiltinType::Bool),
                ],
            )),
        ),
        (
            "wrong semantic category",
            Ty::Struct(
                fixture.nominal(fixture.native.clone(), vec![Ty::Builtin(BuiltinType::I32)]),
            ),
        ),
        (
            "missing native argument",
            Ty::NativeObject(fixture.nominal(fixture.native.clone(), vec![])),
        ),
        ("malformed nested application", nested),
    ] {
        let diagnostics = fixture.diagnostics(fixture.contract(receiver));
        assert!(
            diagnostics
                .iter()
                .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
            "{name}: {diagnostics:?}"
        );
    }
}

#[test]
fn supplied_contract_types_retain_binder_scope_and_declared_bounds() {
    let fixture = Fixture::new();
    let check = fixture.id(DefinitionKind::Function, "check");
    let parameter = Ty::Parameter {
        owner: check.clone(),
        position: 0,
    };
    let generic_receiver =
        Ty::Struct(fixture.nominal(fixture.box_id.clone(), vec![parameter.clone()]));
    assert!(
        fixture
            .diagnostics(fixture.contract(generic_receiver))
            .is_empty()
    );
    let bounded_method = fixture.member(fixture.read.clone(), DefinitionKind::Method, "bounded");
    let good = Ty::Struct(fixture.nominal(fixture.good.clone(), vec![]));
    let mut method_contract = fixture.contract(fixture.receiver());
    method_contract.callable_requirements[0].member = bounded_method.clone();
    for arguments in [vec![good.clone()], vec![parameter], vec![]] {
        method_contract.callable_requirements[0].arguments = arguments;
        let diagnostics = fixture.diagnostics(method_contract.clone());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    method_contract.callable_requirements[0].arguments = vec![Ty::Builtin(BuiltinType::Bool)];
    let diagnostics = fixture.diagnostics(method_contract);
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{diagnostics:?}"
    );

    let diagnostics = fixture.diagnostics(fixture.contract(good.clone()));
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{diagnostics:?}"
    );
    for (name, receiver) in [
        (
            "out of range binder",
            Ty::Parameter {
                owner: check,
                position: 1,
            },
        ),
        (
            "foreign method binder",
            Ty::Parameter {
                owner: bounded_method,
                position: 0,
            },
        ),
        (
            "missing semantic declaration",
            Ty::Struct(fixture.nominal(fixture.absent.clone(), vec![])),
        ),
        (
            "unsatisfied nominal bound",
            Ty::Struct(fixture.nominal(
                fixture.id(DefinitionKind::Struct, "Bounded"),
                vec![Ty::Builtin(BuiltinType::Bool)],
            )),
        ),
    ] {
        let diagnostics = fixture.diagnostics(fixture.contract(receiver));
        assert!(
            diagnostics
                .iter()
                .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
            "{name}: {diagnostics:?}"
        );
    }
}

#[test]
fn projections_check_interface_and_member_applications_without_reinterpreting_output_keys() {
    let fixture = Fixture::new();
    let family = fixture.id(DefinitionKind::Trait, "Family");
    let output = fixture.member(family.clone(), DefinitionKind::AssociatedType, "Output");
    let good = Ty::Struct(fixture.nominal(fixture.good.clone(), vec![]));
    let projection = Ty::Projection {
        receiver: Box::new(Ty::Parameter {
            owner: fixture.id(DefinitionKind::Function, "check"),
            position: 0,
        }),
        interface: Box::new(fixture.nominal(family.clone(), vec![good.clone()])),
        member: output,
        arguments: vec![good.clone()],
    };
    let receiver = |ty| Ty::Struct(fixture.nominal(fixture.box_id.clone(), vec![ty]));
    let diagnostics = fixture.diagnostics(fixture.contract(receiver(projection.clone())));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mut output_binding = fixture.contract(fixture.receiver());
    output_binding.callable_requirements[0]
        .interface
        .associated_types
        .insert(
            fixture.member(fixture.read.clone(), DefinitionKind::AssociatedType, "Item"),
            good,
        );
    let diagnostics = fixture.diagnostics(output_binding.clone());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for (name, interface_count, member_count, wrong_member) in [
        ("missing trait argument", 0, 1, false),
        ("extra trait argument", 2, 1, false),
        ("missing family argument", 1, 0, false),
        ("extra family argument", 1, 2, false),
        ("wrong member kind", 1, 1, true),
    ] {
        let mut malformed = projection.clone();
        let Ty::Projection {
            interface,
            arguments,
            member,
            ..
        } = &mut malformed
        else {
            unreachable!()
        };
        interface
            .arguments
            .resize(interface_count, Ty::Builtin(BuiltinType::I32));
        arguments.resize(member_count, Ty::Builtin(BuiltinType::I32));
        if wrong_member {
            *member = fixture.member(family.clone(), DefinitionKind::Method, "read");
        }
        let diagnostics = fixture.diagnostics(fixture.contract(receiver(malformed)));
        assert!(
            diagnostics
                .iter()
                .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
            "{name}: {diagnostics:?}"
        );
    }
    let mut invalid_trait_bound = projection.clone();
    let Ty::Projection { interface, .. } = &mut invalid_trait_bound else {
        unreachable!()
    };
    interface.arguments[0] = Ty::Builtin(BuiltinType::Bool);
    let diagnostics = fixture.diagnostics(fixture.contract(receiver(invalid_trait_bound)));
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{diagnostics:?}"
    );
    let mut invalid_family_bound = projection;
    let Ty::Projection { arguments, .. } = &mut invalid_family_bound else {
        unreachable!()
    };
    arguments[0] = Ty::Builtin(BuiltinType::Bool);
    let diagnostics = fixture.diagnostics(fixture.contract(receiver(invalid_family_bound)));
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::InvalidAssociatedType { .. })),
        "{diagnostics:?}"
    );
    let malformed_output = Ty::Struct(fixture.nominal(fixture.box_id.clone(), vec![]));
    *output_binding.callable_requirements[0]
        .interface
        .associated_types
        .values_mut()
        .next()
        .unwrap() = malformed_output;
    let diagnostics = fixture.diagnostics(output_binding);
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
        "{diagnostics:?}"
    );
}

#[test]
fn projected_receivers_use_declared_output_bounds_with_exact_substitutions() {
    let fixture = Fixture::new();
    let producer = fixture.id(DefinitionKind::Trait, "Producer");
    let good = Ty::Struct(fixture.nominal(fixture.good.clone(), vec![]));
    let value = fixture.member(producer.clone(), DefinitionKind::AssociatedType, "Value");
    let mut contract = fixture.contract(Ty::Projection {
        receiver: Box::new(Ty::Parameter {
            owner: fixture.id(DefinitionKind::Function, "projected"),
            position: 0,
        }),
        interface: Box::new(fixture.nominal(producer.clone(), vec![good.clone()])),
        member: value,
        arguments: vec![good.clone()],
    });
    contract.callable_requirements[0]
        .interface
        .associated_types
        .insert(
            fixture.member(fixture.read.clone(), DefinitionKind::AssociatedType, "Item"),
            Ty::Tuple(vec![good.clone(), good]),
        );
    let diagnostics = fixture.diagnostics_for("projected", contract.clone());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for name in ["Unbounded", "Wrong"] {
        let mut invalid = contract.clone();
        let Ty::Projection { member, .. } = &mut invalid.callable_requirements[0].receiver else {
            unreachable!()
        };
        *member = fixture.member(producer.clone(), DefinitionKind::AssociatedType, name);
        let diagnostics = fixture.diagnostics_for("projected", invalid);
        assert!(
            diagnostics
                .iter()
                .any(|kind| matches!(kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
            "{name}: {diagnostics:?}"
        );
    }
    let Ty::Projection { receiver, .. } = &mut contract.callable_requirements[0].receiver else {
        unreachable!()
    };
    **receiver = Ty::Parameter {
        owner: fixture.id(DefinitionKind::Function, "check"),
        position: 0,
    };
    let diagnostics = fixture.diagnostics(contract);
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
        "{diagnostics:?}"
    );
}

#[test]
fn native_trait_contracts_require_written_self_bounds() {
    let fixture = Fixture::new();
    let owner = fixture.id(DefinitionKind::Trait, "NativeRead");
    let contract = Requirements {
        callable_requirements: vec![NativeCallableRequirement {
            receiver: Ty::SelfType(owner.clone()),
            interface: fixture.nominal(
                owner.clone(),
                vec![Ty::Parameter {
                    owner: owner.clone(),
                    position: 0,
                }],
            ),
            member: fixture.member(owner.clone(), DefinitionKind::Method, "read"),
            arguments: vec![],
        }],
        concrete_result: None,
    };
    let target = fixture.member(owner.clone(), DefinitionKind::Method, "defaulted");
    let diagnostics = fixture.diagnostics_at(target.clone(), contract.clone());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let unbounded = fixture.member(owner.clone(), DefinitionKind::Method, "unbounded");
    let diagnostics = fixture.diagnostics_at(unbounded, contract.clone());
    assert!(
        matches!(diagnostics.as_slice(), [DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. }] if trait_name.starts_with("NativeRead")),
        "{diagnostics:?}"
    );

    let other = fixture.id(DefinitionKind::Trait, "Other");
    let mut unrelated = contract;
    unrelated.callable_requirements[0].interface = fixture.nominal(other.clone(), vec![]);
    unrelated.callable_requirements[0].member = fixture.member(other, DefinitionKind::Method, "op");
    let diagnostics = fixture.diagnostics_at(target.clone(), unrelated.clone());
    assert!(
        matches!(diagnostics.as_slice(), [DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. }] if trait_name == "Other"),
        "{diagnostics:?}"
    );

    let result = Requirements {
        callable_requirements: vec![],
        concrete_result: Some(Ty::SelfType(owner.clone())),
    };
    let diagnostics = fixture.diagnostics_at(
        fixture.member(owner.clone(), DefinitionKind::Method, "produce"),
        result,
    );
    assert!(
        matches!(diagnostics.as_slice(), [DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. }] if trait_name == "Other"),
        "{diagnostics:?}"
    );

    let mut method_bound = fixture.contract(fixture.receiver());
    method_bound.callable_requirements[0].member =
        fixture.member(fixture.read.clone(), DefinitionKind::Method, "bounded");
    method_bound.callable_requirements[0].arguments = vec![Ty::SelfType(owner)];
    let diagnostics = fixture.diagnostics_at(target, method_bound);
    assert!(
        matches!(diagnostics.as_slice(), [DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. }] if trait_name == "Marker"),
        "{diagnostics:?}"
    );

    let derived = fixture.id(DefinitionKind::Trait, "DerivedRead");
    unrelated.callable_requirements[0].receiver = Ty::SelfType(derived.clone());
    let diagnostics = fixture.diagnostics_at(
        fixture.member(derived.clone(), DefinitionKind::Method, "defaulted"),
        unrelated,
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let diagnostics = fixture.diagnostics_at(
        fixture.member(derived.clone(), DefinitionKind::Method, "produce"),
        Requirements {
            callable_requirements: vec![],
            concrete_result: Some(Ty::SelfType(derived)),
        },
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn concrete_results_use_the_same_recursive_nominal_validation() {
    let fixture = Fixture::new();
    let diagnostics = fixture.diagnostics_for(
        "produce",
        Requirements {
            callable_requirements: vec![],
            concrete_result: Some(fixture.receiver()),
        },
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let malformed = Ty::Struct(fixture.nominal(fixture.box_id.clone(), vec![]));
    let diagnostics = fixture.diagnostics_for(
        "produce",
        Requirements {
            callable_requirements: vec![],
            concrete_result: Some(malformed),
        },
    );
    assert!(
        diagnostics
            .iter()
            .any(|kind| matches!(kind, DiagnosticKind::InvalidNativeSignature { .. })),
        "{diagnostics:?}"
    );
}
