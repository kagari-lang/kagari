use super::*;
use crate::reload::ReloadValidationError;
#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::test_support::native::program::{ProgramFixture, certify};
use crate::{module::dispatch::CallRouteKind, test_support::update_programs, value::EnumTag};
use kagari_bytecode::module::CallableTarget;
use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{CallTarget, EnumId},
    program::verified::VerifiedBytecodeProgram,
};
use kagari_common::identity::ModuleIdentity;
use kagari_common::identity::definition::DefinitionId;
use kagari_contract::declarations::{TypeDeclaration, TypeDef, TypeDefKind};
use kagari_contract::{
    effects::EffectSet,
    layout::{EnumLayout, EnumVariantLayout},
};
use kagari_types::{declaration::VariantDef, ty::NominalTy};

fn imported_program() -> BytecodeProgram {
    let mut supplier = BytecodeModule::default();
    supplier.identity = supplier.identity.child("supplier").unwrap();
    add_static(&mut supplier, "shared", scalar(), true, Visibility::Public);
    let mut reader = supplier.functions[0].clone();
    reader.name = "read".into();
    reader.slot_count = 1;
    reader.metadata.slots = vec![ValueType::I32];
    reader.metadata.semantic.slots.insert(0, scalar());
    reader.metadata.effects = EffectSet::module_read();
    reader.instructions = vec![
        BytecodeInstruction::LoadModule {
            dst: Slot::new(0),
            slot: ModuleSlot::new(0),
        },
        BytecodeInstruction::Return(Some(Slot::new(0))),
    ];
    reader.metadata.origins = (0..2)
        .map(|instruction| InstructionOrigin {
            instruction,
            span: Default::default(),
            line: None,
            column: None,
        })
        .collect();
    let mut consumer = BytecodeModule {
        module_slots: supplier.module_slots.clone(),
        dependencies: vec![ModuleRef::new(0)],
        types: vec![ValueType::I32],
        function_table: vec![FunctionRecord {
            id: reader.id,
            identity: None,
            name: reader.name.clone(),
            params: vec![],
            return_type: ValueType::I32,
            effects: reader.metadata.effects,
        }],
        functions: vec![reader],
        ..Default::default()
    };
    consumer.identity = consumer.identity.child("consumer").unwrap();
    let mut alias = consumer.clone();
    alias.identity = ModuleIdentity::new(consumer.identity.package().clone(), ["alias"]).unwrap();
    consumer.dependencies.push(ModuleRef::new(2));
    ProgramFixture {
        exports: Default::default(),
        root: ModuleRef::new(1),
        modules: vec![supplier, consumer, alias],
    }
    .build()
}

#[test]
fn source_free_imports_round_trip_and_bind_to_one_cell_without_initializing() {
    let code = imported_program();
    let verified = VerifiedBytecodeProgram::new(code, &Default::default()).unwrap();
    let artifact =
        KbcArtifact::from_verified(verified, Default::default(), &Default::default()).unwrap();
    let bytes = artifact.to_bytes().unwrap();
    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    let adopted = decoded;
    let verified = adopted
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    let mut runtime = Runtime::default();
    let loaded_program = runtime
        .load_verified_program(
            "imports",
            VerifiedProgram::from_bytecode(verified.into_bytecode()),
        )
        .unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let owner = loaded.member(ModuleRef::new(0)).unwrap();
    let alias = loaded.member(ModuleRef::new(2)).unwrap();
    assert_eq!(
        cell(&runtime.modules, &owner, 0),
        cell(&runtime.modules, &loaded, 0)
    );
    assert_eq!(
        cell(&runtime.modules, &alias, 0),
        cell(&runtime.modules, &loaded, 0)
    );
    assert!(matches!(
        runtime
            .module_instance_snapshot(&loaded)
            .unwrap()
            .module_slots[0],
        StaticState::Uninitialized(_)
    ));
    let mut session = runtime
        .begin_execution(&loaded, runtime.execution_options())
        .unwrap();
    assert!(matches!(
        session
            .runtime_mut()
            .module_instance_snapshot(&loaded)
            .unwrap()
            .module_slots
            .remove(0),
        StaticState::Uninitialized(_)
    ));
    drop(session);
    ready(&mut runtime, &owner, 0, &RootedValue::from(7));
    assert_eq!(read_i32(&mut runtime, &alias, ModuleSlot::new(0)), 7);
    runtime
        .write_module_slot(&loaded, ModuleSlot::new(0), &RootedValue::from(42))
        .unwrap();
    assert_eq!(read_i32(&mut runtime, &owner, ModuleSlot::new(0)), 42);
}

