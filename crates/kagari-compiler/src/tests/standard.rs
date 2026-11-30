use kagari_common::identity::{ModuleIdentity, metadata::DefinitionMetadata};
use kagari_package::library::{include_foundation, with_standard_imports};
use kagari_runtime::host::HostError;
use kagari_source::{
    package::PackageEnvironment, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_stdlib::{io, portable, source};
use kagari_types::declaration::executable::ExecutableModule;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) type ProviderEvidence = DefinitionMetadata<ExecutableModule>;

static STANDARD: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| {
    source::modules()
        .into_iter()
        .map(|module| document(module.identity, module.text))
        .collect()
});

static OUTPUT: LazyLock<Arc<SourceFile>> =
    LazyLock::new(|| document(kagari_stdlib::namespaces::module("std", "io"), io::SOURCE));

fn document(identity: ModuleIdentity, text: &str) -> Arc<SourceFile> {
    let name = format!(
        "stdlib-test:///{}/{}.kgr",
        identity.package.0,
        identity.path.join("/")
    );
    Arc::new(SourceFile::new_in_module(name, text, identity).unwrap())
}

pub(crate) fn capture(source: SourceSnapshot) -> SourceSnapshot {
    let mut scopes = source.packages().scopes().clone();
    for file in STANDARD.iter() {
        scopes
            .entry(file.module_identity().package.clone())
            .or_default();
    }
    let packages = PackageEnvironment::from_projection(scopes).unwrap();
    let importers = source
        .files()
        .map(|file| file.module_identity().package.clone());
    let packages = with_standard_imports(&packages, importers).unwrap();
    let source = source
        .include_files(STANDARD.iter().cloned(), &Default::default())
        .unwrap()
        .with_packages(packages);
    include_foundation(source, &Default::default()).unwrap()
}

pub(super) fn capture_with_io(source: SourceSnapshot) -> SourceSnapshot {
    capture(source)
        .include_files([OUTPUT.clone()], &Default::default())
        .unwrap()
}

pub(super) fn evidence() -> &'static [ProviderEvidence] {
    static EVIDENCE: LazyLock<Arc<[ProviderEvidence]>> = LazyLock::new(|| {
        let output = Mutex::new(String::new());
        let sink = io::bindings(move |context, message, suffix| {
            context
                .read_string(message, |text| {
                    let mut output = output.lock().unwrap();
                    output.push_str(text);
                    output.push_str(suffix);
                })
                .map_err(|error| HostError::new(error.to_string()))
        });
        portable::installation(Some(sink), &Default::default())
            .unwrap()
            .executable_modules()
            .clone()
    });
    &EVIDENCE
}
