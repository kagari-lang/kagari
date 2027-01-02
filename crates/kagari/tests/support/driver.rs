//! Shared Host contract for the JIT and offline LLVM reentry controls.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy,
        },
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{Declared, HostDeclaration, HostRoot, Parameter};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::Ty,
};

pub(super) fn native_declaration(
    owner: &ModuleIdentity,
    name: &str,
    args: &[(&str, Ty)],
    host_policy: Option<HostCallPolicy>,
) -> NativeDeclaration {
    let declaration = binding_id(owner, name).unwrap();
    NativeDeclaration {
        declaration: declaration.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.into(),
                params: args
                    .iter()
                    .map(|(name, ty)| Param {
                        name: (*name).into(),
                        ty: ty.clone(),
                        mutable: false,
                    })
                    .collect(),
                generic_params: vec![],
                bounds: vec![],
                return_type: i32::ty(),
            },
            implementation: CallableImplementation::Native(declaration),
            host_policy,
            method_policy: Default::default(),
        },
        callable_requirements: vec![],
        concrete_result: None,
    }
}

pub(super) struct Driver;

impl HostDeclaration for Driver {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("effect_probe"))
            .unwrap()
            .child(DefinitionKind::HostType, "Driver", 0)
            .unwrap()
    }
}

pub(super) fn host_contract() -> ExecutableModule {
    let declaration = Driver::declaration();
    let owner = declaration.module();
    ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![
            native_declaration(
                owner,
                "drive",
                &[
                    ("driver", HostRoot::<Driver, Declared>::ty()),
                    ("mode", i32::ty()),
                    ("seed", i32::ty()),
                ],
                Some(HostCallPolicy {
                    passing: vec![
                        HostPassingStyle::UniqueBorrow,
                        HostPassingStyle::Owned,
                        HostPassingStyle::Owned,
                    ],
                    effects: HostFunctionEffects {
                        may_trap: true,
                        may_allocate: true,
                        may_call_host_services: true,
                        may_mutate_host_state: true,
                        ..Default::default()
                    },
                }),
            ),
            native_declaration(owner, "cancel_here", &[], None),
            native_declaration(owner, "caller_pc", &[], None),
        ],
        host_schemas: vec![TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "Driver".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        native_storage: vec![],
        host_fields: vec![],
    }
}
