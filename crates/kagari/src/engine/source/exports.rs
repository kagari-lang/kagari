//! Prepare Compact executables from checked source and retain optional source text.

use super::{
    CheckedModule, SourceSession,
    driver::{Driver, Lowered, Profile},
    inputs::{SourceEdit, copy_source_text},
};
use crate::{
    CompileResult,
    engine::source_providers::SourceProviders,
    error::{CompilationPhase, EmbeddingError},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    source_package::SourcePackageError,
    verify::VerifiedCompactProgram,
};
use kagari_compiler::source::{
    admission::CheckedCompilation, lower::instances::MirLoweringOptions,
    provenance::collect_authored_sources,
};
use kagari_exec::source::{SourceDocument, SourcePackage};
use kagari_exec::{
    declarations::executable::ExecutableModule, exec_types::named::NamedDeclaration,
    updates::DemandEnvelope,
};
use kagari_mir::passes::PassOptions;
#[cfg(feature = "stdlib")]
use kagari_runtime::compact::Engine;
use kagari_runtime::compact::{LinkError, SharedProgram, Update};
use kagari_source::{presentation::DiagnosticReport, source_database::SourceSnapshot};
#[cfg(feature = "std-modules")]
use kagari_stdlib::selection::StdModule;
#[cfg(feature = "stdlib")]
use kagari_stdlib::{io::OutputBindings, portable};
use kagari_types::arithmetic::OverflowPolicy;
use std::{collections::HashSet, fmt::Display, sync::Arc};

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

