//! Regenerate bundled provider images; pass `--check` to compare without writing.
//! With only the `source` feature, check or regenerate the core image alone.
use kagari::engine::bundled_image::{CoreImageSource, compile_core};
#[cfg(feature = "stdlib")]
use kagari::engine::{
    KagariEngine,
    source::{ArtifactOptions, NativeInputExport},
};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity},
};
use kagari_contract::declarations::executable::ExecutableModule;
#[cfg(feature = "stdlib")]
use kagari_core_source::packaged_modules;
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
use std::{collections::BTreeMap, env, fmt::Write as _, fs, path::Path};
#[cfg(feature = "stdlib")]
use std::{
    collections::BTreeSet,
    io::{self, Write as _},
};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let check = args.iter().any(|arg| arg == "--check");

    assert!(
        args.iter()
            .all(|arg| matches!(arg.as_str(), "--check" | "--core-only")),
        "usage: generate_standard_image [--check] [--core-only]"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cancel = CancellationToken::default();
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
    if !args.iter().any(|arg| arg == "--core-only") {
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
    script_io::bindings(|cx, message, suffix| {
        let mut stdout = io::stdout().lock();
        cx.read_string(message, |text| {
            stdout.write_all(text.as_bytes())?;
            stdout.write_all(suffix.as_bytes())?;
            stdout.flush()
        })
        .map_err(|error| HostError::new(error.to_string()))?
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
        .compile_to_artifact(
            root.clone(),
            ArtifactOptions {
                native_input: NativeInputExport::BytecodeOnly,
                ..Default::default()
            },
        )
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
    assert!(artifact.source.is_none() && artifact.portable_mir.is_none());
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
    use super::{
        ArtifactOptions, CancellationToken, NativeInputExport, SourceFile, authored_engine,
    };
    use kagari_bytecode::artifact::KbcArtifact;
    use kagari_runtime::{
        Runtime, error::RuntimeErrorKind, host::HostError, module::entry::ProgramEntry,
        program::Program,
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
            .compile_to_artifact(
                source,
                ArtifactOptions {
                    native_input: NativeInputExport::BytecodeOnly,
                    ..Default::default()
                },
            )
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
        let output = io::bindings(move |cx, message, suffix| {
            let line = cx
                .read_string(message, |text| [text, suffix].concat())
                .map_err(|error| HostError::new(error.to_string()))?;
            sink.lock().unwrap().push(line);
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
