//! Authored method contracts selected independently of the consuming artifact.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

pub(super) const APPLICATION: &str = "feature-artifact";

pub(super) fn owner() -> ModuleIdentity {
    ModuleIdentity::new("external", ["try_carrier"]).unwrap()
}

fn root() -> DefinitionId {
    DefinitionId::root(owner()).unwrap()
}

pub(super) fn method(name: &str) -> DefinitionId {
    let implementation = if name == "from_residual" { 0 } else { 1 };
    root()
        .child(DefinitionKind::Impl, "", implementation)
        .and_then(|implementation| implementation.child(DefinitionKind::Method, name, 0))
        .unwrap()
}

fn applied(declaration: DefinitionId, arguments: Vec<Ty>) -> Ty {
    Ty::enumeration(NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    })
}

pub(super) fn provider() -> ExecutableModule {
    let carrier = root().child(DefinitionKind::Enum, "Carrier", 0).unwrap();
    let residual = binding::option(Ty::builtin(BuiltinType::Never));
    let native_declarations = ["from_residual", "from_output", "branch"]
        .map(|name| {
            let declaration = method(name);
            let parameter = GenericParam {
                owner: declaration.parent().unwrap().clone().into(),
                position: 0,
            };
            let item = Ty::new(TyKind::Parameter(parameter.clone()));
            let carrier = applied(carrier.clone(), vec![item.clone()]);
            let (parameter_name, input, output) = match name {
                "from_residual" => ("residual", residual.clone(), carrier),
                "from_output" => ("output", item, carrier),
                _ => (
                    "self",
                    carrier,
                    applied(
                        binding::control_flow_declaration(),
                        vec![residual.clone(), item],
                    ),
                ),
            };
            NativeDeclaration {
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: name.into(),
                        params: vec![Param {
                            name: parameter_name.into(),
                            ty: input,
                            mutable: false,
                        }],
                        generic_params: vec![parameter],
                        bounds: vec![],
                        return_type: output,
                    },
                    implementation: CallableImplementation::Native(declaration.clone()),
                    host_policy: None,
                    method_policy: Default::default(),
                },
                declaration,
                concrete_result: None,
                callable_requirements: vec![],
            }
        })
        .to_vec();
    ExecutableModule {
        identity: owner(),
        native_declarations,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}
