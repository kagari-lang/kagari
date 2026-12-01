use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_core_source::assemble;
use kagari_runtime::host::HostError;
use kagari_source::{
    source::SourceFile,
    source_database::{ImportDefaults, SourceSnapshot},
};
use kagari_std_source::{LIBRARY, OUTPUT};
use kagari_stdlib::{io, portable};
use kagari_types::declaration::executable::ExecutableModule;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) type ProviderEvidence = DefinitionMetadata<ExecutableModule>;

static STANDARD: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| LIBRARY.documents());
static IO: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| OUTPUT.documents());

pub(crate) fn capture(source: SourceSnapshot) -> SourceSnapshot {
    let importers = source
        .files()
        .map(|file| file.module_identity().package.clone())
        .collect();
    assemble(
        source,
        STANDARD.iter().cloned(),
        [ImportDefaults {
            importers: &importers,
            aliases: &LIBRARY.aliases(),
            prelude: LIBRARY.offered_preludes().next().as_ref(),
        }],
        &Default::default(),
    )
    .unwrap()
}

pub(super) fn capture_with_io(source: SourceSnapshot) -> SourceSnapshot {
    capture(source)
        .include_files(IO.iter().cloned(), &Default::default())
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
