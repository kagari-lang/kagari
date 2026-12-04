//! Source-free presentation of retained identities, semantic types and execution facts.

mod escaping;
mod types;

#[cfg(test)]
mod tests;

use crate::disassembly::presentation::escaping::{name, push_quoted};
use kagari_abi::representation::ValueType;
use kagari_common::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_contract::{
    effects::EffectSet,
    types::{
        ConcreteFunctionIdentity, GeneratedEntry,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
};
use kagari_types::ty::{
    Ty,
    binder::{BinderOwner, TupleBinderRole, TupleProtocol},
};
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
                self.ty(&Ty::Trait(key.interface.clone()))
            ),
            InterfaceTableKey::SharedTuple {
                module,
                protocol,
                arity,
            } => format!(
                "{}::tuple_table<{protocol:?}, {arity}>",
                self.module(module)
            ),
        }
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
            ProtocolHelper::SharedTuple { protocol, arity } => {
                format!("{module}::tuple_helper<{protocol:?}, {arity}>")
            }
            ProtocolHelper::Closed {
                protocol,
                receiver,
                interface,
            } => {
                let receiver = self.ty(receiver);
                match interface {
                    Some(interface) => format!(
                        "{module}::protocol_helper<{receiver}, {}>",
                        self.ty(&Ty::Trait(interface.clone()))
                    ),
                    None => format!("{module}::protocol_helper<{receiver}, {}>", protocol.name()),
                }
            }
        })
    }

    /// Displays an authored declaration or a generated tuple template's binder.
    pub(crate) fn binder_owner(&self, owner: &BinderOwner) -> String {
        match owner {
            BinderOwner::Authored(id) => self.definition(id),
            BinderOwner::Tuple(tuple) => {
                let protocol = match tuple.protocol {
                    TupleProtocol::PartialEq => "PartialEq",
                    TupleProtocol::Eq => "Eq",
                    TupleProtocol::Hash => "Hash",
                };
                let role = match &tuple.role {
                    TupleBinderRole::Helper => "helper".to_owned(),
                    TupleBinderRole::Table => "table".to_owned(),
                    TupleBinderRole::Wrapper(member) => {
                        format!("wrapper<{}>", self.definition(member))
                    }
                };
                format!(
                    "tuple_binder<{}, {protocol}, {}, {role}>",
                    self.module(&tuple.module),
                    tuple.arity
                )
            }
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

    /// Displays a diagnostic function name, escaping it as one component.
    pub(super) fn generated_function(&self, module: &ModuleIdentity, function: &str) -> String {
        let mut output = self.module(module);
        output.push_str("::");
        output.push_str(&name(function));
        output
    }
}

/// Names the stored physical representation, not an inferred semantic type.
pub(crate) fn physical(ty: ValueType) -> &'static str {
    match ty {
        ValueType::Never => "never",
        ValueType::Unit => "unit",
        ValueType::Bool => "bool",
        ValueType::I32 => "i32",
        ValueType::I64 => "i64",
        ValueType::U64 => "u64",
        ValueType::F32 => "f32",
        ValueType::F64 => "f64",
        ValueType::Str => "str",
        ValueType::HeapObject => "heap_object",
        ValueType::HostHandle => "host_handle",
        ValueType::Generic => "generic",
        ValueType::Char => "char",
    }
}

/// Lists set recorded effects in declaration-field order, or `[]` when none are set.
///
/// These are stored summary bits, not recomputed transitive effects. An absent
/// bit, including an entirely empty summary, does not establish purity.
pub(crate) fn effects(effects: EffectSet) -> String {
    let EffectSet {
        reads_local,
        writes_local,
        reads_module,
        writes_module,
        reads_aggregate,
        writes_aggregate,
        reads_path,
        writes_path,
        allocates,
        calls,
        touches_runtime,
        may_trap,
        may_suspend,
    } = effects;
    let fields = [
        ("reads_local", reads_local),
        ("writes_local", writes_local),
        ("reads_module", reads_module),
        ("writes_module", writes_module),
        ("reads_aggregate", reads_aggregate),
        ("writes_aggregate", writes_aggregate),
        ("reads_path", reads_path),
        ("writes_path", writes_path),
        ("allocates", allocates),
        ("calls", calls),
        ("touches_runtime", touches_runtime),
        ("may_trap", may_trap),
        ("may_suspend", may_suspend),
    ];
    let mut output = String::from("[");
    for (name, set) in fields {
        if set {
            if output.len() > 1 {
                output.push_str(", ");
            }
            output.push_str(name);
        }
    }
    output.push(']');
    output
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
