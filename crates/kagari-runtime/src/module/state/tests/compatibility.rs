use super::*;
use crate::reload::ReloadValidationError;
#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::test_support::native::program::ProgramFixture;
use kagari_bytecode::verifier::BytecodeVerificationError;
use kagari_common::identity::definition::DefinitionId;
use kagari_contract::declarations::{
    FieldDef, FnDecl, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
};
use kagari_contract::{
    layout::{StructFieldLayout, StructLayout},
    types::TraitContract,
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    ty::{GenericParam, NominalTy},
};

fn boxed(module: &BytecodeModule, item: Ty) -> StructLayout {
    let root = DefinitionId::root((module.identity).clone()).unwrap();
    let declaration = (root).child(DefinitionKind::Struct, "Box", 0).unwrap();
    let nominal = Ty::Struct(NominalTy {
        declaration: declaration.clone(),
        arguments: vec![item.clone()],
        associated_types: Default::default(),
    });
    StructLayout {
        declaration: declaration.clone(),
        arguments: vec![item.clone()],
        fields: vec![
            StructFieldLayout {
                declaration: (declaration)
                    .child(DefinitionKind::Field, "value", 0)
                    .unwrap(),
                name: "value".into(),
                ty: item,
                mutable: true,
                visibility: Visibility::Private,
            },
            StructFieldLayout {
                declaration: (declaration)
                    .child(DefinitionKind::Field, "next", 0)
                    .unwrap(),
                name: "next".into(),
                ty: Ty::Array(Box::new(nominal)),
                mutable: true,
                visibility: Visibility::Private,
            },
        ],
    }
}

fn fixture() -> BytecodeProgram {
    let mut module = BytecodeModule::default();
    let layout = boxed(&module, scalar());
    let ty = Ty::Struct(NominalTy {
        declaration: layout.declaration.clone(),
        arguments: layout.arguments.clone(),
        associated_types: Default::default(),
    });
    let parameter = GenericParam {
        owner: (&layout.declaration).into(),
        position: 0,
    };
    let template = boxed(&module, parameter.as_type());
    module.private_types.push(TypeDeclaration {
        declaration: template.declaration,
        definition: TypeDef {
            name: "Box".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![parameter],
            bounds: vec![],
            variants: vec![],
            fields: template
                .fields
                .into_iter()
                .map(|field| FieldDef {
                    name: field.name,
                    ty: field.ty,
                    mutable: field.mutable,
                    visibility: field.visibility,
                    host_policy: None,
                })
                .collect(),
        },
    });
    module.structures.push(layout);
    add_static(&mut module, "integers", ty, true, Visibility::Private);
    ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![module],
        exports: Default::default(),
    }
    .build()
}

fn metadata(code: BytecodeProgram) -> BytecodeProgram {
    ProgramFixture::from(code).build()
}

#[test]
fn adding_an_unrelated_specialization_and_reordering_layouts_preserves_cells() {
    let mut runtime = Runtime::default();
    let mut code = fixture();
    let old_program = load_bytecode(&mut runtime, "boxes", metadata(code.clone())).unwrap();
    let old = runtime.select_program(&old_program).unwrap();
    let boolean = boxed(&code.modules[0], Ty::Builtin(BuiltinType::Bool));
    let ty = Ty::Struct(NominalTy {
        declaration: boolean.declaration.clone(),
        arguments: boolean.arguments.clone(),
        associated_types: Default::default(),
    });
    code.modules[0].structures.insert(0, boolean);
    add_static(
        &mut code.modules[0],
        "booleans",
        ty,
        false,
        Visibility::Private,
    );
    let candidate = runtime
        .stage_reload_program(&old_program, None, metadata(code.clone()))
        .expect("adding Box<bool> must not change the Box<i32> storage contract");
    let current = candidate.module().clone();
    runtime.publish_staged_reload(candidate).unwrap();
    assert_eq!(
        cell(&runtime.modules, &old, 0),
        cell(&runtime.modules, &current, 0)
    );
    assert_ne!(
        cell(&runtime.modules, &current, 0),
        cell(&runtime.modules, &current, 1)
    );
    code.modules[0].structures.reverse();
    let candidate = runtime
        .stage_reload_program(&old_program, None, metadata(code))
        .expect("physical layout order is not the applied schema");
    let next = candidate.module().clone();
    runtime.publish_staged_reload(candidate).unwrap();
    for slot in 0..2 {
        assert_eq!(
            cell(&runtime.modules, &current, slot),
            cell(&runtime.modules, &next, slot)
        );
    }
}

