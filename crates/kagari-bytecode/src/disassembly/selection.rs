//! Exact portable names used for source-free inspection selectors.

use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use std::fmt::Write;

fn module_name(module: &ModuleIdentity) -> String {
    let mut name = module.package().as_str().to_owned();
    for component in module.segments() {
        name.push_str("::");
        name.push_str(component);
    }
    name
}

/// Raw qualified selector, deliberately different from escaped display names.
pub(super) fn definition_name(id: &DefinitionId) -> String {
    let mut name = module_name(id.module());
    for segment in id.segments() {
        name.push_str("::");
        name.push_str(segment.name);
        if segment.occurrence != 0 {
            write!(name, "#{}", segment.occurrence).expect("writing to a String");
        }
    }
    name
}
