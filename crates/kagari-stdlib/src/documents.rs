//! Authored documents matching one installation. Feature unification can make
//! more documents available than a particular client has chosen.
use crate::selection::{Selection, StdModule};
use kagari_base::identity::ModuleIdentity;
use kagari_source::{library_source::LibrarySource, source::SourceFile};
use kagari_std_source::{LIBRARY, output_modules, packaged_modules, prelude};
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
    if selection.is_empty() {
        return Vec::new();
    }
    let enabled = |name| selection.iter().any(|group| group.name() == name);
    available()
        .filter_map(|file| {
            let owner = file.module_identity();
            let name = owner.segment(0)?;
            match name {
                name if StdModule::is_group(name) => enabled(name).then(|| Arc::clone(file)),
                "prelude" => {
                    let text = prelude(enabled("collections"), enabled("math"));
                    if file.text() == text {
                        return Some(Arc::clone(file));
                    }
                    let document = SourceFile::new_in_module(file.name(), text, owner.clone())
                        .expect("valid authored Std prelude");
                    Some(Arc::new(document))
                }
                _ => Some(Arc::clone(file)),
            }
        })
        .collect()
}
