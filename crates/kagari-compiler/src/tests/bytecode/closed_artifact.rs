//! Audit executable records, including the independently carried update inventory.

use crate::tests::common;
use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{BytecodeInstruction, CallTarget, ConstructionTarget, EnumId},
    program::{BytecodeProgram, verify_program},
    verifier::BytecodeVerificationError,
};
use kagari_exec::{
    abi::representation::ValueType,
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
        interface::InterfaceCallContract,
    },
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication, PublicItem,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    native_import::{NativeImport, callables::NativeCallableApplication},
    updates::{CallRequirement, CanonicalOperand},
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{GenericParam, NominalTy, Ty, validation::types_in_scope},
};
use std::slice;

#[test]
fn bundled_artifacts_have_closed_executable_contracts() {
    for (name, bytes) in [
        (
            "core",
            include_bytes!("../../../../kagari-core-image/core.kbc").as_slice(),
        ),
        (
            "standard",
            include_bytes!("../../../../kagari-stdlib/image/standard.kbc").as_slice(),
        ),
    ] {
        let artifact =
            KbcArtifact::from_bytes(bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        audit(name, artifact);
    }
}

fn audit(name: &str, artifact: KbcArtifact) {
    assert!(
        artifact.portable_mir.is_none(),
        "{name}: audit expects a bytecode-only executable"
    );
    let verified = artifact
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    assert_closed(verified.bytecode().program());
}

#[test]
fn enum_instructions_do_not_reference_declaration_layouts() {
    let program = common::bare_bytecode(include_str!(
        "../../../tests/fixtures/language_foundation/closed-enum-layout.kgr"
    ));
    let artifact =
        KbcArtifact::from_program(program, Default::default(), &Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    assert!(decoded.source.is_none() && decoded.portable_mir.is_none());
    let verified = decoded
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    let program = verified.bytecode().program();
    assert_closed(program);
    let root = &program.modules[program.root.index()];
    let schema = root
        .enumerations
        .iter()
        .position(|layout| {
            layout.declaration.name() == Some("Packet")
                && !layout.arguments.iter().all(Ty::is_concrete)
        })
        .map(EnumId::new)
        .expect("the declaration still supplies a Native/Host schema");
    for reason in [
        "enum initializer layout or payload count",
        "enum pattern variant",
        "enum pattern payload",
    ] {
        let mut forged = program.clone();
        let root = &mut forged.modules[program.root.index()];
        let function = root
            .functions
            .iter_mut()
            .find(|function| function.name == "main")
            .unwrap();
        let slot = function
            .instructions
            .iter_mut()
            .find_map(|instruction| match (instruction, reason) {
                (
                    BytecodeInstruction::MakeEnum { enumeration, .. },
                    "enum initializer layout or payload count",
                )
                | (
                    BytecodeInstruction::TestEnumVariant { enumeration, .. },
                    "enum pattern variant",
                )
                | (
                    BytecodeInstruction::ReadEnumPayload { enumeration, .. },
                    "enum pattern payload",
                ) => Some(enumeration),
                _ => None,
            })
            .expect("fixture must exercise every enum operation");
        assert_ne!(*slot, schema);
        *slot = schema; // Leave the instruction's otherwise valid closed arguments intact.
        let id = function.id;
        assert_eq!(
            verify_program(&forged, &Default::default()),
            Err(BytecodeVerificationError::InvalidOperation {
                function: id,
                reason
            })
        );
    }
}

/// Declaration-owned enum schemas serve Native/Host application only.
pub(super) fn assert_closed(program: &BytecodeProgram) {
    for module in &program.modules {
        assert!(!module.types.contains(&ValueType::Generic));
        assert_types(module.module_slots.iter().map(|slot| &slot.contract.ty));
        assert!(
            module
                .paths
                .iter()
                .all(|path| path.root_ty != ValueType::Generic
                    && path.result_ty != ValueType::Generic)
        );
        for function in &module.functions {
            let metadata = &function.metadata;
            assert!(
                !metadata
                    .params
                    .iter()
                    .chain(&metadata.slots)
                    .chain([&metadata.return_type])
                    .any(|ty| *ty == ValueType::Generic)
            );
            assert_types(
                metadata
                    .semantic
                    .params
                    .values()
                    .chain(metadata.semantic.slots.values())
                    .chain(&metadata.semantic.result),
            );
            if let Some(required) = &metadata.semantic.protocol_adapter {
                assert_callable_requirement(required);
            }
            if let Some(identity) = &function.identity {
                assert_identity(identity);
            }
            for instruction in &function.instructions {
                match instruction {
                    BytecodeInstruction::Call {
                        callee: CallTarget::InterfaceMethod { contract, .. },
                        ..
                    } => assert_interface(contract),
                    BytecodeInstruction::Call {
                        callee:
                            CallTarget::ClosureRegister {
                                params,
                                return_type,
                                ..
                            },
                        ..
                    } => {
                        assert!(
                            !params
                                .iter()
                                .chain([return_type])
                                .any(|ty| *ty == ValueType::Generic)
                        );
                    }
                    BytecodeInstruction::MakeInterface { target, .. } => {
                        let ConstructionTarget::Declared {
                            arguments,
                            operations,
                            constructions,
                            ..
                        } = target;
                        assert_types(arguments);
                        assert_evidence(operations, constructions);
                    }
                    BytecodeInstruction::MakeEnum {
                        enumeration,
                        arguments,
                        ..
                    }
                    | BytecodeInstruction::TestEnumVariant {
                        enumeration,
                        arguments,
                        ..
                    }
                    | BytecodeInstruction::ReadEnumPayload {
                        enumeration,
                        arguments,
                        ..
                    } => {
                        assert_types(arguments);
                        assert_eq!(
                            &module.enumerations[enumeration.index()].arguments,
                            arguments
                        );
                    }
                    _ => {}
                }
            }
        }
        for layout in &module.structures {
            assert_types(
                layout
                    .arguments
                    .iter()
                    .chain(layout.fields.iter().map(|field| &field.ty)),
            );
        }
        for layout in &module.enumerations {
            let payloads = layout.variants.iter().flat_map(|variant| &variant.payload);
            if layout.arguments.iter().all(Ty::is_concrete) {
                assert_types(payloads);
            } else {
                assert_eq!(layout.declaration.module(), &module.identity);
                let parameters: Vec<_> = (0..layout.arguments.len())
                    .map(|position| GenericParam {
                        owner: (&layout.declaration).into(),
                        position,
                    })
                    .collect();
                assert_eq!(
                    layout.arguments,
                    parameters
                        .iter()
                        .map(GenericParam::as_type)
                        .collect::<Vec<_>>()
                );
                assert!(types_in_scope(payloads, &parameters, &Default::default()));
            }
        }
        for import in &module.native_imports {
            assert_native(import);
        }
        for item in &module.public_items {
            if let PublicItem::InterfaceTable(table) = item {
                assert_key(&table.key);
            }
        }
        for table in &module.interface_tables {
            assert_key(&table.key);
            assert_types(&table.arguments);
            for parent in &table.parents {
                assert_nominal(&parent.interface);
                assert_table(&parent.implementation);
            }
            if let Some(view) = &table.view {
                assert_nominal(&view.interface);
                for result in &view.results {
                    assert_table(&result.implementation);
                }
            }
        }
    }
    let evidence = &program.update_evidence;
    for source in &evidence.sources {
        source.bodies.iter().for_each(assert_identity);
        source.inputs.iter().for_each(assert_operand);
        source.calls.iter().for_each(assert_requirement);
    }
    for body in &evidence.bodies {
        assert_identity(&body.requirement.origin);
        assert_types(
            body.signature
                .params
                .iter()
                .chain([&body.signature.result])
                .chain(&body.captures),
        );
        body.requirement.calls.iter().for_each(assert_requirement);
        body.instructions
            .iter()
            .chain(&body.actual_instructions)
            .flat_map(|instruction| &instruction.operands)
            .for_each(assert_operand);
    }
    for target in &evidence.targets {
        assert_identity(&target.body);
        assert_identity(&target.application);
    }
    evidence.selections.iter().for_each(assert_requirement);
}

fn assert_types<'a>(types: impl IntoIterator<Item = &'a Ty>) {
    for ty in types {
        assert!(ty.is_concrete(), "open executable type: {ty:?}");
    }
}

fn assert_identity(mut identity: &ConcreteFunctionIdentity) {
    loop {
        assert_types(&identity.arguments);
        match identity.generated.as_deref() {
            Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                receiver,
                interface,
                ..
            })) => {
                assert_types([receiver]);
                if let Some(interface) = interface {
                    assert_nominal(interface);
                }
            }
            Some(GeneratedEntry::BridgeWrapper(wrapper)) => assert_key(&wrapper.table),
            _ => {}
        }
        let Some(parent) = identity.enclosing() else {
            break;
        };
        identity = parent;
    }
}

