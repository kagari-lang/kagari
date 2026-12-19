use crate::source::{
    admission::{AdmissionError, CheckedCompilation},
    lower::{MirLoweringError, module_contract},
    program::{SourceProgramError, lower_program_with_demands},
};
use crate::tests::{common::source_free_compact, provider};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    program::contract::HostField,
    verify::{VerifiedCompactProgram, VerifyError},
    word::{Opcode, Operands, encode},
};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::{PublicItem, verify},
    ids::FunctionRef,
};
use kagari_mir::{
    function::{MirFunction, MirModule},
    instruction::{CallTarget, Instruction, Terminator},
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::assert_matches;

#[test]
fn sealed_host_type_does_not_authorize_a_new_native_entry() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "bounce.kgr",
            include_str!("../../../../tests/fixtures/host-evidence-only.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = SemanticDb::default();
    let source = sources.snapshot();
    let signatures = database.snapshot(source.clone(), &cancel).unwrap();
    let game = signatures
        .modules()
        .find(|file| file.source().module_identity().path_eq(&["game"]))
        .unwrap()
        .source();
    let owner = DefinitionId::root(game.module_identity().clone()).unwrap();
    let player = owner.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let schema = TypeDeclaration {
        declaration: player,
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::Opaque,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    let evidence = ExecutableModule {
        identity: game.module_identity().clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![schema],
        host_fields: vec![],
    };
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let Err(AdmissionError::MissingNativeEvidence(entry)) =
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(game.module_identity(), &evidence)],
            &cancel,
        )
    else {
        panic!("a Host schema cannot authorize an authored Native callable")
    };
    assert_eq!(entry.name(), Some("bounce"));
}

