#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::test_support::native::program::ProgramFixture;
use crate::{
    Runtime,
    host::{HostObjectId, HostPathDescriptorRegistration, HostSchemaEpoch},
    module::{ExecutableModule, StructLayoutRef, VerifiedProgram},
    native::{builder::ModuleBuilder, storage::NativeStorage},
    value::carriers::RootedValue,
};
use kagari_bytecode::{
    instruction::StructId,
    module::{BytecodeModule, InterfaceTableRecord},
    program::ModuleRef,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_contract::{
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    types::{InterfaceTable, PublicItem},
};
use kagari_types::{
    declaration::{
        FieldDef, TraitDef, TypeDeclaration, TypeDef, TypeDefKind, VariantDef,
        host::{
            HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::HostPathSegmentDeclaration,
    },
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

/// Register live declared Host values in their consuming Runtime. No Rust Host
/// state is copied into the managed heap, and all capabilities remain valid.
#[allow(dead_code)] // Shared support module is also compiled by integration tests.
pub fn host_values(runtime: &mut Runtime, object_id: u64) -> (RootedValue, RootedValue) {
    let mut module = ModuleBuilder::new("fixtures", &Default::default()).unwrap();
    let mut player = module.define_type("Player").unwrap();
    player
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
            path_access: PathAccess::ReadWrite,
        })
        .unwrap();
    player
        .field(FieldDef {
            name: "hp".into(),
            ty: Ty::Builtin(BuiltinType::I32),
            visibility: Visibility::Public,
            mutable: true,
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access: PathAccess::ReadWrite,
            }),
        })
        .unwrap();
    player.finish().unwrap();
    let module = module.finish().unwrap();
    let declared = module.to_declaration();
    let owner = declared
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let field = owner.child(DefinitionKind::Field, "hp", 0).unwrap();
    module.install(runtime).unwrap();
    let root_type = runtime.types().get_by_name("fixtures::Player").unwrap().id;
    let result_type = runtime.types().get_by_name("i32").unwrap().id;
    let root = runtime
        .register_host_root(HostObjectId(object_id), root_type, HostSchemaEpoch::new(0))
        .unwrap();
    let descriptor = runtime
        .register_host_path_descriptor(HostPathDescriptorRegistration {
            root_type,
            result_type,
            segments: vec![HostPathSegmentDeclaration::Field(field)],
            access: PathAccess::ReadWrite,
            schema_epoch: HostSchemaEpoch::new(0),
        })
        .unwrap();
    let root = runtime.host_root_value(root).unwrap();
    let path = runtime.make_host_path_view(&root, descriptor, &[]).unwrap();
    (root, path)
}

#[allow(dead_code)] // Shared support module is also compiled by integration tests.
pub fn interface_value(runtime: &mut Runtime) -> RootedValue {
    interface_value_with(
        runtime,
        Ty::Builtin(BuiltinType::I32),
        &RootedValue::from(7i32),
    )
}

#[allow(dead_code)] // Shared support module is also compiled by integration tests.
pub fn interface_value_with(
    runtime: &mut Runtime,
    concrete_type: Ty,
    data: &RootedValue,
) -> RootedValue {
    let identity = ModuleIdentity::single_file("interface-fixture.kgr");
    let root = DefinitionId::root((identity).clone()).unwrap();
    let declaration = |kind, name: &str| (root).child(kind, name, 0).unwrap();
    let trait_id = declaration(DefinitionKind::Trait, "Tag");
    let impl_id = declaration(DefinitionKind::Impl, "");
    let program = load_bytecode(
        runtime,
        "interface-fixture",
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity,
                public_items: vec![
                    PublicItem::Trait(TraitDef {
                        conversion_adapter: None,
                        associated_consts: Vec::new(),
                        supertraits: Vec::new(),
                        associated_types: Vec::new(),
                        name: "Tag".into(),
                        generic_params: vec![],
                        bounds: vec![],
                        methods: vec![],
                    }),
                    PublicItem::InterfaceTable(Box::new(InterfaceTable {
                        method_origins: Vec::new(),
                        associated_type_families: Vec::new(),
                        associated_consts: Vec::new(),
                        bridge: None,
                        declaration: impl_id.clone(),
                        name: String::new(),
                        generic_params: vec![],
                        bounds: vec![],
                        trait_type: Ty::Trait(NominalTy {
                            associated_types: Default::default(),
                            declaration: trait_id,
                            arguments: vec![],
                        }),
                        for_type: concrete_type,
                        methods: vec![],
                    })),
                ],
                interface_tables: vec![InterfaceTableRecord {
                    parents: vec![],
                    view: None,
                    arguments: Vec::new(),
                    declaration: impl_id,
                    methods: vec![],
                }],
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap();
    let module = runtime.select_program(&program).unwrap();
    runtime.make_interface(&module, 0, data).unwrap()
}

#[allow(dead_code)] // Shared helper has consumers in other integration targets.
pub fn layout(runtime: &mut Runtime, name: &str, fields: &[(&str, Ty, bool)]) -> StructLayoutRef {
    let identity = ModuleIdentity::single_file("layout-fixture.kgr");
    let root = DefinitionId::root((identity).clone()).unwrap();
    let declaration = (root).child(DefinitionKind::Struct, name, 0).unwrap();
    let fields = fields
        .iter()
        .map(|(name, ty, mutable)| {
            let id = (declaration).child(DefinitionKind::Field, name, 0).unwrap();
            StructFieldLayout {
                visibility: Visibility::Public,
                declaration: id,
                name: (*name).into(),
                ty: ty.clone(),
                mutable: *mutable,
            }
        })
        .collect::<Vec<_>>();
    let definition = TypeDef {
        name: name.into(),
        kind: TypeDefKind::Struct,
        generic_params: vec![],
        bounds: vec![],
        variants: vec![],
        fields: fields
            .iter()
            .map(|field| FieldDef {
                host_policy: None,
                visibility: field.visibility,
                name: field.name.clone(),
                ty: field.ty.clone(),
                mutable: field.mutable,
            })
            .collect(),
    };
    let program = load_bytecode(
        runtime,
        name,
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity,
                private_types: vec![TypeDeclaration {
                    declaration: declaration.clone(),
                    definition,
                }],
                structures: vec![StructLayout {
                    arguments: Vec::new(),
                    declaration,
                    fields,
                }],
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap();
    let module = runtime.select_program(&program).unwrap();
    module.struct_layout(StructId::new(0)).unwrap()
}

#[allow(dead_code)] // Shared fixture is compiled by tests that only need nominal layouts.
pub fn allocation_owner(runtime: &mut Runtime) -> ExecutableModule {
    let program = load_bytecode(
        runtime,
        "allocation-owner",
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule::default()],
        }
        .build(),
    )
    .unwrap();
    runtime.select_program(&program).unwrap()
}

