use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        EngineConfig, KagariEngine,
        source::CheckedModule,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata,
};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding, binding::NativeBinding,
    installation::source::HostRegistrations,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::SourceLayer,
};
use kagari_types::declaration::{
    TypeDeclaration, TypeDef, TypeDefKind,
    host::{HostCallPolicy, HostTypePolicy},
};

pub(super) fn declaration(package: &str, path: &[&str], text: &str) -> ModuleDecl {
    ModuleDecl::from_source(
        ModuleIdentity {
            package: PackageId(package.into()),
            path: path.iter().map(|segment| (*segment).into()).collect(),
        },
        text,
    )
    .unwrap()
}

pub(super) fn provider_engine(
    config: EngineConfig,
    bindings: Vec<NativeBindings<'_>>,
    host: HostRegistrations,
    standard: bool,
) -> KagariEngine {
    try_provider_engine(config, bindings, host, standard).unwrap()
}

pub(super) fn try_provider_engine(
    config: EngineConfig,
    bindings: Vec<NativeBindings<'_>>,
    host: HostRegistrations,
    standard: bool,
) -> CompileResult<KagariEngine> {
    let declarations: Vec<_> = bindings
        .iter()
        .map(|binding| binding.declaration().clone())
        .collect();
    let packages = PackageEnvironment::new(
        declarations
            .iter()
            .map(|decl| (decl.identity().package.clone(), PackageScope::default()))
            .collect(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder.config(config);
    let cancel = Default::default();
    if standard {
        builder.install_standard_and_providers(
            None,
            &declarations,
            packages,
            bindings,
            host,
            &cancel,
        )
    } else {
        builder.install_source_providers(&declarations, packages, bindings, host, &cancel)
    }?;
    builder.build()
}

pub(super) fn check(
    engine: &KagariEngine,
    package: &str,
    filename: &str,
    text: &str,
) -> CompileResult<CheckedModule> {
    let root = engine.set_source(filename, text.into(), SourceLayer::Base)?;
    let source = engine.source_snapshot();
    let owner = source.file(root).unwrap().module_identity().package.clone();
    engine.compile_snapshot(
        source.with_packages(dependency(&owner, package)),
        root,
        &Default::default(),
    )
}

pub(super) fn dependency(caller: &PackageId, package: &str) -> PackageEnvironment {
    let provider = PackageId(package.into());
    PackageEnvironment::new(
        [
            (provider.clone(), PackageScope::default()),
            (
                caller.clone(),
                PackageScope {
                    dependency_aliases: [(package.into(), provider)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap()
}

pub(super) fn bind_host(
    bindings: &mut NativeBindings<'_>,
    target: NativeTarget<'_>,
    policy: HostCallPolicy,
    adapter: NativeBinding,
) {
    bindings
        .bind_contract(
            target,
            move |function, _| {
                Ok(DefinitionMetadata::checked(
                    function.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(policy),
                        ..Default::default()
                    },
                    &Default::default(),
                )
                .unwrap())
            },
            PendingBinding::implementation(adapter),
        )
        .unwrap();
}

pub(super) fn host_type(
    decl: &ModuleDecl,
    name: &str,
    policy: HostTypePolicy,
) -> DefinitionMetadata<TypeDeclaration> {
    let context = DefinitionContext::new().unwrap();
    let owner = context.intern_root(decl.identity()).unwrap();
    let declaration = context
        .intern_child(owner, DefinitionKind::HostType, name, 0)
        .unwrap();
    DefinitionMetadata::checked(
        context.snapshot(),
        TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: name.into(),
                kind: TypeDefKind::Host(policy),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        },
        &Default::default(),
    )
    .unwrap()
}
