//! Authored documents matching one installation. Feature unification can make
//! more documents available than a particular client has chosen.
use crate::selection::{Selection, StdModule};
use kagari_base::identity::ModuleIdentity;
use kagari_source::{library_source::LibrarySource, source::SourceFile};
use kagari_std_source::{LIBRARY, output_modules, packaged_modules, profile::Profile};
use std::sync::Arc;

/// Provides the standard alias and prelude identity.
pub fn library() -> &'static LibrarySource {
    &LIBRARY
}

fn available() -> impl Iterator<Item = &'static Arc<SourceFile>> {
    packaged_modules().iter().chain(output_modules())
}

/// Exact authored owner cohort of this group, excluding dependencies.
pub fn owners(group: StdModule) -> impl Iterator<Item = &'static ModuleIdentity> {
    members(group).map(|file| file.module_identity())
}

/// Inputs for an offline bootstrap without client aliases or a prelude.
pub fn members(group: StdModule) -> impl Iterator<Item = &'static Arc<SourceFile>> {
    available().filter(move |file| group.owns(file.module_identity()))
}

/// Common re-exports, selected groups and only their prelude imports.
pub fn selected(selection: Selection) -> Vec<Arc<SourceFile>> {
    Profile::from_names(selection.iter().map(StdModule::name))
        .expect("selected Std groups have authored source")
        .documents()
        .collect()
}
