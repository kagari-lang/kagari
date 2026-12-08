//! Shared source-free executable evidence for the built-in core and alloc providers.
#[cfg(feature = "legacy-test-support")]
use kagari_base::identity::definition::DefinitionId;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::compact::artifact::{CompactArtifact, provider};
#[cfg(feature = "legacy-test-support")]
use kagari_bytecode::{artifact::KbcArtifact, program::verified::VerifiedBytecodeProgram};
use kagari_exec::declarations::executable::ExecutableModule;
#[cfg(feature = "legacy-test-support")]
use kagari_exec::{
    declarations::{TypeDeclaration, TypeDefKind, callable::CallableImplementation},
    exec_types::PublicItem,
    native_import::foundation::FoundationNative,
};
#[cfg(feature = "legacy-test-support")]
use kagari_types::language::binding::future_declaration;
use std::sync::LazyLock;

const IMAGE: &[u8] = include_bytes!("../core.kbc");

/// Selector map paired with the embedded KBC. Runtime checks the fingerprint and targets.
#[doc(hidden)]
pub const BINDING_MAP: &str = include_str!("../core.map");

/// Bundled Compact artifact and the selector map generated with it.
pub const PAIR: (&[u8], &str) = (IMAGE, BINDING_MAP);

/// Callback-free Core and Alloc provider contracts from the verified Compact image.
pub fn evidence() -> Result<&'static [ExecutableModule], &'static str> {
    static EVIDENCE: LazyLock<Result<Vec<ExecutableModule>, String>> = LazyLock::new(load_evidence);
    EVIDENCE.as_deref().map_err(String::as_str)
}

fn load_evidence() -> Result<Vec<ExecutableModule>, String> {
    let cancel = CancellationToken::default();
    let artifact =
        CompactArtifact::from_bytes(IMAGE, &cancel).map_err(|error| error.to_string())?;
    if artifact.source_package().is_some() {
        return Err("bundled Core image must not carry source text".into());
    }
    let product = artifact.program();
    let owners = product
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .filter(|owner| owns(owner));
    provider::project(product, owners, &cancel).map_err(|error| error.to_string())
}

/// Verified immutable product and its callback-free Native evidence.
#[cfg(feature = "legacy-test-support")]
#[doc(hidden)]
pub struct CoreImage {
    pub program: VerifiedBytecodeProgram,
    pub fingerprint: u64,
    pub evidence: Vec<ExecutableModule>,
}

/// Check the bundled artifact once. An invalid build product is never partially published.
#[cfg(feature = "legacy-test-support")]
#[doc(hidden)]
pub fn verified() -> Result<&'static CoreImage, &'static str> {
    static CORE: LazyLock<Result<CoreImage, String>> = LazyLock::new(load);
    CORE.as_ref().map_err(String::as_str)
}

/// Whether this module belongs to one of the two bundled foundation packages.
pub fn owns(module: &ModuleIdentity) -> bool {
    matches!(module.package().as_str(), "kagari-core" | "kagari-alloc")
}

#[cfg(feature = "legacy-test-support")]
fn load() -> Result<CoreImage, String> {
    let artifact = KbcArtifact::from_bytes(IMAGE).map_err(|error| error.to_string())?;
    let fingerprint = artifact.header.content_hash.0;
    let program = artifact
        .into_verified(&Default::default(), &CancellationToken::default())
        .map_err(|error| error.to_string())?
        .into_bytecode();
    let mut evidence = Vec::new();
    let future = future_declaration();
    for module in &program.program().modules {
        if !owns(&module.identity) {
            continue;
        }
        let native_declarations: Vec<_> = module
            .native_declarations
            .iter()
            .filter(|record| {
                let id = &record.declaration;
                id.module() == &module.identity
                    && record.function.implementation == CallableImplementation::Native(id.clone())
                    && FoundationNative::for_id(id).is_none()
            })
            .cloned()
            .collect();
        let mut native_storage = Vec::new();
        let root =
            DefinitionId::root(module.identity.clone()).map_err(|error| error.to_string())?;
        for item in &module.public_items {
            if let PublicItem::Type(ty) = item
                && matches!(ty.kind, TypeDefKind::NativeStorage(_))
            {
                let declaration = root
                    .child(ty.kind.definition_kind(), &ty.name, 0)
                    .map_err(|error| error.to_string())?;
                if declaration != future {
                    native_storage.push(TypeDeclaration {
                        declaration,
                        definition: ty.clone(),
                    });
                }
            }
        }
        native_storage.extend(
            module
                .private_types
                .iter()
                .filter(|ty| {
                    matches!(ty.definition.kind, TypeDefKind::NativeStorage(_))
                        && ty.declaration != future
                })
                .cloned(),
        );
        if !(native_declarations.is_empty() && native_storage.is_empty()) {
            evidence.push(ExecutableModule {
                identity: module.identity.clone(),
                native_declarations,
                native_storage,
                host_schemas: vec![],
                host_fields: vec![],
            });
        }
    }
    Ok(CoreImage {
        program,
        fingerprint,
        evidence,
    })
}
