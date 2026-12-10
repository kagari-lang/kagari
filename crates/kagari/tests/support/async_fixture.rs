//! The exact authored provider contract shared by artifact emission and installation.

#[cfg(feature = "source")]
use kagari::engine::source::{SourceSession, export};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
#[cfg(feature = "source")]
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{FutureRoot, Parameter, StringRoot};
#[cfg(feature = "source")]
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};

pub(super) fn provider() -> (ExecutableModule, DefinitionId) {
    let owner = ModuleIdentity::root("service");
    let request = binding_id(&owner, "request").unwrap();
    let contract = ExecutableModule {
        identity: owner,
        native_declarations: vec![NativeDeclaration {
            declaration: request.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "request".into(),
                    params: vec![Param {
                        name: "value".into(),
                        ty: Ty::builtin(BuiltinType::I32),
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: FutureRoot::<StringRoot>::ty(),
                },
                implementation: CallableImplementation::Native(request.clone()),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    (contract, request)
}

#[cfg(feature = "source")]
pub(super) fn emit(text: &str, cancel: &CancellationToken) -> Vec<u8> {
    let (contract, _) = provider();
    let owner = contract.identity.clone();
    let service = owner.package().clone();
    let app = PackageId::new("client");
    let root = ModuleIdentity::root(app.clone());
    let packages = PackageEnvironment::new(
        [
            (service.clone(), PackageScope::default()),
            (
                app,
                PackageScope {
                    dependency_aliases: [("service".into(), service)].into(),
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
        "service.kgr",
        owner,
        include_str!("../fixtures/embedding/async/compact-string-provider.kgr"),
    );
    let application = capture("client.kgr", root.clone(), text);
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
