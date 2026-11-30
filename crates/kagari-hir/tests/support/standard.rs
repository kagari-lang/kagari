//! Standard-library inputs for tests and benches below the compiler boundary.
use kagari_package::library::{include_foundation, with_standard_imports};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_stdlib::source;
use std::sync::Arc;

/// Owns immutable authored documents so repeated captures reuse their file IDs and revisions.
pub(crate) struct StandardSources(Vec<Arc<SourceFile>>);

impl StandardSources {
    pub(crate) fn new() -> Self {
        Self(
            source::modules()
                .into_iter()
                .map(|module| {
                    let identity = module.identity;
                    let name = format!(
                        "stdlib-test:///{}/{}.kgr",
                        identity.package.0,
                        identity.path.join("/")
                    );
                    Arc::new(SourceFile::new_in_module(name, module.text, identity).unwrap())
                })
                .collect(),
        )
    }

    /// Adds the authored documents and selects std in one package projection. The
    /// caller's document IDs, revisions and explicit package bindings are retained.
    pub(crate) fn capture(&self, source: SourceSnapshot) -> SourceSnapshot {
        let importers = source
            .files()
            .map(|file| file.module_identity().package.clone());
        let packages = with_standard_imports(source.packages(), importers).unwrap();
        let cancel = Default::default();
        let source = source
            .include_files(self.0.iter().cloned(), &cancel)
            .unwrap()
            .with_packages(packages);
        include_foundation(source, &cancel).unwrap()
    }
}
