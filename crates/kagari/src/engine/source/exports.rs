//! Prepare Compact executables from checked source and retain optional source text.

use super::{
    CheckedModule, SourceSession,
    driver::{Driver, Profile},
    inputs::{SourceEdit, copy_source_text},
};
use crate::{
    CompileResult,
    engine::source_providers::SourceProviders,
    error::{CompilationPhase, EmbeddingError},
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_bytecode::source_package::{SourceDocument, SourcePackage};
use kagari_bytecode::{
    artifact::{AdmissionMode, CompactArtifact, CompactArtifactError, PackageBytes},
    source_package::SourcePackageError,
    verify::VerifiedCompactProgram,
};
use kagari_compiler::source::{
    admission::CheckedCompilation, lower::instances::MirLoweringOptions,
};
use kagari_exec::{
    declarations::executable::ExecutableModule,
    source::{checked_text_fingerprint, manifest::SourceManifest},
};
use kagari_mir::passes::{OptLevel, PassOptions};
#[cfg(feature = "stdlib")]
use kagari_runtime::compact::Engine;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
#[cfg(feature = "std-modules")]
use kagari_stdlib::selection::StdModule;
#[cfg(feature = "stdlib")]
use kagari_stdlib::{io::OutputBindings, portable};
use kagari_types::arithmetic::OverflowPolicy;
use std::{fmt::Display, iter, sync::Arc};

/// Compact export options. Executable anchors are retained even when text is stripped.
/// The default script profile checks integer overflow independently of optimization.
pub struct ArtifactOptions {
    pub lowering: MirLoweringOptions,
    pub retain_source: bool,
}

impl Default for ArtifactOptions {
    fn default() -> Self {
        Self {
            lowering: MirLoweringOptions {
                optimization: PassOptions::default(),
                ..MirLoweringOptions::default()
            },
            retain_source: false,
        }
    }
}

impl ArtifactOptions {
    /// Build a release script with wrapping integer addition, subtraction,
    /// multiplication and signed negation. Division and remainder still check
    /// for zero divisors and signed overflow.
    pub fn release() -> Self {
        Self::for_profile(Profile::Release, None, &CancellationToken::default())
    }

    /// Set arithmetic policy once, independently of optional MIR passes.
    pub fn for_profile(profile: Profile, checks: Option<bool>, cancel: &CancellationToken) -> Self {
        let enabled = checks.unwrap_or(profile == Profile::Dev);
        Self::with_policy(OverflowPolicy::from_checks(enabled), cancel)
    }

    pub(super) fn with_policy(overflow: OverflowPolicy, cancel: &CancellationToken) -> Self {
        let mut options = Self::default();
        options.lowering.overflow = overflow;
        options.lowering.cancel = cancel.clone();
        options
    }

    /// Preserve inspectable locals without changing overflow checks or retaining source text.
    #[must_use]
    pub fn debuggable(mut self) -> Self {
        self.lowering.optimization.level = OptLevel::Debug;
        self
    }

    /// Effective output policy for local delivery caches, not executable identity
    /// or a substitute for checking the delivery on admission.
    pub fn cache_policy(&self, admission: AdmissionMode) -> [u8; 4] {
        [
            u8::from(self.lowering.overflow.is_checked()),
            self.lowering.optimization.level as u8,
            u8::from(self.retain_source),
            admission as u8,
        ]
    }

    /// Override the script profile for ordinary integer arithmetic.
    #[must_use]
    pub fn with_overflow_checks(mut self, enabled: bool) -> Self {
        self.lowering.overflow = OverflowPolicy::from_checks(enabled);
        self
    }
}

impl SourceSession {
    /// Check source with the bundled Core and Alloc providers.
    pub fn core(source_root: Option<&str>, cancel: &CancellationToken) -> CompileResult<Self> {
        let providers = SourceProviders::load_core(cancel)?;
        Self::new(source_root, providers)
    }

    /// Check with Core, Alloc and only the selected Std groups and their
    /// dependencies. No runtime installation or callback is required.
    #[cfg(feature = "std-modules")]
    pub fn with_std_modules(
        source_root: Option<&str>,
        groups: impl IntoIterator<Item = StdModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let providers = SourceProviders::load_selected(groups.into_iter().collect(), cancel)?;
        Self::new(source_root, providers)
    }

    /// Check source with the bundled Core, Alloc and Std declarations, including
    /// the I/O signatures. The linked engine determines which callbacks are available.
    #[cfg(feature = "stdlib")]
    pub fn standard(source_root: Option<&str>, cancel: &CancellationToken) -> CompileResult<Self> {
        let providers = SourceProviders::load_standard(cancel)?;
        Self::new(source_root, providers)
    }

    /// Pin separately supplied provider documents and executable contracts for
    /// source checking and admission. The session neither prepares callbacks nor
    /// authorizes them at link time. The caller selects the provider snapshots.
    pub fn with_providers(
        mut self,
        sources: SourceSnapshot,
        evidence: Vec<ExecutableModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        self.source_providers = self.source_providers.extend(sources, evidence, cancel)?;
        Ok(self)
    }
}

/// Use the bundled Std profile for source preparation and install its runtime
/// providers independently. The I/O callbacks are owned by the returned engine.
#[cfg(feature = "stdlib")]
pub fn standard(
    output: OutputBindings,
    source_root: Option<&str>,
    cancel: &CancellationToken,
) -> CompileResult<(SourceSession, Engine)> {
    let source = SourceSession::standard(source_root, cancel)?;
    let providers = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        cancel,
    )
    .map_err(|error| {
        if cancel.check().is_err() {
            EmbeddingError::Cancelled
        } else {
            EmbeddingError::Registration { error }
        }
    })?;
    Ok((source, providers.into_engine()))
}

