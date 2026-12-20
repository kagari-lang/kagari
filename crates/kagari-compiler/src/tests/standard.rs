use kagari_base::cancellation::CancellationToken;
use kagari_core_source::add_foundation;
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::compact::Engine;
use kagari_source::source_database::SourceSnapshot;
use kagari_std_source::{add_standard_defaults, profile::Profile};
use kagari_stdlib::{
    portable,
    selection::{Selection, StdModule},
};

pub(super) type ProviderEvidence = ExecutableModule;

pub(crate) fn capture(source: SourceSnapshot) -> SourceSnapshot {
    capture_selected(
        source,
        Selection::standard()
            .iter()
            .filter(|group| *group != StdModule::Io),
    )
}

pub(super) fn capture_with_io(source: SourceSnapshot) -> SourceSnapshot {
    capture_selected(source, Selection::standard().iter())
}

fn capture_selected(
    source: SourceSnapshot,
    groups: impl Iterator<Item = StdModule>,
) -> SourceSnapshot {
    // Cargo can unify extra tooling documents into this build. Only use the
    // groups installed by these fixtures, regardless of the other targets.
    let profile = Profile::from_names(groups.map(StdModule::name)).unwrap();
    let recipients = source.package_ids();
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    assembly.add_files(profile.documents());
    add_standard_defaults(&mut assembly, &recipients);
    assembly.finish(&Default::default()).unwrap()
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
