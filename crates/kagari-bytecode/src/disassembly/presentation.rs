//! Source-free presentation of retained identities, semantic types and execution facts.

mod escaping;
mod types;
pub(super) mod values;

#[cfg(test)]
mod tests;

use crate::disassembly::presentation::escaping::{name, push_quoted};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::exec_types::{
    ConcreteFunctionIdentity, GeneratedEntry,
    bridges::{InterfaceTableKey, ProtocolHelper},
};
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

    pub(super) fn table_key(&self, key: &InterfaceTableKey) -> String {
        match key {
            InterfaceTableKey::Authored(id) => self.definition(id),
            InterfaceTableKey::Intrinsic(key) => format!(
                "{}::intrinsic_table<{}, {}>",
                self.module(&key.module),
                self.ty(&key.receiver),
                self.ty(&Ty::interface(key.interface.clone()))
            ),
        }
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

    /// Displays the receiving module and authored name without implying a declaration here.
    pub(super) fn relocated_local(&self, identity: &ConcreteFunctionIdentity) -> Option<String> {
        let authored = identity.relocated_local()?;
        Some(format!(
            "{}::relocated_local<{}>",
            self.module(identity.module()),
            self.definition(authored)
        ))
    }

    /// Displays the structural placement of a terminal bridge body.
    pub(super) fn protocol_helper(&self, identity: &ConcreteFunctionIdentity) -> Option<String> {
        let helper = match identity.generated.as_deref()? {
            GeneratedEntry::BridgeWrapper(key) => {
                return Some(format!(
                    "{}::wrapper<{}>",
                    self.table_key(&key.table),
                    self.definition(&key.member)
                ));
            }
            GeneratedEntry::ProtocolHelper(helper) => helper,
            _ => return None,
        };
        let module = self.module(identity.module());
        Some(match helper {
            ProtocolHelper::Closed {
                protocol,
                receiver,
                interface,
            } => {
                let receiver = self.ty(receiver);
                match interface {
                    Some(interface) => format!(
                        "{module}::protocol_helper<{receiver}, {}>",
                        self.ty(&Ty::interface(interface.clone()))
                    ),
                    None => format!("{module}::protocol_helper<{receiver}, {}>", protocol.name()),
                }
            }
        })
    }

    /// Displays the declaration that owns the binder.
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
