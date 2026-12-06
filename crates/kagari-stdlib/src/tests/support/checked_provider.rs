//! Test preparation for authored Native defaults, which own their lexical method IDs.
use crate::authored_standard;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::program::BytecodeProgram;
use kagari_core_source::include_foundation;
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding,
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::{NativeInstallation, source::SourceRegistrations},
};
use kagari_sema::{analysis::AnalysisDatabase, compile_input::provider::project_provider_modules};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    declaration::FnSignatureCore,
    language::operation::NativeCallableRequirement,
    ty::{NominalTy, Ty, TyKind},
};

/// A prepared authored provider, reused when only the caller is recompiled.
pub(crate) struct Provider<'a> {
    identity: ModuleIdentity,
    text: &'a str,
    pub(crate) installation: NativeInstallation,
}

impl Provider<'_> {
    pub(crate) fn compile(&self, text: &str) -> BytecodeProgram {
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
        &DefinitionId,
        &FnSignatureCore,
    ) -> (Vec<NativeCallableRequirement>, PendingBinding),
) -> (NativeInstallation, BytecodeProgram) {
    let fixture = prepare(provider, provider_text, binding);
    let program = fixture.compile(text);
    (fixture.installation, program)
}

pub(crate) fn prepare(
    provider: ModuleIdentity,
    provider_text: &str,
    mut binding: impl FnMut(
        &DefinitionId,
        &FnSignatureCore,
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
    let bindings: Vec<_> = projection
        .native_signatures
        .iter()
        .map(|(id, function)| {
            let (callable_requirements, callback) = binding(id, &function.signature);
            let declaration = NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    host_policy: None,
                    method_policy: MethodPolicy::default(),
                    implementation: CallableImplementation::Native(id.clone()),
                    signature: function.signature.clone(),
                },
                callable_requirements,
                concrete_result: None,
                path_operation: None,
            };
            (declaration, callback)
        })
        .collect();
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.clone(),
            types: projection.types,
            traits: projection.traits,
            implementations: projection.implementations,
            native_signatures: projection.native_signatures,
        }],
        &cancel,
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
    receiver: Ty,
    interface: &DefinitionId,
    method: &str,
) -> NativeCallableRequirement {
    NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: interface.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        },
        member: interface.child(DefinitionKind::Method, method, 0).unwrap(),
        arguments: vec![],
    }
}

pub(crate) fn receiver_requirement(
    signature: &FnSignatureCore,
    method: &str,
) -> NativeCallableRequirement {
    let receiver = signature.params[0].ty.clone();
    let TyKind::SelfType(interface) = receiver.kind() else {
        panic!("checked default receiver")
    };
    requirement(receiver.clone(), interface, method)
}
