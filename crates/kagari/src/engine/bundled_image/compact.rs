//! Offline Compact bootstrap; the live library and embedded products are not inputs.

use super::{CompactImage, SealedProviders, map, seal_image_providers, source_error};
use crate::{
    CompileResult,
    engine::source::{ArtifactOptions, assembly_error},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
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

use kagari_runtime::native::bundled::core_modules;
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceAssembly, SourceSnapshot},
};
use std::{collections::BTreeSet, fmt::Write as _, sync::Arc};

#[cfg(feature = "std-modules")]
use kagari_stdlib::{documents, selection::Selection};
#[cfg(feature = "stdlib")]
use kagari_stdlib::{portable::InstallationOptions, source};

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
    let images = vec![core];
    #[cfg(feature = "stdlib")]
    let mut images = images;
    #[cfg(feature = "stdlib")]
    if !core_only {
        for group in Selection::all().iter() {
            let selection = group.selection();
            let closure = || core_owners().chain(selection.iter().flat_map(documents::owners));
            let root = image_root(group.name(), closure())?;
            let standard = prepare_standard(&sources, root, selection, cancel)?;
            let members = group.owners();
            if members != documents::owners(group).cloned().collect() {
                return Err(source_error(format_args!(
                    "incorrect source inventory for {group:?}"
                )));
            }
            let (image, _) = encode(
                group.name(),
                &standard,
                Some((&foundation, &images)),
                closure(),
                documents::owners(group),
                cancel,
            )?;
            images.push(image);
        }
    }
    #[cfg(not(feature = "stdlib"))]
    drop(foundation);
    Ok(images)
}

pub(in crate::engine) fn core_owners() -> impl Iterator<Item = &'static ModuleIdentity> {
    packaged_modules().iter().map(|file| file.module_identity())
}

pub(in crate::engine) fn core_sources(cancel: &CancellationToken) -> CompileResult<SourceSnapshot> {
    include_foundation(SourceSnapshot::default(), cancel).map_err(assembly_error)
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
        core_modules().collect(),
        cancel,
    )?;
    let source = with_root(sources.clone(), &root)
        .finish(cancel)
        .map_err(assembly_error)?;
    let core = check_root(&mut analysis, source, root, sealed, cancel)?;
    encode("core", &core, None, core_owners(), core_owners(), cancel)
}

pub(super) fn image_root<'a>(
    stem: &str,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
) -> CompileResult<Arc<SourceFile>> {
    let mut text = String::new();
    for owner in owners {
        let alias = match owner.package().as_str() {
            CORE_PACKAGE_ID => "core",
            ALLOC_PACKAGE_ID => "alloc",
            #[cfg(feature = "stdlib")]
            "kagari-std" => "std",
            _ => {
                return Err(source_error(format_args!(
                    "unexpected bundled owner {owner}"
                )));
            }
        };
        // The bootstrap is an external client. Parents declare their children,
        // including private ones; encode still checks the complete owner set.
        if owner.path_len() == 1 {
            writeln!(text, "use {alias}::{} as _;", owner.segment(0).unwrap()).unwrap();
        }
    }
    if stem == "core" {
        // Demand the concrete Script bodies from the ordinary compiler.
        // Explicit calls keep these witnesses independent of for-loop lowering.
        text.push_str("use core::iter::{Iterable, Iterator};\nfn main() {\n");
        for ty in ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"] {
            for bounds in ["..", "..="] {
                writeln!(text, "    (0{ty}{bounds}1{ty}).iter().next();").unwrap();
            }
        }
        text.push_str("}\n");
    } else {
        text.push_str("fn main() {}\n");
    }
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
    selection: Selection,
    cancel: &CancellationToken,
) -> CompileResult<PreparedImage> {
    let mut assembly = core.clone().assembly();
    assembly
        .add_files(selection.iter().flat_map(documents::members).cloned())
        .add_common_aliases(&FOUNDATION.aliases());
    let source = assembly.finish(cancel).map_err(assembly_error)?;
    let mut analysis = SemanticDb::default();
    let mut options = InstallationOptions::default();
    let modules = selection
        .iter()
        .map(|group| source::registration(group, &mut options))
        .collect::<Vec<_>>();
    let std_owners = selection
        .iter()
        .flat_map(documents::owners)
        .collect::<BTreeSet<_>>();
    for (owner, _) in &modules {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if !std_owners.contains(owner) {
            return Err(source_error(format_args!(
                "unselected Std Native owner {owner}"
            )));
        }
    }
    // The sealer needs the complete catalog for Core storage and callable
    // requirements. Its Core evidence is not an input to Std executable admission.
    let mut sealed = seal_image_providers(
        &mut analysis,
        &source,
        core_owners().chain(std_owners.iter().copied()),
        core_modules().chain(modules).collect(),
        cancel,
    )?;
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
    // The external bootstrap explicitly imports every owner. A client prelude
    // would pull in common re-exports outside the selected group.
    let mut assembly = with_root(source, &root);
    assembly.add_aliases(
        [root.module_identity().package()],
        &documents::library().aliases(),
    );
    let snapshot = assembly.finish(cancel).map_err(assembly_error)?;
    check_root(&mut analysis, snapshot, root, sealed, cancel)
}