fn assert_key(key: &InterfaceTableKey) {
    assert!(key.valid(), "invalid table key: {key:?}");
}

fn assert_table(table: &InterfaceTableApplication) {
    assert_key(&table.key);
    assert_types(&table.arguments);
}

fn assert_nominal(nominal: &NominalTy) {
    assert_types(
        nominal
            .arguments
            .iter()
            .chain(nominal.associated_types.values()),
    );
}

fn assert_callable_requirement(requirement: &NativeCallableRequirement) {
    assert_types(requirement.arguments.iter().chain([&requirement.receiver]));
    assert_nominal(&requirement.interface);
}

fn assert_interface(call: &InterfaceCallContract) {
    assert!(call.receiver.is_none() && call.arguments.is_empty());
    assert_nominal(&call.interface);
    for fact in &call.normalizations {
        // Unnormalized projections are legitimate, but not free source binders.
        assert!(!fact.source.contains_parameter() && !fact.source.contains_self_type());
        assert_types([&fact.result]);
    }
    assert_evidence(&call.operations, &call.constructions);
}

fn assert_native(import: &NativeImport) {
    assert_identity(&import.instance);
    assert_types(
        import
            .signature
            .params
            .iter()
            .chain([&import.signature.result]),
    );
    if let Some(adapter) = &import.result_adapter {
        assert_types([&adapter.receiver]);
        assert_table(&adapter.implementation);
    }
    assert_evidence(&import.callables, &[]);
}

