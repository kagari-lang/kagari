use kagari_core_source::add_foundation;
use kagari_exec::declarations::executable::ExecutableModule;

use kagari_source::source_database::SourceSnapshot;
use kagari_std_source::{add_standard, output_modules};
use kagari_stdlib::{io, portable};
use std::sync::{Arc, LazyLock, Mutex};

pub(super) type ProviderEvidence = ExecutableModule;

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

pub(crate) fn evidence() -> &'static [ProviderEvidence] {
    static EVIDENCE: LazyLock<Arc<[ProviderEvidence]>> = LazyLock::new(|| {
        let output = Mutex::new(String::new());
        let sink = io::bindings(move |text, suffix| {
            let mut output = output.lock().unwrap();
            output.push_str(text);
            output.push_str(suffix);
            Ok(())
        });
        portable::installation(Some(sink), &Default::default())
            .unwrap()
            .executable_modules()
            .clone()
    });
    &EVIDENCE
}
