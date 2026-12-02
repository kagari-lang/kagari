//! Test preparation for authored Native defaults, which own their lexical method IDs.
use crate::authored_standard;
use kagari_bytecode::program::BytecodeProgram;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        metadata::DefinitionMetadata,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_compiler::source::core_library;
use kagari_core_source::{include_foundation, packaged_modules};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::provider::project_provider_modules};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding,
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::{NativeInstallation, source::SourceRegistrations},
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{FnDecl, NativeDeclaration, requirement::NativeCallableRequirement},
    ty::{NominalTy, Ty},
};

/// A prepared authored provider, reused when only the caller is recompiled.
pub(crate) struct Provider<'a> {
    identity: ModuleIdentity,
    text: &'a str,
    pub(crate) installation: NativeInstallation,
}

impl Provider<'_> {
    pub(crate) fn compile(&self, text: &str) -> DefinitionMetadata<BytecodeProgram> {
        let cancel = CancellationToken::default();
        let (input, root) = capture(&self.identity, self.text, text, &cancel);
        authored_standard::compile_capture(
            input,
            root,
            &self.installation,
            &[],
            &Default::default(),
            &cancel,
        )
        .into_unverified()
    }
}

/// Compile a client and one authored provider. Rust supplies only callbacks and requirements.
pub(crate) fn compile(
    provider: ModuleIdentity,
    provider_text: &str,
    text: &str,
    binding: impl FnMut(
        &DefinitionTable,
        DefinitionId,
        &FnDecl,
    ) -> (Vec<NativeCallableRequirement>, PendingBinding),
) -> (NativeInstallation, DefinitionMetadata<BytecodeProgram>) {
    let fixture = prepare(provider, provider_text, binding);
    let program = fixture.compile(text);
    (fixture.installation, program)
}

pub(crate) fn prepare(
    provider: ModuleIdentity,
    provider_text: &str,
    mut binding: impl FnMut(
        &DefinitionTable,
        DefinitionId,
        &FnDecl,
    ) -> (Vec<NativeCallableRequirement>, PendingBinding),
) -> Provider<'_> {
    let cancel = CancellationToken::default();
    let (input, _) = capture(&provider, provider_text, "", &cancel);
    let signatures = AnalysisDatabase::default()
        .signatures(input.clone(), &cancel)
        .unwrap();
    let file = input.module(&provider).unwrap().id();
    let [projection]: [_; 1] = project_provider_modules(&signatures, [file], &cancel)
        .unwrap()
        .try_into()
        .expect("one checked provider");
    let definitions = projection.definitions;
    let bindings: Vec<_> = projection
        .native_signatures
        .iter()
        .cloned()
        .map(|function| {
            let CallableImplementation::Native(declaration) = function.implementation else {
                panic!("checked Native declaration");
            };
            let (callable_requirements, callback) = binding(definitions, declaration, &function);
            let declaration = DefinitionMetadata::checked(
                definitions.clone(),
                NativeDeclaration {
                    declaration,
                    function,
                    callable_requirements,
                    concrete_result: None,
                    path_operation: None,
                },
                &cancel,
            )
            .unwrap();
            (declaration, callback)
        })
        .collect();
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.clone(),
            definitions,
            types: projection.types,
            traits: projection.traits,
            implementations: projection.implementations,
            native_signatures: projection.native_signatures,
        }],
        &cancel,
    )
    .unwrap()
    .with_verified_modules(
        core_library::verified().unwrap(),
        packaged_modules().iter().map(|file| file.module_identity()),
    )
    .unwrap();
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        bindings,
        SourceRegistrations::default(),
        &cancel,
    )
    .unwrap();
    Provider {
        identity: provider,
        text: provider_text,
        installation,
    }
}

fn capture(
    provider: &ModuleIdentity,
    provider_text: &str,
    text: &str,
    cancel: &CancellationToken,
) -> (SourceSnapshot, FileId) {
    let client = ModuleIdentity::single_file("main.kgr");
    let scopes = PackageEnvironment::new(
        [
            (provider.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [(
                        provider.package().as_str().to_owned(),
                        provider.package().clone(),
                    )]
                    .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let input = SourceDatabase::default()
        .replace_captured(
            [
                ("provider.kgr", provider.clone(), provider_text),
                ("main.kgr", client.clone(), text),
            ]
            .into_iter()
            .map(|(name, module, text)| CapturedSource {
                key: name.into(),
                display_name: name.into(),
                module,
                text: text.into(),
            })
            .collect(),
            scopes,
            cancel,
        )
        .unwrap();
    let root = input.module(&client).unwrap().id();
    (include_foundation(input, cancel).unwrap(), root)
}

pub(crate) fn requirement(
    definitions: &DefinitionTable,
    receiver: Ty,
    interface: DefinitionId,
    method: &str,
) -> NativeCallableRequirement {
    NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: interface,
            arguments: vec![],
            associated_types: Default::default(),
        },
        member: definitions
            .lookup_child(interface, DefinitionKind::Method, method, 0)
            .unwrap(),
        arguments: vec![],
    }
}

pub(crate) fn receiver_requirement(
    definitions: &DefinitionTable,
    signature: &FnDecl,
    method: &str,
) -> NativeCallableRequirement {
    let receiver = signature.params[0].ty.clone();
    let Ty::SelfType(interface) = receiver else {
        panic!("checked default receiver")
    };
    requirement(definitions, receiver, interface, method)
}
