//! Offline Compact bootstrap; the live library and embedded products are not inputs.

use super::{CompactImage, SealedProviders, map, seal_image_providers, source_error};
use crate::{CompileResult, engine::source::assembly_error, error::EmbeddingError};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::compact::{
    artifact::{CompactArtifact, provider},
    verify::VerifiedCompactProgram,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::{
    ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, LIBRARY as FOUNDATION, include_foundation, packaged_modules,
};
use kagari_exec::declarations::executable::ExecutableModule;

use kagari_runtime::native::bundled::core_bindings;
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceAssembly, SourceSnapshot},
};
use std::{collections::BTreeSet, fmt::Write as _, sync::Arc};

#[cfg(feature = "stdlib")]
use kagari_std_source::{
    STD_PACKAGE_ID, add_standard_defaults, output_modules, packaged_modules as standard_modules,
};
#[cfg(feature = "stdlib")]
use kagari_stdlib::{io, source};

// Remove this private source substitution when CP3 switches the canonical declaration.
const COMPACT_TASK_SOURCE: &str =
    include_str!("../../../../kagari-runtime/tests/fixtures/compact-kernel-task-provider.kgr");

pub(super) fn generate(
    core_only: bool,
    cancel: &CancellationToken,
) -> CompileResult<Vec<CompactImage>> {
    if !core_only && !cfg!(feature = "stdlib") {
        return Err(source_error(
            "Compact Std generation requires the stdlib feature",
        ));
    }
    let sources = core_sources(cancel)?;
    let (core, foundation) = build_core(&sources, cancel)?;
    let mut images = Vec::with_capacity(if core_only { 1 } else { 2 });
    images.push(core);
    #[cfg(feature = "stdlib")]
    if !core_only {
        let root = image_root("standard", core_owners().chain(standard_owners()))?;
        let output = io::bindings(|_, _| unreachable!("image generation only prepares bindings"));
        let standard = prepare_standard(&sources, root, output, cancel)?;
        let (image, _) = encode(
            "standard",
            &standard,
            Some(&foundation),
            core_owners().chain(standard_owners()),
            standard_owners(),
            cancel,
        )?;
        images.push(image);
    }
    #[cfg(not(feature = "stdlib"))]
    drop(foundation);
    Ok(images)
}

pub(in crate::engine) fn core_owners() -> impl Iterator<Item = &'static ModuleIdentity> {
    packaged_modules().iter().map(|file| file.module_identity())
}

#[cfg(feature = "stdlib")]
pub(in crate::engine) fn standard_owners() -> impl Iterator<Item = &'static ModuleIdentity> {
    standard_modules()
        .iter()
        .chain(output_modules())
        .map(|file| file.module_identity())
}

pub(in crate::engine) fn core_sources(cancel: &CancellationToken) -> CompileResult<SourceSnapshot> {
    let foundation =
        include_foundation(SourceSnapshot::default(), cancel).map_err(assembly_error)?;
    let owner = ModuleIdentity::new(CORE_PACKAGE_ID, ["task"]).map_err(source_error)?;
    let file = foundation
        .module(&owner)
        .ok_or_else(|| source_error("missing Core Task source"))?;
    let task = SourceFile::new_in_module(file.name(), COMPACT_TASK_SOURCE, owner.clone())
        .map_err(source_error)?;
    let projected = foundation.project_modules(
        |file| (file.module_identity() != &owner).then(|| file.module_identity().clone()),
        foundation.packages().clone(),
        cancel,
    )?;
    Ok(projected.include_files([Arc::new(task)], cancel)?)
}

fn build_core(
    sources: &SourceSnapshot,
    cancel: &CancellationToken,
) -> CompileResult<(CompactImage, Vec<ExecutableModule>)> {
    let root = image_root("core", core_owners())?;
    let mut analysis = SemanticDb::default();
    let sealed = seal_image_providers(
        &mut analysis,
        sources,
        core_owners(),
        core_bindings().collect(),
        cancel,
    )?;
    let source = with_root(sources.clone(), &root)
        .finish(cancel)
        .map_err(assembly_error)?;
    let core = check_root(&mut analysis, source, root, sealed, cancel)?;
    encode("core", &core, None, core_owners(), core_owners(), cancel)
}

fn image_root<'a>(
    stem: &str,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
) -> CompileResult<Arc<SourceFile>> {
    let mut text = String::new();
    for owner in owners {
        let alias = match owner.package().as_str() {
            CORE_PACKAGE_ID => "core",
            ALLOC_PACKAGE_ID => "alloc",
            #[cfg(feature = "stdlib")]
            STD_PACKAGE_ID => "std",
            _ => {
                return Err(source_error(format_args!(
                    "unexpected bundled owner {owner}"
                )));
            }
        };
        write!(text, "use {alias}").unwrap();
        for segment in owner.segments() {
            write!(text, "::{segment}").unwrap();
        }
        text.push_str(" as _;\n");
    }
    text.push_str("fn main() {}\n");
    Ok(Arc::new(SourceFile::new(
        format!("memory://compact-{stem}-image.kgr"),
        text,
    )))
}

pub(super) struct PreparedImage {
    root: Arc<SourceFile>,
    checked: CheckedProgram,
    sealed: SealedProviders,
}