impl SourceSession {
    /// Recheck a detached whole-file replacement using the captured physical mapping,
    /// package selection and settings. Does not edit the live session or grant
    /// authority to publish against any particular Runtime image.
    pub fn check_file_replacement(
        &self,
        capture: &CheckedModule,
        name: String,
        text: String,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.require_shared_capture(capture)?;
        capture
            .inputs()
            .with_edits([SourceEdit::Replace { name, text }], cancel)?
            .recheck(cancel)
    }

    fn require_shared_capture(&self, checked: &CheckedModule) -> CompileResult<()> {
        if Arc::ptr_eq(&self.source_providers, &checked.inputs().source_providers) {
            Ok(())
        } else {
            Err(EmbeddingError::MissingCompilationContext)
        }
    }
}

/// Prepare a verified executable directly, without constructing or encoding an artifact.
pub fn prepare(
    checked: &CheckedModule,
    lowering: &MirLoweringOptions,
) -> CompileResult<VerifiedCompactProgram> {
    Driver::default().prepare(checked, lowering)
}

/// Build a portable artifact, stripped unless source retention is requested.
pub fn export(checked: &CheckedModule, options: ArtifactOptions) -> CompileResult<CompactArtifact> {
    Driver::default().export(checked, options)
}

pub(super) fn artifact(
    verified: VerifiedCompactProgram,
    sources: Option<Vec<&SourceFile>>,
    cancel: &CancellationToken,
) -> CompileResult<CompactArtifact> {
    let artifact = CompactArtifact::from_verified(verified, cancel)
        .map_err(|error| compact_error("artifact construction", error, cancel))?;
    let Some(sources) = sources else {
        return Ok(artifact);
    };
    let mut documents = Vec::new();
    documents
        .try_reserve_exact(sources.len())
        .map_err(|_| SourcePackageError::Identity(DefinitionReferenceError::LimitExceeded))?;
    for source in sources {
        documents.push(SourceDocument {
            uri: source.name().to_owned(),
            text: copy_source_text(source.text(), cancel)?,
        });
    }
    let package = SourcePackage {
        executable_fingerprint: artifact
            .executable_fingerprint(cancel)
            .map_err(|error| compact_error("executable fingerprint", error, cancel))?,
        documents,
    };
    artifact
        .with_source_package(package, cancel)
        .map_err(|error| match error {
            CompactArtifactError::Source(error) => error.into(),
            error => compact_error("source attachment", error, cancel),
        })
}

