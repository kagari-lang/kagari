use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_core_source::add_foundation;
use kagari_runtime::host::HostError;
use kagari_source::source_database::SourceSnapshot;
use kagari_std_source::{add_standard, output_modules};
use kagari_stdlib::{io, portable};
use kagari_types::declaration::executable::ExecutableModule;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) type ProviderEvidence = DefinitionMetadata<ExecutableModule>;

pub(crate) fn capture(source: SourceSnapshot) -> SourceSnapshot {
    let recipients = source.package_ids();
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    add_standard(&mut assembly, &recipients);
    assembly.finish(&Default::default()).unwrap()
}

pub(super) fn capture_with_io(source: SourceSnapshot) -> SourceSnapshot {
    capture(source)
        .include_files(output_modules().iter().cloned(), &Default::default())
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
