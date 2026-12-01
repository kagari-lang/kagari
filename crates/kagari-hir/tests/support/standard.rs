//! Standard-library inputs for tests and benches below the compiler boundary.
use kagari_core_source::assemble;
use kagari_source::{
    source::SourceFile,
    source_database::{ImportDefaults, SourceSnapshot},
};
use kagari_std_source::LIBRARY;
use std::sync::Arc;

/// Owns immutable authored documents so repeated captures reuse their file IDs and revisions.
pub(crate) struct StandardSources(Vec<Arc<SourceFile>>);

impl StandardSources {
    pub(crate) fn new() -> Self {
        Self(LIBRARY.documents())
    }

    /// Adds the authored documents and selects std in one package projection. The
    /// caller's document IDs, revisions and explicit package bindings are retained.
    pub(crate) fn capture(&self, source: SourceSnapshot) -> SourceSnapshot {
        let importers = source
            .files()
            .map(|file| file.module_identity().package.clone())
            .collect();
        assemble(
            source,
            self.0.iter().cloned(),
            [ImportDefaults {
                importers: &importers,
                aliases: &LIBRARY.aliases(),
                prelude: LIBRARY.offered_preludes().next().as_ref(),
            }],
            &Default::default(),
        )
        .unwrap()
    }
}