/// Borrow each exact physical document using the existing admitted source anchors.
pub(super) fn source_documents<'a>(
    compilation: &'a CheckedCompilation<'_>,
    manifest: Option<&SourceManifest>,
    cancel: &CancellationToken,
) -> CompileResult<Vec<&'a SourceFile>> {
    let manifest = manifest.ok_or(SourcePackageError::MissingManifest)?;
    let invalid = SourcePackageError::InvalidDocument;
    let mut documents = Vec::new();
    documents
        .try_reserve_exact(manifest.documents.len())
        .map_err(|_| SourcePackageError::Identity(DefinitionReferenceError::LimitExceeded))?;
    for anchor in &manifest.documents {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let module = anchor.modules.first().ok_or_else(|| invalid.clone())?;
        let source = compilation
            .module(module)
            .ok_or_else(|| invalid.clone())?
            .source();
        let mut copies = iter::once(source)
            .chain(source.copied_sources())
            .filter(|file| {
                file.name() == anchor.uri && file.text().len() == anchor.byte_length as usize
            });
        let first = copies.next().ok_or_else(|| invalid.clone())?;
        if let Some(second) = copies.next() {
            // Same-name copies can have distinct content. The anchor commits
            // to exact bytes, while the ordinary route selects a unique file.
            let mut matching = None;
            for file in [first, second].into_iter().chain(copies) {
                let fingerprint = checked_text_fingerprint(file.text(), cancel)
                    .map_err(SourcePackageError::Identity)?;
                if fingerprint == anchor.fingerprint {
                    matching = Some(file);
                    break;
                }
            }
            documents.push(matching.ok_or_else(|| invalid.clone())?);
        } else {
            documents.push(first);
        }
    }
    Ok(documents)
}

