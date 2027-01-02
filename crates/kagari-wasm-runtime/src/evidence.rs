//! Trusted test provider shared between the two build targets.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::compact::HostDeclaration;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};

pub struct Loan;

impl HostDeclaration for Loan {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("bridge"))
            .unwrap()
            .child(DefinitionKind::HostType, "Loan", 0)
            .unwrap()
    }
}

pub fn evidence() -> ExecutableModule {
    let identity = ModuleIdentity::root("bridge");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "borrowed", 0)
        .unwrap();
    let number = Ty::builtin(BuiltinType::I32);
    let param = |name: &str, ty| Param {
        name: name.into(),
        ty,
        mutable: false,
    };
    ExecutableModule {
        identity,
        host_schemas: vec![TypeDeclaration {
            declaration: Loan::declaration(),
            definition: TypeDef {
                name: "Loan".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        native_declarations: vec![NativeDeclaration {
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "borrowed".into(),
                    params: vec![
                        param("loan", Ty::host(Loan::declaration())),
                        param("n", number.clone()),
                    ],
                    return_type: number,
                    generic_params: vec![],
                    bounds: vec![],
                },
                implementation: CallableImplementation::Native(declaration.clone()),
                method_policy: Default::default(),
                host_policy: Some(HostCallPolicy {
                    passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
                    effects: HostFunctionEffects {
                        may_allocate: true,
                        may_trap: true,
                        may_call_host_services: true,
                        may_mutate_host_state: true,
                        ..Default::default()
                    },
                }),
            },
            declaration,
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_fields: vec![],
    }
}