#[cfg(feature = "std-modules")]
pub(in crate::engine) fn standard_sources(
    core: &SourceSnapshot,
    selection: Selection,
    cancel: &CancellationToken,
) -> CompileResult<SourceSnapshot> {
    let mut assembly = core.clone().assembly();
    assembly
        .add_files(documents::selected(selection))
        .add_common_aliases(&FOUNDATION.aliases());
    assembly.finish(cancel).map_err(assembly_error)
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
    foundation: Option<(&[ExecutableModule], &[CompactImage])>,
    closure: impl IntoIterator<Item = &'a ModuleIdentity>,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> CompileResult<(CompactImage, Vec<ExecutableModule>)> {
    let products = foundation
        .map(|(_, images)| images)
        .unwrap_or_default()
        .iter()
        .map(|image| (image.stem, image.bytes.as_slice()))
        .collect::<Vec<_>>();
    let foundation = foundation.map(|(modules, _)| modules);
    let sealed = input.sealed.evidence.as_ref();
    let (core, standard) = match foundation {
        Some(core) => (core, sealed),
        None => (sealed, &[][..]),
    };
    let artifact = compile(&input.checked, core, standard, cancel)?;
    // Derive the handoff and the map from exactly the bytes the consumer sees.
    let (bytes, decoded) = artifact
        .build_provider(stem, &products, cancel)
        .map_err(source_error)?;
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
    let actual = product
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .collect::<BTreeSet<_>>();
    if actual != expected {
        return Err(source_error(format_args!(
            "unexpected Compact {stem} module closure, missing {:?}, extra {:?}",
            expected.difference(&actual),
            actual.difference(&expected)
        )));
    }
    if let Some(foundation) = foundation {
        let embedded = provider::project(product, core_owners(), cancel).map_err(source_error)?;
        map::check_evidence(&embedded, foundation)?;
    }
    // Validate the entire provider closure before narrowing adapter authority
    // to this group. Shared dependencies have their own image and selector map.
    let cohort = expected.into_iter().filter(|id| {
        *id != input.root.module_identity()
            && (foundation.is_none() || id.package().as_str() == "kagari-std")
    });
    let mut evidence = provider::project(product, cohort, cancel).map_err(source_error)?;
    map::check_evidence(&evidence, sealed)?;
    let owners = owners.into_iter().collect::<BTreeSet<_>>();
    evidence.retain(|module| owners.contains(&module.identity));
    let selectors = input
        .sealed
        .targets
        .iter()
        .filter(|(_, id)| owners.contains(id.module()))
        .cloned()
        .collect::<Vec<_>>();
    let map = map::encode(
        decoded.executable_fingerprint(),
        &owners,
        &selectors,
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
    // Match the public artifact producer. Different optimization policies
    // give the same declarations incompatible words and module tables.
    let mut lowering = ArtifactOptions::default().lowering;
    lowering.cancel = cancel.clone();
    let mir = lower_program_with_demands(&checked, &lowering, None).map_err(source_error)?;
    let emitted = compact_emit::emit_with_level(&mir, lowering.optimization.level, cancel)
        .map_err(source_error)?;
    let verified = VerifiedCompactProgram::new(emitted, cancel).map_err(source_error)?;
    CompactArtifact::from_verified(verified, cancel).map_err(source_error)
}
