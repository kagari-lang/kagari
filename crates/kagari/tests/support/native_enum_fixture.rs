//! Exact authored contract shared by the independent producer and Native install.
#[cfg(feature = "source")]
use kagari::engine::source::{SourceSession, export};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
#[cfg(feature = "source")]
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
#[cfg(feature = "source")]
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

fn owner() -> ModuleIdentity {
    ModuleIdentity::new("external", ["enums"]).unwrap()
}

fn enumeration(name: &str) -> DefinitionId {
    DefinitionId::root(owner())
        .and_then(|root| root.child(DefinitionKind::Enum, name, 0))
        .unwrap()
}

pub(super) fn function(name: &str) -> DefinitionId {
    binding_id(&owner(), name).unwrap()
}

pub(super) fn provider() -> ExecutableModule {
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let constructors = [
        "make",
        "wrong_payload",
        "wrong_count",
        "foreign_variant",
        "closed",
    ];
    let readers = [
        "sequence",
        "wrong_field",
        "wrong_variant",
        "is_data",
        "roundtrip",
    ];
    let native_declarations = constructors
        .into_iter()
        .chain(readers)
        .map(|name| {
            let declaration = function(name);
            let parameter = GenericParam {
                owner: declaration.clone().into(),
                position: 0,
            };
            let element = Ty::new(TyKind::Parameter(parameter.clone()));
            let event = Ty::enumeration(NominalTy {
                declaration: enumeration("Event"),
                arguments: vec![element.clone()],
                associated_types: Default::default(),
            });
            let (params, return_type) = if constructors.contains(&name) {
                (
                    vec![("value", element), ("sequence", i32_ty.clone())],
                    event,
                )
            } else {
                let result = match name {
                    "roundtrip" => event.clone(),
                    "is_data" => bool_ty.clone(),
                    _ => i32_ty.clone(),
                };
                (vec![("event", event)], result)
            };
            let params = params
                .into_iter()
                .map(|(name, ty)| Param {
                    name: name.into(),
                    ty,
                    mutable: false,
                })
                .collect();
            NativeDeclaration {
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: name.into(),
                        params,
                        generic_params: vec![parameter],
                        bounds: vec![],
                        return_type,
                    },
                    implementation: CallableImplementation::Native(declaration.clone()),
                    method_policy: Default::default(),
                    host_policy: None,
                },
                declaration,
                concrete_result: None,
                callable_requirements: vec![],
            }
        })
        .collect();
    ExecutableModule {
        identity: owner(),
        native_declarations,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[cfg(feature = "source")]
pub(super) fn emit(text: &str, cancel: &CancellationToken) -> Vec<u8> {
    let contract = provider();
    let external = contract.identity.package().clone();
    let app = PackageId::new("enum-client");
    let root = ModuleIdentity::root(app.clone());
    let packages = PackageEnvironment::new(
        [
            (external.clone(), PackageScope::default()),
            (
                app,
                PackageScope {
                    dependency_aliases: [("external".into(), external)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |name: &str, module, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: name.into(),
                    display_name: name.into(),
                    module,
                    text: text.into(),
                }],
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let provider = capture(
        "enums.kgr",
        contract.identity.clone(),
        include_str!("../fixtures/feature_providers/enums.kgr"),
    );
    let application = capture("enum-client.kgr", root.clone(), text);
    let entry = application.module(&root).unwrap().id();
    let session = SourceSession::core(None, cancel)
        .unwrap()
        .with_providers(provider, vec![contract], cancel)
        .unwrap();
    let checked = session
        .compile_snapshot(application, entry, cancel)
        .unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}
