//! Closed method contracts authored independently of the consuming artifact.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn owner() -> ModuleIdentity {
    ModuleIdentity::new("external", ["try_carrier"]).unwrap()
}

fn root() -> DefinitionId {
    DefinitionId::root(owner()).unwrap()
}

#[derive(Clone, Copy)]
pub(super) enum Method {
    PayloadResidual,
    PayloadOutput,
    PayloadBranch,
    StringResidual,
    IntegerBranch,
}

impl Method {
    pub(super) fn id(self) -> DefinitionId {
        // Occurrences follow the provider's impls, including the Script i32
        // FromResidual at occurrence 3, which grants no Native authority.
        let (occurrence, name) = match self {
            Self::PayloadResidual => (0, "from_residual"),
            Self::PayloadOutput => (1, "from_output"),
            Self::PayloadBranch => (1, "branch"),
            Self::StringResidual => (2, "from_residual"),
            Self::IntegerBranch => (4, "branch"),
        };
        root()
            .child(DefinitionKind::Impl, "", occurrence)
            .and_then(|implementation| implementation.child(DefinitionKind::Method, name, 0))
            .unwrap()
    }

    fn declaration(self, name: &str, input: Ty, output: Ty) -> NativeDeclaration {
        let declaration = self.id();
        NativeDeclaration {
            function: FnDecl {
                signature: FnSignatureCore {
                    name: declaration.name().unwrap().into(),
                    params: vec![Param {
                        name: name.into(),
                        ty: input,
                        mutable: false,
                    }],
                    generic_params: vec![],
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
    }
}

pub(super) fn carrier(item: Ty) -> Ty {
    Ty::enumeration(NominalTy {
        declaration: root().child(DefinitionKind::Enum, "Carrier", 0).unwrap(),
        arguments: vec![item],
        associated_types: Default::default(),
    })
}

pub(super) fn provider() -> ExecutableModule {
    let payload = Ty::structure(NominalTy {
        declaration: root()
            .child(DefinitionKind::Struct, "FeaturePayload", 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let integer = Ty::builtin(BuiltinType::I32);
    let residual = binding::option(Ty::builtin(BuiltinType::Never));
    let flow = |item| {
        Ty::enumeration(NominalTy {
            declaration: binding::control_flow_declaration(),
            arguments: vec![residual.clone(), item],
            associated_types: Default::default(),
        })
    };
    let native_declarations = vec![
        Method::PayloadResidual.declaration("residual", residual.clone(), carrier(payload.clone())),
        Method::PayloadOutput.declaration("output", payload.clone(), carrier(payload.clone())),
        Method::PayloadBranch.declaration("self", carrier(payload.clone()), flow(payload)),
        Method::StringResidual.declaration(
            "residual",
            residual.clone(),
            carrier(Ty::builtin(BuiltinType::String)),
        ),
        Method::IntegerBranch.declaration("self", carrier(integer.clone()), flow(integer)),
    ];
    ExecutableModule {
        identity: owner(),
        native_declarations,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}