/// Install private ordinary enum layouts for scalar/array semantic boundary tests.
#[allow(dead_code)]
pub fn enum_owner(runtime: &mut Runtime, payloads: Vec<Ty>) -> ExecutableModule {
    let identity = ModuleIdentity::single_file("enum-fixture.kgr");
    let root = DefinitionId::root((identity).clone()).unwrap();
    let enumerations = payloads
        .into_iter()
        .enumerate()
        .map(|(slot, payload)| {
            let declaration = (root)
                .child(DefinitionKind::Enum, &format!("Item{slot}"), 0)
                .unwrap();
            EnumLayout {
                declaration: declaration.clone(),
                arguments: vec![],
                variants: vec![EnumVariantLayout {
                    reports_failure: false,
                    shape: Default::default(),
                    declaration: (declaration)
                        .child(DefinitionKind::Variant, "Data", 0)
                        .unwrap(),
                    payload: vec![payload],
                }],
            }
        })
        .collect::<Vec<_>>();
    let private_types = enumerations
        .iter()
        .map(|layout| TypeDeclaration {
            declaration: layout.declaration.clone(),
            definition: TypeDef {
                name: layout.declaration.name().unwrap().into(),
                kind: TypeDefKind::Enum,
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: layout
                    .variants
                    .iter()
                    .map(|variant| VariantDef {
                        name: variant.declaration.name().unwrap().into(),
                        payload: variant.payload.clone(),
                        shape: variant.shape.clone(),
                        reports_failure: variant.reports_failure,
                    })
                    .collect(),
            },
        })
        .collect();
    let program = load_bytecode(
        runtime,
        "enum-fixture",
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity,
                enumerations,
                private_types,
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap();
    runtime.select_program(&program).unwrap()
}

/// Load an ordinary generic payload declaration for nominal admission tests.
#[allow(dead_code)]
pub fn payload_owner(runtime: &mut Runtime) -> ExecutableModule {
    let mut builder = ModuleBuilder::new("fixtures::payload", &Default::default()).unwrap();
    let mut vector = builder.define_type("Payload").unwrap();
    vector.type_parameter("T").unwrap();
    vector
        .native_storage(NativeStorage::payload::<()>())
        .unwrap();
    vector.finish().unwrap();
    let module = builder.finish().unwrap();
    let declaration = module.to_declaration();
    module.install(runtime).unwrap();
    let program = load_bytecode(
        runtime,
        "payload-fixture",
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity: declaration.identity.clone(),
                public_items: declaration
                    .types
                    .iter()
                    .cloned()
                    .map(PublicItem::Type)
                    .collect(),
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap();
    runtime.select_program(&program).unwrap()
}

/// An exact metadata owner for graph-only tests, with no live heap storage.
pub(crate) fn detached_metadata_owner(runtime: &mut Runtime) -> ExecutableModule {
    let program = ProgramFixture {
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule::default()],
    }
    .build();
    let verified = VerifiedProgram::new(program, &Default::default()).unwrap();
    let staged = runtime
        .stage_load_verified_program("metadata-only", verified)
        .unwrap();
    let owner = staged.program.module().clone();
    drop(staged);
    runtime.collect_garbage().unwrap();
    owner
}
