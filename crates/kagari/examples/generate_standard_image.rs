//! Regenerate bundled provider images; pass `--check` to compare without writing.
//! With only the `source` feature, check or regenerate the core image alone.
//!
//! Before CP3, `--compact DIR` stages Compact pairs in a new directory without
//! replacing the live legacy images. `--compact DIR --check` compares that directory.
#[cfg(feature = "stdlib")]
use kagari::engine::KagariEngine;
use kagari::engine::bundled_image::{
    CompactImage, CoreImageSource, compile_core, generate_compact,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity},
};
use kagari_bytecode::artifact::KbcArtifact;
#[cfg(feature = "stdlib")]
use kagari_core_source::packaged_modules;
use kagari_exec::declarations::executable::ExecutableModule;
#[cfg(feature = "stdlib")]
use kagari_runtime::host::HostError;
use kagari_runtime::native::{bundled::Target, catalog::DeclarationCatalog};
#[cfg(feature = "stdlib")]
use kagari_source::source::SourceFile;
#[cfg(feature = "stdlib")]
use kagari_stdlib::{
    io as script_io,
    source::{self, Module},
};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::Path,
};
#[cfg(feature = "stdlib")]
use std::{collections::BTreeSet, io};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (mut check, mut core_only, mut compact) = (false, false, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--check") if !check => check = true,
            Some("--core-only") if !core_only => core_only = true,
            Some("--compact") if compact.is_none() => {
                compact = Some(
                    args.next()
                        .filter(|dir| !dir.as_encoded_bytes().starts_with(b"--"))
                        .ok_or("--compact requires a staging directory")?,
                );
            }
            _ => {
                return Err(
                    "usage: generate_standard_image [--check] [--core-only] [--compact DIR]".into(),
                );
            }
        }
    }
    let cancel = CancellationToken::default();
    if let Some(directory) = compact {
        let images = generate_compact(core_only || !cfg!(feature = "stdlib"), &cancel)?;
        return stage_compact(Path::new(&directory), &images, check);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let CoreImageSource {
        artifact,
        selectors,
        evidence,
    } = compile_core(&cancel).unwrap();
    let (bytes, map) = encode_image(artifact, selectors, &evidence, &cancel);
    write_product(&root.join("../kagari-core-image/core.kbc"), &bytes, check);
    write_product(
        &root.join("../kagari-core-image/core.map"),
        map.as_bytes(),
        check,
    );
    #[cfg(feature = "stdlib")]
    if !core_only {
        let (bytes, map) = generate_standard(&cancel);
        write_product(
            &root.join("../kagari-stdlib/image/standard.kbc"),
            &bytes,
            check,
        );
        write_product(
            &root.join("../kagari-stdlib/image/standard.map"),
            map.as_bytes(),
            check,
        );
    }
    Ok(())
}