/// Require a delivery whose independently decoded graph matches the source
/// compiler's own installation, including the patch predecessor.
pub(super) fn exact_packages(
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> CompileResult<Vec<PackageBytes>> {
    let failure = |reason: &str| compact_error("package export", reason, cancel);
    if !artifact.program().diagnostics_preserved() {
        return Err(failure("package lost diagnostic information"));
    }
    let files = artifact
        .to_packages(cancel)
        .map_err(|error| compact_error("package export", error, cancel))?;
    let (root, deps) = files.split_first().ok_or_else(|| failure("missing root"))?;
    let mut companions = Vec::new();
    companions
        .try_reserve_exact(deps.len())
        .map_err(|error| compact_error("package export", error, cancel))?;
    for file in deps {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        companions.push(file.bytes.as_slice());
    }
    let (_, same) = artifact
        .verify_export(&root.bytes, &companions, cancel)
        .map_err(|error| compact_error("package verification", error, cancel))?;
    if !same {
        return Err(failure("delivery changed the verified executable graph"));
    }
    Ok(files)
}

pub(super) fn compact_error(
    stage: &str,
    error: impl Display,
    cancel: &CancellationToken,
) -> EmbeddingError {
    if cancel.check().is_err() {
        EmbeddingError::Cancelled
    } else {
        EmbeddingError::Compilation {
            phase: CompilationPhase::BytecodeLowering,
            message: format!("Compact {stage}: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactOptions, export};
    use crate::engine::{core_engine, source::SourceSession};
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::{
        artifact::{ArtifactKind, CompactArtifact},
        program::{
            Origin,
            contract::{BodyRole, ExportTarget},
        },
        word::{Operands, decode_at},
    };
    use kagari_source::source::SourceFile;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    const URI: &str = "memory://compact-source-export.kgr";
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-source-export.kgr");
    const ASYNC_SOURCE: &str =
        include_str!("../../../tests/fixtures/compact-async-source-export.kgr");

    #[test]
    fn sdk_compact_debug_spans_disambiguate_async_bodies_with_the_same_name() {
        let cancel = CancellationToken::default();
        let uri = "memory://compact-async-source-export.kgr";
        let bytes = {
            let source = SourceSession::core(None, &cancel).unwrap();
            let checked = source
                .compile_source(SourceFile::new(uri, ASYNC_SOURCE))
                .unwrap();
            export(
                &checked,
                ArtifactOptions {
                    retain_source: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
        };
        let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        let package = artifact.source_package().unwrap();
        let program = artifact.program().program();
        let root = &program.modules[program.root.index()].identity;
        let worker = root.child("worker").unwrap();
        let document = package.documents.iter().position(|d| d.uri == uri).unwrap();
        assert_eq!(package.documents[document].text, ASYNC_SOURCE);
        let outer = ASYNC_SOURCE.find("pub fn work()").unwrap() as u32;
        let mut resumes = 0;
        for body in program
            .functions
            .iter()
            .filter(|b| b.identity.module() == &worker)
        {
            if body.role == BodyRole::Resume {
                resumes += 1;
                let mut mapped = false;
                for origin in &body.debug.origins {
                    if let Origin::Source { file, span } = &origin.origin {
                        assert_eq!(*file as usize, document);
                        assert!(span.end <= outer);
                        mapped = true;
                    }
                }
                assert!(mapped);
            }
        }
        assert_eq!(resumes, 3);
    }

    #[test]
    fn sdk_compact_export_preserves_verified_entry_imports_and_optional_source() {
        let cancel = CancellationToken::default();
        let (stripped, retained) = {
            let source = SourceSession::core(None, &cancel).unwrap();
            let checked = source.compile_source(SourceFile::new(URI, SOURCE)).unwrap();
            let stripped = export(&checked, ArtifactOptions::default()).unwrap();
            let retained = export(
                &checked,
                ArtifactOptions {
                    retain_source: true,
                    ..Default::default()
                },
            )
            .unwrap();
            (
                stripped.to_bytes(&cancel).unwrap(),
                retained.to_bytes(&cancel).unwrap(),
            )
        };
        assert_eq!(&stripped[..4], b"KBCE");
        assert_eq!(
            ArtifactKind::detect(&stripped).unwrap(),
            ArtifactKind::Package
        );
        let artifact = CompactArtifact::from_bytes(&stripped, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        let program = artifact.program().program();
        let root = &program.modules[program.root.index()];
        let entry = program.entry.unwrap();
        let id = &program.functions[entry.index()].identity.declaration;
        assert_eq!(id.module(), &root.identity);
        assert_eq!(id.name(), Some("main"));
        assert!(
            root.exports
                .iter()
                .any(|e| e.name == "main" && e.target == ExportTarget::Function(entry))
        );
        let nested = root.identity.child("nested").unwrap();
        let caller = program
            .functions
            .iter()
            .find(|body| {
                body.identity.module() == &nested
                    && body.identity.declaration.name() == Some("byte_len")
            })
            .expect("lowered inline function");
        let importer = program
            .modules
            .iter()
            .find(|module| module.identity == nested)
            .unwrap();
        let mut pc = 0;
        let import = loop {
            let instruction =
                decode_at(&caller.words, pc).expect("expected a verified Native call");
            if let Operands::CallNative { import, .. } = instruction.operands {
                break &importer.native_imports[import as usize];
            }
            pc = instruction.next_pc;
        };
        assert_eq!(import.instance.declaration.name(), Some("len"));
        assert_eq!(
            import.instance.declaration.module().package().as_str(),
            "kagari-alloc"
        );
        assert_eq!(import.signature.result, Ty::builtin(BuiltinType::U64));
        let retained = CompactArtifact::from_bytes(&retained, &cancel).unwrap();
        let package = retained.source_package().unwrap();
        assert_eq!(
            package.executable_fingerprint,
            artifact.executable_fingerprint(&cancel).unwrap()
        );
        let manifest = program.source_manifest.as_ref().unwrap();
        let file = manifest
            .documents
            .iter()
            .position(|d| d.uri == URI)
            .unwrap();
        let document = &package.documents[file];
        assert_eq!(document.uri, URI);
        assert_eq!(document.text, SOURCE);
        assert!(caller.debug.origins.iter().any(|item|matches!(&item.origin,Origin::Source{file:id,span}
            if *id as usize==file && SOURCE[span.start as usize..span.end as usize].contains("len"))));
        assert_eq!(
            retained.without_source_package().to_bytes(&cancel).unwrap(),
            stripped
        );

        let (program, _) = artifact.into_parts();
        let engine = core_engine(&cancel).unwrap();
        let program = engine.link(program, &cancel).unwrap();
        assert_eq!(
            program
                .runtime(Default::default())
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<()>(),
            Some(())
        );
    }
}