#[test]
fn host_field_lowering_preserves_current_location_and_external_schema() {
    let cancel = Default::default();
    let caller_owner = ModuleIdentity::root("relay");
    let provider_owner = ModuleIdentity::new("example", ["roots"]).unwrap();
    let mut sources = SourceDatabase::default();
    let root = provider::document(
        &mut sources,
        "relay.kgr",
        &caller_owner,
        include_str!("../../../../tests/fixtures/registered-host-fields.kgr"),
    );
    provider::document(
        &mut sources,
        "roots.kgr",
        &provider_owner,
        include_str!("../../../../tests/fixtures/host-field-provider.kgr"),
    );
    let source = provider::with_dependency(
        sources.snapshot(),
        &caller_owner,
        "example",
        &provider_owner,
    );
    let mut database = SemanticDb::default();
    let owner = DefinitionId::root(provider_owner.clone()).unwrap();
    let host = |name| owner.child(DefinitionKind::HostType, name, 0).unwrap();
    let player = host("Player");
    let child = host("Child");
    let audit = host("Audit");
    let member = |owner: &DefinitionId, name| {
        HostFieldRef::new(owner.child(DefinitionKind::Field, name, 0).unwrap()).unwrap()
    };
    let baseline = member(&player, "baseline");
    let hp = member(&child, "hp");
    let boxed = member(&player, "boxed");
    let schema = |declaration: &DefinitionId, fields| TypeDeclaration {
        declaration: declaration.clone(),
        definition: TypeDef {
            name: declaration.name().unwrap().into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields,
        },
    };
    let field_def = |name: &str, ty, visibility, mutable| FieldDef {
        name: name.into(),
        ty,
        visibility,
        mutable,
        host_policy: Some(HostFieldPolicy { readable: true }),
    };
    let schemas = vec![
        schema(
            &player,
            vec![
                field_def(
                    "parent",
                    Ty::host(player.clone()),
                    Visibility::Private,
                    false,
                ),
                field_def(
                    "baseline",
                    Ty::host(child.clone()),
                    Visibility::Public,
                    false,
                ),
                field_def(
                    "boxed",
                    Ty::structure(NominalTy {
                        declaration: owner.child(DefinitionKind::Struct, "Boxed", 0).unwrap(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    }),
                    Visibility::Public,
                    false,
                ),
            ],
        ),
        schema(
            &child,
            vec![
                field_def(
                    "hp",
                    Ty::builtin(BuiltinType::I32),
                    Visibility::Public,
                    true,
                ),
                field_def("audit", Ty::host(audit.clone()), Visibility::Private, false),
            ],
        ),
        // Audit never appears in the client’s slot types or field operands.
        schema(&audit, vec![]),
    ];
    let evidence = ExecutableModule {
        identity: provider_owner.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: schemas.clone(),
        host_fields: vec![hp.clone(), boxed.clone(), baseline.clone()],
    };
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let admit = |evidence: &ExecutableModule| {
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&provider_owner, evidence)],
            &cancel,
        )
        .unwrap()
    };
    let input = admit(&evidence);
    let provider = input.module(&provider_owner).unwrap();
    let abi = module_contract(provider, &Default::default()).unwrap();
    for schema in &schemas {
        assert!(
            abi.public_items
                .contains(&PublicItem::Type(schema.definition.clone()))
        );
    }
    verify::validate(&abi.public_items, &provider_owner, &cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let caller = mir
        .modules()
        .iter()
        .find(|m| &m.identity == mir.root())
        .unwrap();
    assert_eq!(caller.external_types.len(), schemas.len());
    assert!(
        schemas
            .iter()
            .all(|schema| caller.external_types.contains(schema))
    );
    assert_relay_order(caller, &baseline, &hp);

    let bytecode = source_free_compact(&mir, &cancel);
    let decoded = bytecode.program();
    let root = decoded.root;
    let caller_bytecode = &decoded.modules[root.index()];
    assert_eq!(caller_bytecode.host_fields.len(), 3);
    let refers = |request: &HostField, id: &HostFieldRef| {
        request.owner == Ty::host(id.owner().clone())
            && Some(request.binding.as_str()) == id.field().name()
    };
    assert!([&baseline, &hp, &boxed].into_iter().all(|field| {
        caller_bytecode
            .host_fields
            .iter()
            .any(|item| refers(item, field))
    }));
    let caller_body = |name| {
        decoded
            .functions
            .iter()
            .enumerate()
            .find_map(|(index, body)| {
                let id = FunctionRef::new(index);
                (bytecode.owner_module(id) == Some(root)
                    && body.identity.declaration.name() == Some(name))
                .then_some(id)
            })
            .unwrap()
    };
    let update = caller_body("update_boxed");
    let mut operations = Vec::new();
    for instruction in bytecode.instructions(update).unwrap() {
        match (instruction.opcode, instruction.operands) {
            (Opcode::HostGetFieldRef, Operands::Field { field, .. }) => {
                assert!(refers(&caller_bytecode.host_fields[field as usize], &boxed));
                operations.push("get boxed");
            }
            (Opcode::SetStructFieldScalar, _) => operations.push("write count"),
            (Opcode::HostSetFieldScalar | Opcode::HostSetFieldRef, _) => {
                panic!("GC field assignment must not copy back to Host")
            }
            _ => (),
        }
    }
    assert_eq!(operations, ["get boxed", "write count", "get boxed"]);

    let relay = caller_body("relay");
    let invalid = u32::try_from(caller_bytecode.host_fields.len()).unwrap();
    let setter = bytecode
        .instructions(relay)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::HostSetFieldScalar)
        .unwrap();
    let Operands::Field {
        receiver,
        value,
        field,
    } = setter.operands
    else {
        panic!("Host setter requires a field operand");
    };
    assert!(refers(&caller_bytecode.host_fields[field as usize], &hp));
    let mut read_only = decoded.clone();
    read_only.modules[root.index()].host_fields[field as usize].write = false;
    assert_matches!(
        VerifiedCompactProgram::new(read_only, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "host field access",
            ..
        }
    );
    let replacement = encode(
        setter.opcode,
        Operands::Field {
            receiver,
            value,
            field: invalid,
        },
    )
    .unwrap();
    let mut wrong_field = decoded.clone();
    wrong_field.functions[relay.index()].words[setter.start_pc..setter.next_pc]
        .copy_from_slice(replacement.as_words());
    assert_matches!(
        VerifiedCompactProgram::new(wrong_field, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "host field descriptor",
            ..
        }
    );

    let mut forged = caller.clone().into_unverified();
    forged
        .external_types
        .iter_mut()
        .find(|schema| schema.declaration == child)
        .unwrap()
        .definition
        .fields[0]
        .mutable = false;
    assert_eq!(
        verify_mir(forged, &cancel).unwrap_err().kind,
        MirVerificationErrorKind::ReadOnlyField
    );

    // A binding for the writable leaf is not authority to read its intermediate receiver.
    let incomplete = ExecutableModule {
        host_fields: vec![hp, boxed],
        ..evidence
    };
    assert!(matches!(
        lower_program_with_demands(&admit(&incomplete), &Default::default(), None),
        Err(SourceProgramError::Lowering {
            error: MirLoweringError::MissingBinding("no registered binding for checked Host field"),
            ..
        })
    ));
}