#[cfg(feature = "stdlib")]
fn prepare_standard(
    core: &SourceSnapshot,
    root: Arc<SourceFile>,
    output: io::OutputBindings,

    cancel: &CancellationToken,
) -> CompileResult<PreparedImage> {
    let source = standard_sources(core, cancel)?;
    let mut analysis = SemanticDb::default();
    let adapters = source::modules()
        .into_iter()
        .chain([source::output(output)])
        .map(|module| (module.identity, module.bindings));
    // The current sealer needs the complete catalog for Core storage and callable
    // requirements. Its Core evidence is not an input to Std executable admission.
    let mut sealed = seal_image_providers(
        &mut analysis,
        &source,
        core_owners().chain(standard_owners()),
        core_bindings().chain(adapters).collect(),
        cancel,
    )?;
    let std_owners = standard_owners().collect::<BTreeSet<_>>();
    sealed.evidence = sealed
        .evidence
        .iter()
        .filter(|module| std_owners.contains(&module.identity))
        .cloned()
        .collect::<Vec<_>>()
        .into();
    sealed
        .targets
        .retain(|(_, id)| std_owners.contains(id.module()));
    let checked = check_standard_program(&mut analysis, source, &root, cancel)?;
    Ok(PreparedImage {
        root,
        checked,
        sealed,
    })
}

#[cfg(feature = "stdlib")]
pub(in crate::engine) fn standard_sources(
    core: &SourceSnapshot,
    cancel: &CancellationToken,
) -> CompileResult<SourceSnapshot> {
    let mut assembly = core.clone().assembly();
    assembly
        .add_files(standard_modules().iter().chain(output_modules()).cloned())
        .add_common_aliases(&FOUNDATION.aliases());
    assembly.finish(cancel).map_err(assembly_error)
}

#[cfg(feature = "stdlib")]
pub(super) fn check_standard_program(
    analysis: &mut SemanticDb,
    source: SourceSnapshot,
    root: &Arc<SourceFile>,
    cancel: &CancellationToken,
) -> CompileResult<CheckedProgram> {
    let mut assembly = with_root(source, root);
    add_standard_defaults(&mut assembly, [root.module_identity().package()]);
    let source = assembly.finish(cancel).map_err(assembly_error)?;
    let snapshot = analysis.snapshot(source, cancel).map_err(source_error)?;
    snapshot
        .check_program(root.id(), cancel)
        .map_err(source_error)
}

fn with_root(source: SourceSnapshot, root: &Arc<SourceFile>) -> SourceAssembly {
    let mut assembly = source.assembly();
    assembly
        .add_files([Arc::clone(root)])
        .add_common_aliases(&FOUNDATION.aliases());
    assembly
}

fn check_root(
    analysis: &mut SemanticDb,
    source: SourceSnapshot,
    root: Arc<SourceFile>,
    sealed: SealedProviders,
    cancel: &CancellationToken,
) -> CompileResult<PreparedImage> {
    let snapshot = analysis.snapshot(source, cancel).map_err(source_error)?;
    let checked = snapshot
        .check_program(root.id(), cancel)
        .map_err(source_error)?;
    Ok(PreparedImage {
        root,
        checked,
        sealed,
    })
}

fn encode<'a>(
    stem: &'static str,
    input: &PreparedImage,
    foundation: Option<&[ExecutableModule]>,
    closure: impl IntoIterator<Item = &'a ModuleIdentity>,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> CompileResult<(CompactImage, Vec<ExecutableModule>)> {
    let sealed = input.sealed.evidence.as_ref();
    let (core, standard) = match foundation {
        Some(core) => (core, sealed),
        None => (sealed, &[][..]),
    };
    let artifact = compile(&input.checked, core, standard, cancel)?;
    let bytes = artifact.to_bytes(cancel).map_err(source_error)?;
    // Derive the handoff and the map from exactly the bytes the consumer sees.
    let decoded = CompactArtifact::from_bytes(&bytes, cancel).map_err(source_error)?;
    if decoded.source_package().is_some() {
        return Err(source_error("bundled image must be source-free"));
    }
    let product = decoded.program();
    let mut expected = BTreeSet::from([input.root.module_identity()]);
    for owner in closure {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if !expected.insert(owner) {
            return Err(source_error(format_args!("repeated image owner {owner}")));
        }
    }
    if product
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .collect::<BTreeSet<_>>()
        != expected
    {
        return Err(source_error(format_args!(
            "unexpected Compact {stem} module closure"
        )));
    }
    if let Some(foundation) = foundation {
        let embedded = provider::project(product, core_owners(), cancel).map_err(source_error)?;
        map::check_evidence(&embedded, foundation)?;
    }
    let owners = owners.into_iter().collect::<BTreeSet<_>>();
    let evidence =
        provider::project(product, owners.iter().copied(), cancel).map_err(source_error)?;
    map::check_evidence(&evidence, &input.sealed.evidence)?;
    let map = map::encode(
        decoded.executable_fingerprint(),
        &owners,
        &input.sealed.targets,
        &evidence,
        cancel,
    )?;
    Ok((CompactImage { stem, bytes, map }, evidence))
}

pub(super) fn compile(
    checked: &CheckedProgram,
    core: &[ExecutableModule],
    standard: &[ExecutableModule],
    cancel: &CancellationToken,
) -> CompileResult<CompactArtifact> {
    let checked = CheckedCompilation::from_image_sources(checked, core, standard, cancel)
        .map_err(source_error)?;
    let mir =
        lower_program_with_demands(&checked, &Default::default(), None).map_err(source_error)?;
    let emitted = compact_emit::emit(&mir, cancel).map_err(source_error)?;
    let verified = VerifiedCompactProgram::new(emitted, cancel).map_err(source_error)?;
    CompactArtifact::from_verified(verified, cancel).map_err(source_error)
}
