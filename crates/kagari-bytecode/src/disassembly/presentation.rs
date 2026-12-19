//! Source-free presentation of retained identities, semantic types and execution facts.

mod escaping;
mod types;
pub(super) mod values;

#[cfg(test)]
mod tests;

use crate::disassembly::presentation::escaping::{name, push_quoted};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::ty::{Ty, binder::BinderOwner};
use std::fmt::Write;

/// Source-free rendering of canonical definition names and semantic types.
pub(crate) struct DisplayContext;

impl DisplayContext {
    /// Escape path components independently and preserve nonzero occurrences.
    pub(crate) fn definition(&self, id: &DefinitionId) -> String {
        let mut output = self.module(id.module());
        for segment in id.segments() {
            output.push_str("::");
            output.push_str(&name(segment.name));
            if segment.occurrence != 0 {
                write!(output, "#{}", segment.occurrence).expect("writing to a String");
            }
        }
        output
    }

    pub(super) fn type_list(&self, types: &[Ty]) -> String {
        types
            .iter()
            .map(|ty| self.ty(ty))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub(super) fn arguments(&self, types: &[Ty]) -> String {
        format!("[{}]", self.type_list(types))
    }

    pub(crate) fn binder_owner(&self, owner: &BinderOwner) -> String {
        match owner {
            BinderOwner::Authored(id) => self.definition(id),
        }
    }

    /// Displays the package and module path, escaping each component.
    pub(crate) fn module(&self, module: &ModuleIdentity) -> String {
        let mut output = name(module.package().as_str());
        for component in module.segments() {
            output.push_str("::");
            output.push_str(&name(component));
        }
        output
    }
}

/// Quotes artifact text as one line while retaining ordinary UTF-8 characters.
///
/// Escapes quotes, backslashes, control characters, Unicode format controls and
/// line/paragraph separators, including bidi controls and terminal escapes.
pub(crate) fn quoted(text: &str) -> String {
    let mut output = String::new();
    push_quoted(&mut output, text);
    output
}
