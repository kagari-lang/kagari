use kagari_abi::representation::ValueType;
use kagari_bytecode::{
    instruction::PathId,
    module::{BytecodeModule, PathRecord},
};
use kagari_common::identity::DefinitionKind;
use kagari_common::identity::definition::DefinitionId;
use kagari_contract::types::PublicItem;
use kagari_types::{
    declaration::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
    },
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};

/// Build a source-free path fixture from the shared host schema and resolved contract.
pub(super) fn actor_path_module(field_name: &str, access: PathAccess) -> BytecodeModule {
    let mut module = BytecodeModule::default();
    let owner = DefinitionId::root(module.identity.clone()).unwrap();
    let actor = owner.child(DefinitionKind::HostType, "Actor", 0).unwrap();
    let field = actor.child(DefinitionKind::Field, field_name, 0).unwrap();
    let definition = TypeDef {
        name: "Actor".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: access,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![FieldDef {
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access: access,
            }),
            visibility: Visibility::Public,
            name: field_name.into(),
            ty: Ty::Builtin(BuiltinType::I32),
            mutable: access == PathAccess::ReadWrite,
        }],
        variants: vec![],
    };
    module
        .public_items
        .push(PublicItem::Type(definition.clone()));
    module.external_types.push(TypeDeclaration {
        declaration: actor.clone(),
        definition,
    });
    let path = HostPathDeclaration {
        root: actor,
        segments: vec![HostPathSegmentDeclaration::Field(field)],
        access,
        schema_epoch: 1,
    };
    let contract = path.contract(&module.external_types).unwrap();
    module.paths.push(PathRecord {
        contract_fingerprint: contract.fingerprint().unwrap(),
        id: PathId::new(0),
        root_ty: ValueType::HostHandle,
        result_ty: ValueType::I32,
        read_only: access == PathAccess::ReadOnly,
        debug_name: format!("Actor.{field_name}"),
    });
    module.path_declarations.push(path);
    module
}