fn assert_relay_order(caller: &MirModule, baseline: &HostFieldRef, hp: &HostFieldRef) {
    let relay = caller.functions.iter().find(|f| f.name == "relay").unwrap();
    let steps = |stop| {
        let mut steps = Vec::new();
        let mut captured_array = None;
        let mut replacement = None;
        let mut committed = false;
        let mut index = None;
        let mut value = None;
        let mut player = None;
        let mut child = None;
        for instruction in relay_instructions(relay, stop) {
            match instruction {
                Instruction::LoadLocal { dst, local } if *local == relay.params[1].local => {
                    replacement = Some(*dst);
                }
                Instruction::Call {
                    callee: CallTarget::Function(id),
                    dst,
                    ..
                } => {
                    let name = caller.functions[id.index()].name.as_str();
                    match name {
                        "select_target" => captured_array = dst.value(),
                        "index" => index = dst.value(),
                        "delta" => value = dst.value(),
                        other => panic!("unexpected relay call: {other}"),
                    }
                    steps.push(name);
                }
                Instruction::ReadAggregateIndex {
                    dst,
                    base,
                    index: operand,
                } => {
                    assert_eq!(Some(*base), captured_array);
                    assert_eq!(Some(*operand), index);
                    player = Some(*dst);
                    steps.push("index read");
                }
                Instruction::HostGetField {
                    dst,
                    receiver,
                    field,
                } if field == baseline => {
                    assert_eq!(
                        Some(*receiver),
                        if committed { replacement } else { player }
                    );
                    child = Some(*dst);
                    steps.push("get baseline");
                }
                Instruction::HostGetField {
                    receiver, field, ..
                } => {
                    assert_eq!(field, hp);
                    assert_eq!(Some(*receiver), child);
                    steps.push("get hp");
                }
                Instruction::HostSetField {
                    receiver,
                    field,
                    value: operand,
                } => {
                    assert_eq!(field, hp);
                    assert_eq!(Some(*receiver), child);
                    assert_eq!(Some(*operand), value);
                    committed = true;
                    steps.push("set hp");
                }
                _ => (),
            }
        }
        steps
    };
    assert_eq!(steps(true), ["select_target", "index"]);
    assert_eq!(
        steps(false),
        [
            "select_target",
            "index",
            "delta",
            "index read",
            "get baseline",
            "set hp",
            "get baseline",
            "get hp"
        ]
    );
}

// The fixture has one `if stop` and no loops. Walk the chosen branch rather
// than treating basic-block storage order as execution order.
fn relay_instructions(function: &MirFunction, stop: bool) -> Vec<&Instruction> {
    let mut instructions = Vec::new();
    let mut next = function.entry;
    for _ in &function.blocks {
        let block = &function.blocks[next.index()];
        instructions.extend(&block.instructions);
        next = match block.terminator.as_ref().unwrap() {
            Terminator::Jump(target) => *target,
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => {
                if stop {
                    *then_block
                } else {
                    *else_block
                }
            }
            Terminator::Return(_) => return instructions,
            other => panic!("unexpected relay terminator: {other:?}"),
        };
    }
    panic!("relay did not return")
}