#[test]
fn source_free_verification_rejects_forged_static_contracts_and_initializer_authority() {
    for mutation in 0..9 {
        let mut code = imported_program();
        VerifiedBytecodeProgram::new(code.clone(), &Default::default()).unwrap();
        match mutation {
            0 => code.modules[1].dependencies.clear(),
            1 => code.modules[1].module_slots[0].contract.ty = Ty::Builtin(BuiltinType::I8),
            2 => code.modules[1].module_slots[0].initializer = FunctionRef::new(99),
            3 => code.modules[0].functions[0].metadata.semantic.result = None,
            4 => code.modules[1].functions[0]
                .metadata
                .semantic
                .slots
                .insert(0, Ty::Builtin(BuiltinType::I8))
                .map(|_| ())
                .unwrap_or(()),
            5 => {
                code.modules[0].module_slots[0].contract.mutable = false;
                let contract = code.modules[0].module_slots[0].contract.clone();
                code.modules[0].public_items = vec![PublicItem::Static(contract)];
                code.modules[1].module_slots = code.modules[0].module_slots.clone();
                code.modules[2].module_slots = code.modules[0].module_slots.clone();
                let function = &mut code.modules[1].functions[0];
                function.instructions.insert(
                    1,
                    BytecodeInstruction::StoreModule {
                        slot: ModuleSlot::new(0),
                        src: Slot::new(0),
                    },
                );
                function.metadata.origins.push(InstructionOrigin {
                    instruction: 2,
                    span: Default::default(),
                    line: None,
                    column: None,
                });
                // With mutability restored this is valid: rejection must not be
                // caused by a missing terminator, origin or effect declaration.
                let mut writable = code.clone();
                for module in &mut writable.modules {
                    module.module_slots[0].contract.mutable = true;
                }
                writable.modules[0].public_items = vec![PublicItem::Static(
                    writable.modules[0].module_slots[0].contract.clone(),
                )];
                let writable = certify(writable);
                VerifiedBytecodeProgram::new(writable, &Default::default()).unwrap();
                code = certify(code);
            }
            6 => {
                code.modules[1].functions[0].instructions[0] = BytecodeInstruction::Call {
                    dst: Some(Slot::new(0)),
                    callee: CallTarget::ModuleFunction {
                        module: ModuleRef::new(0),
                        function: FunctionRef::new(0),
                    },
                    args: vec![],
                }
            }
            7 => code.modules[0].functions[0].metadata.effects.may_suspend = true,
            _ => code.modules[0].module_slots[0].contract.visibility = Visibility::Private,
        }
        assert!(
            VerifiedBytecodeProgram::new(code, &Default::default()).is_err(),
            "mutation {mutation}"
        );
    }
}

#[test]
fn persistent_cell_callback_cycles_follow_joint_graph_edges_and_retirement() {
    let mut runtime = Runtime::default();
    let code = callback_program();
    let old_program = load_bytecode(&mut runtime, "callbacks", code.clone()).unwrap();
    let old = runtime.select_program(&old_program).unwrap();
    let closure = retained_callback(&mut runtime, &old);
    ready(&mut runtime, &old, 0, &closure);
    drop(closure);
    let candidate = runtime
        .stage_reload_program(&old_program, None, code.clone())
        .unwrap();
    let current = candidate.module().clone();
    runtime.publish_staged_reload(candidate).unwrap();
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(old.key()).is_some());
    let replacement = retained_callback(&mut runtime, &current);
    runtime
        .write_module_slot(&current, ModuleSlot::new(0), &replacement)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(old.key()).is_none());
    let root = replacement;
    // Loading the same label preserves the previous installation. Explicit
    // retirement removes its current root; the retained value still owns the cycle.
    runtime
        .modules
        .revoke_publications(&mut runtime.memory, &runtime.resources)
        .unwrap();
    let fresh_program = load_bytecode(&mut runtime, "callbacks", code).unwrap();
    let fresh = runtime.select_program(&fresh_program).unwrap();
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(current.key()).is_some());
    drop(root);
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(current.key()).is_none());
    assert_eq!(runtime.modules.inner.borrow().cells.len(), 1);
    assert!(matches!(
        runtime
            .module_instance_snapshot(&fresh)
            .unwrap()
            .module_slots[0],
        StaticState::Uninitialized(_)
    ));
}

