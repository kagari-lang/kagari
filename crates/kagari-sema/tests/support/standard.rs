//! Standard-library inputs for tests and benches below the compiler boundary.
use kagari_core_source::add_foundation;
use kagari_source::source_database::SourceSnapshot;
use kagari_std_source::add_standard;

/// Captures authored standard-library inputs reusing stable process-local document identities.
pub(crate) struct StandardSources;

impl StandardSources {
    pub(crate) fn new() -> Self {
        Self
    }

    /// Adds the authored documents and selects std in one package projection. The
    /// caller's document IDs, revisions and explicit package bindings are retained.
    pub(crate) fn capture(&self, source: SourceSnapshot) -> SourceSnapshot {
        let recipients = source.package_ids();
        let mut assembly = source.assembly();
        add_foundation(&mut assembly);
        add_standard(&mut assembly, &recipients);
        assembly.finish(&Default::default()).unwrap()
    }
}
