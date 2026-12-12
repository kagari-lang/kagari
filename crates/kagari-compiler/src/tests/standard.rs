use kagari_base::cancellation::CancellationToken;
use kagari_core_source::add_foundation;
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::compact::Engine;
use kagari_source::source_database::SourceSnapshot;
use kagari_std_source::{add_standard, output_modules};
use kagari_stdlib::portable;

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
    portable::evidence(&Default::default()).unwrap()
}

/// Link products compiled against the bundled Core, Alloc and Std providers.
pub(super) fn engine(cancel: &CancellationToken) -> Engine {
    portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine()
}