fn stage_compact(
    directory: &Path,
    images: &[CompactImage],
    check: bool,
) -> Result<(), Box<dyn Error>> {
    if !check {
        // Requiring a new directory also prevents writes into a live image directory.
        fs::create_dir(directory)
            .map_err(|error| format!("create {}: {error}", directory.display()))?;
    }
    for image in images {
        for (extension, expected) in [
            ("kbc", image.bytes.as_slice()),
            ("map", image.map.as_bytes()),
        ] {
            let path = directory.join(format!("{}.{extension}", image.stem));
            if check {
                let actual =
                    fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
                if actual != expected {
                    return Err(format!("stale {}", path.display()).into());
                }
            } else {
                File::create_new(&path)
                    .and_then(|mut file| file.write_all(expected))
                    .map_err(|error| format!("write {}: {error}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn write_product(path: &Path, bytes: &[u8], check: bool) {
    if check {
        assert!(
            fs::read(path).unwrap().as_slice() == bytes,
            "stale {}",
            path.display()
        );
    } else {
        fs::write(path, bytes).unwrap();
    }
}

#[cfg(feature = "stdlib")]
fn stdout_bindings() -> script_io::OutputBindings {
    script_io::bindings(|text, suffix| {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.write_all(suffix.as_bytes()))
            .and_then(|()| stdout.flush())
            .map_err(|error| HostError::new(error.to_string()))
    })
}

#[cfg(feature = "stdlib")]
fn authored_engine(cancel: &CancellationToken) -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(Some(stdout_bindings()), cancel)
        .unwrap();
    builder.build().unwrap()
}

#[cfg(feature = "stdlib")]
fn generate_standard(cancel: &CancellationToken) -> (Vec<u8>, String) {
    let engine = authored_engine(cancel);
    let root = SourceFile::new("memory://standard-image.kgr", "fn main() {}\n");
    let artifact = engine
        .compile_to_artifact(root.clone(), Default::default())
        .unwrap();
    let records = &artifact;
    let modules = source::modules()
        .into_iter()
        .chain([source::output(stdout_bindings())])
        .collect::<Vec<_>>();
    let core = packaged_modules()
        .iter()
        .map(|module| module.module_identity())
        .collect::<BTreeSet<_>>();
    let providers = modules
        .iter()
        .map(|module| &module.identity)
        .collect::<BTreeSet<_>>();
    assert_eq!(core.len(), packaged_modules().len());
    assert_eq!(providers.len(), modules.len());
    assert!(core.is_disjoint(&providers));
    assert_eq!(&records.header.module_identity, root.module_identity());
    assert_eq!(
        records
            .program
            .modules
            .iter()
            .map(|module| &module.identity)
            .collect::<BTreeSet<_>>(),
        core.union(&providers)
            .copied()
            .chain([root.module_identity()])
            .collect(),
        "image must contain only the synthetic root and the selected providers",
    );
    encode_image(
        artifact,
        modules
            .into_iter()
            .map(
                |Module {
                     identity, bindings, ..
                 }| {
                    (
                        identity,
                        bindings.into_iter().map(|binding| binding.target).collect(),
                    )
                },
            )
            .collect(),
        engine.native_installation().executable_modules(),
        cancel,
    )
}

fn encode_image(
    artifact: KbcArtifact,
    selectors: Vec<(ModuleIdentity, Vec<Target>)>,
    evidence: &[ExecutableModule],
    cancel: &CancellationToken,
) -> (Vec<u8>, String) {
    assert!(artifact.source.is_none());
    let bytes = artifact.to_bytes().unwrap();
    let fingerprint = artifact.header.content_hash.0;
    let verified = artifact.into_verified(&Default::default(), cancel).unwrap();
    let (_, mut projected) = DeclarationCatalog::from_verified_provider_modules(
        verified.bytecode(),
        selectors.iter().map(|(owner, _)| owner),
        cancel,
    )
    .unwrap();
    let mut map =
        String::from("# Generated by generate_standard_image; paired with its KBC image.\n");
    writeln!(map, "image\t{fingerprint:016x}").unwrap();
    let mut sealed = evidence
        .iter()
        .map(|module| (&module.identity, module))
        .collect::<BTreeMap<_, _>>();
    for (identity, bindings) in selectors {
        write_owner(&mut map, "provider", &identity);
        map.push('\n');
        let Some(evidence) = sealed.remove(&identity) else {
            assert!(bindings.is_empty(), "no executable evidence for {identity}");
            continue;
        };
        let declarations = &evidence.native_declarations;
        assert_eq!(
            bindings.len(),
            declarations.len(),
            "binding count for {identity}"
        );
        // The source installer submits in binding order; the sealer preserves it per owner.
        for (binding, declaration) in bindings.into_iter().zip(declarations) {
            let path = &declaration.declaration;
            assert_eq!(path.module(), &identity);
            assert!(
                projected.remove(path).is_some(),
                "missing or repeated image target {path:?}"
            );
            match (binding, path.segments().as_slice()) {
                (Target::Function(name), [function])
                    if function.kind == DefinitionKind::Function && function.name == name =>
                {
                    write_owner(&mut map, "fn", &identity);
                    writeln!(map, "\t{name}\t{}", function.occurrence).unwrap();
                }
                (Target::Method { header, method }, [owner, member])
                    if owner.kind == DefinitionKind::Impl
                        && owner.name.is_empty()
                        && member.kind == DefinitionKind::Method
                        && member.name == method =>
                {
                    assert!(!header.contains(['\t', '\r', '\n']));
                    write_owner(&mut map, "method", &identity);
                    writeln!(
                        map,
                        "\t{header}\t{method}\t{}\t{}",
                        owner.occurrence, member.occurrence
                    )
                    .unwrap();
                }
                (target, _) => {
                    panic!("mismatched source selector {target:?} and sealed path {path:?}")
                }
            }
        }
    }
    assert!(
        sealed.is_empty() && projected.is_empty(),
        "unmapped Native targets"
    );
    (bytes, map)
}

fn write_owner(map: &mut String, entry: &str, owner: &ModuleIdentity) {
    write!(map, "{entry}\t{}\t", owner.package()).unwrap();
    for (index, segment) in owner.segments().enumerate() {
        if index != 0 {
            map.push_str("::");
        }
        map.push_str(segment);
    }
}

#[cfg(all(test, feature = "stdlib"))]
mod tests {
    use super::{CancellationToken, SourceFile, authored_engine};
    use kagari_bytecode::artifact::KbcArtifact;
    use kagari_runtime::{
        Runtime, error::RuntimeErrorKind, module::entry::ProgramEntry, program::Program,
    };
    use kagari_stdlib::{io, portable};
    use std::sync::{Arc, Mutex};

    #[test]
    fn independently_compiled_artifact_links_to_the_embedded_providers() {
        let cancel = CancellationToken::default();
        let source = SourceFile::new(
            "memory://portable-installation.kgr",
            include_str!("../../kagari-stdlib/tests/fixtures/portable-installation.kgr"),
        );
        let artifact = authored_engine(&cancel)
            .compile_to_artifact(source, Default::default())
            .unwrap();
        let bytes = artifact.to_bytes().unwrap();
        let program = Program::from_artifact(
            KbcArtifact::from_bytes(&bytes).unwrap(),
            &Default::default(),
            &cancel,
        )
        .unwrap();

        let mut core_only = Runtime::default();
        let error = core_only
            .load_program(&program, Default::default())
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert!(
            error
                .to_string()
                .contains("native declaration is not installed"),
            "{error}"
        );
        assert_eq!(core_only.modules().loaded_count(), 0);

        let mut no_output = portable::installation(None, &cancel)
            .unwrap()
            .runtime(Default::default());
        let error = no_output
            .load_program(&program, Default::default())
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert!(
            error
                .to_string()
                .contains("native declaration is not installed"),
            "{error}"
        );

        let messages = Arc::new(Mutex::new(Vec::new()));
        let sink = messages.clone();
        let output = io::bindings(move |text, suffix| {
            sink.lock().unwrap().push([text, suffix].concat());
            Ok(())
        });
        let mut runtime = portable::installation(Some(output), &cancel)
            .unwrap()
            .runtime(Default::default());
        let installed = runtime.load_program(&program, Default::default()).unwrap();
        let owner = runtime.select_program(&installed).unwrap();
        let scope = runtime
            .create_dispatched_task_scope(&owner, Default::default(), Arc::new(|_| Ok(())))
            .unwrap();
        assert!(runtime.ready_tasks(&scope).unwrap().is_empty());
        let result = runtime
            .execute(&installed, ProgramEntry::Main, &[], &Default::default())
            .unwrap();
        assert_eq!(result.return_value.as_i32(), Some(42));
        assert_eq!(
            *messages.lock().unwrap(),
            ["portable hello 😀", "second line\n"]
        );
    }
}