fn assert_evidence(
    operations: &[NativeCallableApplication],
    constructions: &[ConstructionWitness],
) {
    let mut pending: Vec<_> = operations
        .iter()
        .map(EvidenceRef::Operation)
        .chain(constructions.iter().map(EvidenceRef::Construction))
        .collect();
    while let Some(node) = pending.pop() {
        match node {
            EvidenceRef::Operation(call) => {
                assert!(call.structurally_valid());
                assert_identity(&call.instance);
                assert_callable_requirement(&call.requirement);
                assert_types(call.signature.params.iter().chain([&call.signature.result]));
            }
            EvidenceRef::Construction(witness) => {
                assert_types([&witness.requirement.receiver]);
                assert_nominal(&witness.requirement.interface);
                if let ConstructionSelection::Declared { implementation, .. } = &witness.selection {
                    assert_table(implementation);
                }
            }
        }
        let (operations, constructions) = node.children();
        pending.extend(operations.iter().map(EvidenceRef::Operation));
        pending.extend(constructions.iter().map(EvidenceRef::Construction));
    }
}

fn assert_requirement(requirement: &CallRequirement) {
    match requirement {
        CallRequirement::Direct(identity) => assert_identity(identity),
        CallRequirement::Interface(call) => assert_interface(call),
        CallRequirement::Native(import) => assert_native(import),
        CallRequirement::Operation(operation) => {
            assert_evidence(slice::from_ref(operation.as_ref()), &[])
        }
        CallRequirement::Construction(witness) => {
            assert_evidence(&[], slice::from_ref(witness.as_ref()))
        }
        CallRequirement::Layout(ty) => assert_types([ty]),
        CallRequirement::Unknown(_) => {}
        CallRequirement::RetainedBody(body) => assert_identity(body),
    }
}

fn assert_operand(operand: &CanonicalOperand) {
    match operand {
        CanonicalOperand::Type(ty) => assert_types([ty]),
        CanonicalOperand::Application(identity) => assert_identity(identity),
        CanonicalOperand::Table(table) => assert_table(table),
        _ => {}
    }
}