/// Checked source preparation or Runtime admission failed before publication.
#[derive(Debug, thiserror::Error)]
pub enum SourceUpdateError {
    #[error(transparent)]
    Source(#[from] EmbeddingError),

    #[error(transparent)]
    Link(#[from] LinkError),
}

impl SourceUpdateError {
    /// Borrow the failed source candidate's diagnostics, if preparation produced any.
    pub fn diagnostics(&self) -> Option<&DiagnosticReport> {
        match self {
            Self::Source(error) => error.diagnostics(),
            Self::Link(_) => None,
        }
    }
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
            .with_edits(&[SourceEdit::Replace { name, text }], cancel)?
            .recheck(cancel)
    }

    /// Stage a checked candidate from this Compact source profile against the
    /// exact base captured by `program`. This does not publish or update the session.
    pub fn prepare_update(
        &self,
        program: &SharedProgram,
        candidate: &CheckedModule,
        lowering: &MirLoweringOptions,
    ) -> Result<Update, SourceUpdateError> {
        program.prepare_update_with(&lowering.cancel, |demands, headers| {
            self.require_shared_capture(candidate)?;
            Ok(prepare_retained(candidate, lowering, demands, headers)?)
        })
    }

    fn require_shared_capture(&self, checked: &CheckedModule) -> CompileResult<()> {
        if Arc::ptr_eq(
            &self.source_providers,
            &checked.inputs().source_providers.providers,
        ) {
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
    compilation: &CheckedCompilation<'_>,
    verified: VerifiedCompactProgram,
    retain_source: bool,
    cancel: &CancellationToken,
) -> CompileResult<CompactArtifact> {
    let artifact = CompactArtifact::from_verified(verified, cancel)
        .map_err(|error| compact_error("artifact construction", error, cancel))?;
    if !retain_source {
        return Ok(artifact);
    }
    let package = source_package(compilation, &artifact, cancel)?;
    artifact
        .with_source_package(package, cancel)
        .map_err(|error| match error {
            CompactArtifactError::Source(error) => error.into(),
            error => compact_error("source attachment", error, cancel),
        })
}

pub(super) fn prepare_retained(
    candidate: &CheckedModule,
    lowering: &MirLoweringOptions,
    demands: &DemandEnvelope,
    headers: &[NamedDeclaration],
) -> CompileResult<VerifiedCompactProgram> {
    Lowered::new(
        candidate,
        lowering,
        Some((demands, headers)),
        Driver::default(),
    )?
    .into_program()
}

fn source_package(
    compilation: &CheckedCompilation<'_>,
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> CompileResult<SourcePackage> {
    let manifest = artifact
        .program()
        .program()
        .source_manifest
        .as_ref()
        .ok_or(SourcePackageError::MissingManifest)?;
    // The same collector ordered the physical documents when MIR captured these
    // anchors. Do not reconstruct them by URI: different sources can share a name.
    let owners: HashSet<_> = artifact
        .program()
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .collect();
    let sources = collect_authored_sources(compilation, |id| owners.contains(id), cancel)
        .map_err(SourcePackageError::from)?;
    if sources.documents.len() != manifest.documents.len() {
        return Err(SourcePackageError::InvalidDocument.into());
    }
    let documents = manifest
        .documents
        .iter()
        .zip(sources.documents)
        .map(|(anchor, source)| {
            Ok(SourceDocument {
                modules: anchor.modules.clone(),
                uri: source.name().to_owned(),
                text: copy_source_text(source.text(), cancel)?,
                fingerprint: anchor.fingerprint,
            })
        })
        .collect::<CompileResult<_>>()?;
    Ok(SourcePackage {
        executable_fingerprint: artifact.executable_fingerprint(),
        documents,
        declarations: manifest.declarations.clone(),
        executables: artifact.executable_sources(cancel)?,
    })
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
        artifact::{ArtifactKind, CompactArtifact, CompactArtifactError},
        source_package::SourcePackageError,
        word::{Operands, decode_at},
    };
    use kagari_exec::{
        exec_types::{ClosureKind, GeneratedEntry},
        source::ExecutableOrigin,
        updates::CallRequirement,
    };
    use kagari_source::source::SourceFile;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    const URI: &str = "memory://compact-source-export.kgr";
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-source-export.kgr");
    const ASYNC_SOURCE: &str =
        include_str!("../../../tests/fixtures/compact-async-source-export.kgr");

    #[test]
    fn sdk_compact_sources_keep_exact_async_owners() {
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
        let [outer, authored] = [root, &worker].map(|owner| {
            package
                .declarations
                .iter()
                .find(|anchor| {
                    anchor.declaration.module() == owner
                        && anchor.declaration.name() == Some("work")
                })
                .unwrap()
        });
        let document = &package.documents[authored.document as usize];
        assert_eq!(document.uri, uri);
        assert_eq!(document.text, ASYNC_SOURCE);
        assert!(
            document.text[authored.range.start..authored.range.end]
                .starts_with("pub async fn work")
        );
        let records = &package.executables;
        let factory = records
            .iter()
            .find(|record| {
                record.target.generated.is_none()
                    && record.target.declaration == authored.declaration
            })
            .unwrap();
        let resume_of = |factory| {
            records.iter().find(|record| matches!(
            record.target.generated.as_deref(),
            Some(GeneratedEntry::AsyncResume { factory: owner }) if owner.as_ref() == factory
        )).unwrap()
        };
        let closure_of = |kind, creator| {
            records.iter().position(|record| matches!(
            record.target.generated.as_deref(),
            Some(GeneratedEntry::Closure { kind: found, owner, .. }) if *found == kind && owner.as_ref() == creator
        )).unwrap()
        };
        let resume = resume_of(&factory.target);
        let closure = &records[closure_of(ClosureKind::AsyncFactory, &resume.target)];
        let closure_resume = resume_of(&closure.target);
        let block = closure_of(ClosureKind::AsyncBlock, &closure_resume.target);
        for (record, origin) in [
            (factory, ExecutableOrigin::Named),
            (resume, ExecutableOrigin::Resume),
            (closure, ExecutableOrigin::Async),
            (closure_resume, ExecutableOrigin::Resume),
            (&records[block], ExecutableOrigin::Async),
        ] {
            assert_eq!(record.origin, origin);
            assert_eq!(record.authored.as_ref(), Some(&authored.declaration));
        }

        let mut wrong_kind = package.clone();
        wrong_kind.executables[block].origin = ExecutableOrigin::Closure;
        let mut wrong_scope = package.clone();
        wrong_scope.executables[block].authored = Some(outer.declaration.clone());
        for forged in [wrong_kind, wrong_scope] {
            assert!(matches!(
                CompactArtifact::from_bytes(&bytes, &cancel)
                    .unwrap()
                    .with_source_package(forged, &cancel),
                Err(CompactArtifactError::Source(
                    SourcePackageError::OriginMismatch
                )),
            ));
        }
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
        let entry = program.exports.entry.as_ref().expect("verified main entry");
        assert_eq!(entry.module(), &root.identity);
        assert_eq!(entry.name(), Some("main"));
        assert_eq!(
            program.exports.function(&root.identity, "main").as_ref(),
            Some(entry)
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
        let body = program
            .update_evidence
            .bodies
            .iter()
            .find(|body| body.requirement.origin == caller.identity)
            .unwrap();
        assert!(body.requirement.calls.iter().any(|call| {
            matches!(call, CallRequirement::Native(witness)
                if witness.importer == nested && witness.import == *import)
        }));

        let retained = CompactArtifact::from_bytes(&retained, &cancel).unwrap();
        let package = retained.source_package().unwrap();
        assert_eq!(
            package.executable_fingerprint,
            artifact.executable_fingerprint()
        );
        let manifest = program.source_manifest.as_ref().unwrap();
        assert_eq!(package.declarations, manifest.declarations);
        let anchor = package
            .declarations
            .iter()
            .find(|anchor| anchor.declaration == caller.identity.declaration)
            .unwrap();
        let document = &package.documents[anchor.document as usize];
        assert_eq!(document.uri, URI);
        assert_eq!(document.text, SOURCE);
        assert!(document.modules.contains(&nested));
        assert!(document.modules.contains(&root.identity));
        let start = SOURCE.find("pub fn byte_len()").unwrap();
        let end = start + SOURCE[start..].find('}').unwrap() + 1;
        assert_eq!((anchor.range.start, anchor.range.end), (start, end));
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
                .run_entry(&cancel)
                .unwrap()
                .scalar::<()>(),
            Some(())
        );
    }
}