#[test]
fn private_interface_signatures_follow_applied_payloads_not_layout_inventory() {
    let mut runtime = Runtime::default();
    let mut code = fixture();
    let module = &mut code.modules[0];
    let root = DefinitionId::root((module.identity).clone()).unwrap();
    let declaration = (root).child(DefinitionKind::Trait, "Factory", 0).unwrap();
    (declaration)
        .child(DefinitionKind::Method, "make", 0)
        .unwrap();
    let output = module.module_slots[0].contract.ty.clone();
    module.trait_contracts.push(TraitContract {
        declaration: declaration.clone(),
        abi: TraitDef {
            name: "Factory".into(),
            generic_params: vec![],
            bounds: vec![],
            supertraits: vec![],
            associated_consts: vec![],
            associated_types: vec![],
            conversion_adapter: None,
            methods: vec![FnDecl {
                implementation: CallableImplementation::Required,
                host_policy: None,
                method_policy: Default::default(),
                signature: FnSignatureCore {
                    name: "make".into(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: vec![Param {
                        name: "self".into(),
                        ty: Ty::SelfType(declaration.clone()),
                        mutable: false,
                    }],
                    return_type: output,
                },
            }],
        },
    });
    let ty = Ty::Trait(NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    });
    module.module_slots[0].contract.ty = ty.clone();
    module.functions[0].metadata.semantic.result = Some(ty);
    let old_program = load_bytecode(&mut runtime, "factory", metadata(code.clone())).unwrap();
    let boolean = boxed(&code.modules[0], Ty::Builtin(BuiltinType::Bool));
    code.modules[0].structures.insert(0, boolean);
    let candidate = runtime
        .stage_reload_program(&old_program, None, metadata(code.clone()))
        .unwrap();
    let current = candidate.module().clone();
    runtime.publish_staged_reload(candidate).unwrap();
    for contract in [false, true] {
        let mut changed = code.clone();
        if contract {
            changed.modules[0].trait_contracts[0].abi.methods[0]
                .signature
                .return_type = Ty::Builtin(BuiltinType::Bool);
        } else {
            let module = &mut changed.modules[0];
            module.private_types[0].definition.fields[0].mutable = false;
            for layout in &mut module.structures {
                layout.fields[0].mutable = false;
            }
        }
        let verified = VerifiedProgram::new(metadata(changed), &Default::default()).unwrap();
        assert!(matches!(
            runtime.stage_reload_verified_program(&old_program, None, verified),
            Err(ReloadValidationError::DeclarationContractMismatch { .. })
        ));
    }
    assert_eq!(
        runtime.modules.current_for(&current).unwrap().key(),
        current.key()
    );
}

#[test]
fn selected_specialization_and_recursive_payload_changes_are_rejected() {
    let mut runtime = Runtime::default();
    let code = fixture();
    let old_program = load_bytecode(&mut runtime, "boxes", metadata(code.clone())).unwrap();
    let old = runtime.select_program(&old_program).unwrap();
    for recursive in [false, true] {
        let mut changed = code.clone();
        let boolean = boxed(&changed.modules[0], Ty::Builtin(BuiltinType::Bool));
        changed.modules[0].structures.push(boolean.clone());
        let layout = &mut changed.modules[0].structures[0];
        if recursive {
            layout.fields[1].ty = Ty::Array(Box::new(Ty::Struct(NominalTy {
                declaration: boolean.declaration.clone(),
                arguments: boolean.arguments,
                associated_types: Default::default(),
            })));
        } else {
            layout.fields[0].ty = Ty::Builtin(BuiltinType::Bool);
        }
        // A specialization row is not a new declaration. Verification must
        // reject contradicting rows before static-schema admission sees them.
        assert!(matches!(
            runtime.stage_reload_program(&old_program, None, metadata(changed)),
            Err(ReloadValidationError::Bytecode(
                BytecodeVerificationError::InvalidPublicAbi
            ))
        ));
        assert_eq!(runtime.modules.current_for(&old).unwrap().key(), old.key());
    }
}
