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
    ty::{NominalTy, Ty},
};

fn owner() -> ModuleIdentity {
    ModuleIdentity::new("external", ["enums"]).unwrap()
}

fn nominal(kind: DefinitionKind, name: &str, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration: DefinitionId::root(owner())
            .and_then(|root| root.child(kind, name, 0))
            .unwrap(),
        arguments,
        associated_types: Default::default(),
    }
}

pub(super) fn function(name: &str) -> DefinitionId {
    binding_id(&owner(), name).unwrap()
}

fn native(name: &str, params: &[(&str, &Ty)], result: Ty) -> NativeDeclaration {
    let declaration = function(name);
    let params = params
        .iter()
        .map(|&(name, ty)| Param {
            name: name.into(),
            ty: ty.clone(),
            mutable: false,
        })
        .collect();
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.into(),
                params,
                generic_params: vec![],
                bounds: vec![],
                return_type: result,
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            method_policy: Default::default(),
            host_policy: None,
        },
        declaration,
        concrete_result: None,
        callable_requirements: vec![],
    }
}

pub(super) fn provider() -> ExecutableModule {
    let int = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(int.clone()));
    let payload = Ty::structure(nominal(DefinitionKind::Struct, "Payload", vec![]));
    let event =
        |value: &Ty| Ty::enumeration(nominal(DefinitionKind::Enum, "Event", vec![value.clone()]));
    let scalar = event(&int);
    let inner = event(&array);
    let nested = event(&inner);
    let make =
        |name, value: &Ty| native(name, &[("value", value), ("sequence", &int)], event(value));
    let read = |name, result| native(name, &[("event", &scalar)], result);
    ExecutableModule {
        identity: owner(),
        native_declarations: vec![
            make("make_array", &array),
            make("make_nested", &inner),
            make("make_payload", &payload),
            make("make_scalar", &int),
            make("wrong_payload", &int),
            make("wrong_count", &int),
            make("foreign_variant", &int),
            make("closed", &int),
            read("sequence", int.clone()),
            read("wrong_field", int.clone()),
            read("wrong_variant", int.clone()),
            read("is_data", Ty::builtin(BuiltinType::Bool)),
            read("roundtrip_scalar", scalar.clone()),
            native("roundtrip_nested", &[("event", &nested)], nested.clone()),
        ],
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