#[test]
fn empty_variant_does_not_hide_changed_private_payload_schema() {
    let mut runtime = Runtime::default();
    let mut module = BytecodeModule::default();
    let root = DefinitionId::root((module.identity).clone()).unwrap();
    let declaration = (root).child(DefinitionKind::Enum, "Choice", 0).unwrap();
    let empty = (declaration)
        .child(DefinitionKind::Variant, "Empty", 0)
        .unwrap();
    let data = (declaration)
        .child(DefinitionKind::Variant, "Data", 0)
        .unwrap();
    module.enumerations.push(EnumLayout {
        declaration: declaration.clone(),
        arguments: vec![],
        variants: vec![
            EnumVariantLayout {
                declaration: empty,
                payload: vec![],
                reports_failure: false,
                shape: Default::default(),
            },
            EnumVariantLayout {
                declaration: data,
                payload: vec![array_type()],
                reports_failure: false,
                shape: Default::default(),
            },
        ],
    });
    module.private_types.push(TypeDeclaration {
        declaration: declaration.clone(),
        definition: TypeDef {
            name: "Choice".into(),
            kind: TypeDefKind::Enum,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: module.enumerations[0]
                .variants
                .iter()
                .map(|variant| VariantDef {
                    name: variant.declaration.name().unwrap().into(),
                    payload: variant.payload.clone(),
                    reports_failure: variant.reports_failure,
                    shape: variant.shape.clone(),
                })
                .collect(),
        },
    });
    add_static(
        &mut module,
        "choice",
        Ty::Enum(NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        }),
        true,
        Visibility::Private,
    );
    let mut code = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![module],
        exports: Default::default(),
    }
    .build();
    let old_program = load_bytecode(&mut runtime, "choice", code.clone()).unwrap();
    let old = runtime.select_program(&old_program).unwrap();
    let empty_value = runtime
        .alloc_enum(
            EnumTag::Declared(old.enum_variant(EnumId::new(0), 0).unwrap()),
            &[],
        )
        .unwrap();
    ready(&mut runtime, &old, 0, &empty_value);
    let compatible = runtime
        .stage_reload_program(&old_program, None, code.clone())
        .unwrap();
    let current = compatible.module().clone();
    runtime.publish_staged_reload(compatible).unwrap();
    let payload = vec![Ty::Array(Box::new(Ty::Builtin(BuiltinType::Bool)))];
    code.modules[0].enumerations[0].variants[1].payload = payload.clone();
    code.modules[0].private_types[0].definition.variants[1].payload = payload;
    let verified = VerifiedProgram::new(code, &Default::default()).unwrap();
    assert!(matches!(
        runtime.stage_reload_verified_program(&old_program, None, verified),
        Err(ReloadValidationError::DeclarationContractMismatch { .. })
    ));

    let read = runtime
        .read_module_slot(&current, ModuleSlot::new(0))
        .unwrap();
    assert_same(&mut runtime, &read, &empty_value);
    assert_eq!(
        runtime.modules.current_for(&current).unwrap().key(),
        current.key()
    );
}

#[test]
fn allocation_failure_invalidates_candidate_records_without_touching_published_cells() {
    let mut runtime = Runtime::default();
    let code = program(scalar(), true);
    let old_program = load_bytecode(&mut runtime, "exhaustion", code.clone()).unwrap();
    let old = runtime.select_program(&old_program).unwrap();
    ready(&mut runtime, &old, 0, &RootedValue::from(42));
    runtime.modules.inner.borrow_mut().next_cell = u64::MAX;
    assert!(
        runtime
            .stage_reload_program(&old_program, None, code)
            .is_err()
    );
    let unavailable = runtime
        .modules
        .inner
        .borrow()
        .records
        .keys()
        .copied()
        .filter(|key| *key != old.key())
        .collect::<Vec<_>>();
    assert_eq!(unavailable.len(), 1);
    assert!(runtime.modules.loaded(unavailable[0]).is_none());
    assert_eq!(runtime.modules.current_for(&old).unwrap().key(), old.key());
    assert_eq!(read_i32(&mut runtime, &old, ModuleSlot::new(0)), 42);
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(unavailable[0]).is_none());
    assert_eq!(runtime.modules.inner.borrow().cells.len(), 1);
}

#[test]
fn cycles_between_retired_installation_cells_are_collectible_together() {
    let mut runtime = Runtime::default();
    let code = callback_program();
    let left_program = load_bytecode(&mut runtime, "left", code.clone()).unwrap();
    let left = runtime.select_program(&left_program).unwrap();
    let right_program = load_bytecode(&mut runtime, "right", code.clone()).unwrap();
    let right = runtime.select_program(&right_program).unwrap();
    let from_left = retained_callback(&mut runtime, &left);
    let from_right = retained_callback(&mut runtime, &right);
    ready(&mut runtime, &left, 0, &from_right);
    drop(from_right);
    ready(&mut runtime, &right, 0, &from_left);
    let root = from_left;
    runtime
        .modules
        .revoke_publications(&mut runtime.memory, &runtime.resources)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(left.key()).is_some());
    assert!(runtime.modules().loaded(right.key()).is_some());
    drop(root);
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(left.key()).is_none());
    assert!(runtime.modules().loaded(right.key()).is_none());
    assert_eq!(runtime.gc_stats().objects, 0);
    assert!(runtime.modules.inner.borrow().cells.is_empty());
}

fn callback_program() -> BytecodeProgram {
    update_programs::bytecode(
        include_str!("../../../../tests/fixtures/execution/static-callback-cycle.kgr"),
        None,
    )
}

fn retained_callback(runtime: &mut Runtime, module: &ExecutableModule) -> RootedValue {
    let function = module
        .bytecode
        .functions
        .iter()
        .find(|function| {
            function.metadata.return_type == ValueType::Unit
                && module
                    .bind_call_route(CallableTarget::Script(function.id))
                    .unwrap()
                    .kind()
                    == CallRouteKind::BodyOwned
        })
        .unwrap();
    let mut cx = ConversionContext::new(runtime, module).unwrap();
    let value = cx
        .allocate_script_closure(function.id, &[], None, ClosureMode::Retained)
        .unwrap();
    cx.retain(&value).unwrap()
}
