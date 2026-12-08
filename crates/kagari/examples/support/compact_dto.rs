//! Use independently selected provider contracts for both admission steps.

use std::sync::Arc;

use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::compact::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::Ty,
    visibility::Visibility,
};

pub fn declaration(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(ModuleIdentity::new("game", [module]).unwrap())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

pub fn schema(id: DefinitionId, kind: TypeDefKind) -> TypeDeclaration {
    TypeDeclaration {
        definition: TypeDef {
            name: id.name().unwrap().into(),
            kind,
            generic_params: Vec::new(),
            bounds: Vec::new(),
            fields: Vec::new(),
            variants: Vec::new(),
        },
        declaration: id,
    }
}

pub fn field(name: &str, ty: Ty) -> FieldDef {
    FieldDef {
        host_policy: None,
        visibility: Visibility::Public,
        name: name.into(),
        ty,
        mutable: false,
    }
}

pub fn process(owner: &ModuleIdentity, parameter: Ty, result: Ty) -> NativeDeclaration {
    let declaration = binding_id(owner, "process").unwrap();
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: "process".into(),
                params: vec![Param {
                    name: "request".into(),
                    ty: parameter,
                    mutable: false,
                }],
                generic_params: Vec::new(),
                bounds: Vec::new(),
                return_type: result,
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            method_policy: Default::default(),
            host_policy: None,
        },
        declaration,
        concrete_result: None,
        callable_requirements: Vec::new(),
    }
}

pub fn artifact(
    provider: &ExecutableModule,
    source: &str,
    script: &str,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let client = ModuleIdentity::root("dto-client");
    let owner = &provider.identity;
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("game".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |uri, identity, text: &str| {
        let file = SourceFile::new_in_module(uri, text, identity).unwrap();
        SourceSnapshot::single_file(Arc::new(file)).with_packages(packages.clone())
    };
    let documents = capture("memory://provider.kgr", owner.clone(), source);
    let script = capture("memory://client.kgr", client.clone(), script);
    let entry = script.module(&client).unwrap().id();
    let session = SourceSession::core(None, cancel)
        .unwrap()
        .with_providers(documents, vec![provider.clone()], cancel)
        .unwrap();
    let checked = session.compile_snapshot(script, entry, cancel).unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    drop(checked);
    drop(session);
    bytes
}

pub fn decode(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (program, sources) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(sources.is_none());
    program
}
