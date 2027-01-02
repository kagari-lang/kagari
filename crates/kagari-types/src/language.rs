//! Portable identities of language protocols. Complete declarations live in the shared catalog.
//! Recognition uses nominal identity; an application trait with the same name
//! never acquires syntax or implicit-value semantics.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

pub mod adapter;
pub mod binding;
pub mod comparison;
pub mod constructors;
pub mod conversion;
mod iteration;
pub mod operation;
pub mod requirements;
pub mod role;
pub mod schema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    Iterator,
    Iterable,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Neg,
    Not,
    Index,
    Fn,
    Debug,
    Display,
    /// Infallible conversion with identity and lossless scalar implementations.
    From,
    Try,
    FromResidual,
    CollectionLiteral,
    FromElements,
    FromEntries,
    FromRepeat,
    IndexSet,
}

impl Protocol {
    /// Canonical owning module, independent of the supplying catalog.
    pub fn module(self) -> ModuleIdentity {
        ModuleIdentity::new("kagari-core", [self.module_segment()])
            .expect("fixed protocol module path")
    }

    fn module_segment(self) -> &'static str {
        match self {
            Protocol::Iterator | Protocol::Iterable => "iter",
            Protocol::PartialEq | Protocol::Eq | Protocol::PartialOrd | Protocol::Ord => "cmp",
            Protocol::Hash => "hash",
            Protocol::Debug | Protocol::Display => "fmt",
            Protocol::From => "convert",
            _ => "ops",
        }
    }

    /// Construct the reserved declaration identity; this is not evidence of admission.
    pub fn definition(self) -> DefinitionId {
        DefinitionId::root(self.module())
            .and_then(|root| root.child(DefinitionKind::Trait, self.name(), 0))
            .expect("fixed protocol declaration identity")
    }

    pub const ALL: [Self; 31] = [
        Self::Iterator,
        Self::Iterable,
        Self::PartialEq,
        Self::Eq,
        Self::Hash,
        Self::PartialOrd,
        Self::Ord,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Rem,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
        Self::Shl,
        Self::Shr,
        Self::Neg,
        Self::Not,
        Self::Index,
        Self::Fn,
        Self::Debug,
        Self::Display,
        Self::From,
        Self::Try,
        Self::FromResidual,
        Self::CollectionLiteral,
        Self::FromElements,
        Self::FromEntries,
        Self::FromRepeat,
        Self::IndexSet,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Iterator => "Iterator",
            Self::Iterable => "Iterable",
            Self::PartialEq => "PartialEq",
            Self::Eq => "Eq",
            Self::Hash => "Hash",
            Self::PartialOrd => "PartialOrd",
            Self::Ord => "Ord",
            Self::Add => "Add",
            Self::Sub => "Sub",
            Self::Mul => "Mul",
            Self::Div => "Div",
            Self::Rem => "Rem",
            Self::BitAnd => "BitAnd",
            Self::BitOr => "BitOr",
            Self::BitXor => "BitXor",
            Self::Shl => "Shl",
            Self::Shr => "Shr",
            Self::Neg => "Neg",
            Self::Not => "Not",
            Self::Index => "Index",
            Self::Fn => "Fn",
            Self::Debug => "Debug",
            Self::Display => "Display",
            Self::From => "From",
            Self::Try => "Try",
            Self::FromResidual => "FromResidual",
            Self::CollectionLiteral => "CollectionLiteral",
            Self::FromElements => "FromElements",
            Self::FromEntries => "FromEntries",
            Self::FromRepeat => "FromRepeat",
            Self::IndexSet => "IndexSet",
        }
    }

    /// Recognize an exact reserved identity, independently of declaration admission.
    pub fn from_definition(id: &DefinitionId) -> Option<Self> {
        if id.depth() != 1 || id.kind() != Some(DefinitionKind::Trait) || id.occurrence() != Some(0)
        {
            return None;
        }
        Self::ALL.into_iter().find(|role| {
            id.name() == Some(role.name())
                && id.module().package() == "kagari-core"
                && id.module().path_eq(&[role.module_segment()])
        })
    }

    pub fn iteration(self) -> bool {
        matches!(self, Self::Iterator | Self::Iterable)
    }

    /// Selector and optional argument name of the reserved operator declaration.
    fn operator_method(self) -> Option<(&'static str, Option<&'static str>)> {
        Some(match self {
            Self::Add => ("add", Some("rhs")),
            Self::Sub => ("sub", Some("rhs")),
            Self::Mul => ("mul", Some("rhs")),
            Self::Div => ("div", Some("divisor")),
            Self::Rem => ("rem", Some("divisor")),
            Self::BitAnd => ("bitand", Some("rhs")),
            Self::BitOr => ("bitor", Some("rhs")),
            Self::BitXor => ("bitxor", Some("rhs")),
            Self::Shl => ("shl", Some("count")),
            Self::Shr => ("shr", Some("count")),
            Self::Neg => ("neg", None),
            Self::Not => ("not", None),
            Self::Index => ("index", Some("key")),
            Self::Fn => ("call", Some("args")),
            _ => return None,
        })
    }

    pub fn binary_operator(self) -> bool {
        !matches!(self, Self::Index | Self::Fn)
            && self.operator_method().is_some_and(|(_, arg)| arg.is_some())
    }

    pub fn operator(self) -> bool {
        self.operator_method().is_some()
    }

    pub fn source_operation(self) -> bool {
        self.iteration()
            || self.operator()
            || matches!(
                self,
                Self::From
                    | Self::Try
                    | Self::FromResidual
                    | Self::CollectionLiteral
                    | Self::FromElements
                    | Self::FromEntries
                    | Self::FromRepeat
                    | Self::IndexSet
                    | Self::Debug
                    | Self::Display
                    | Self::Hash
            )
    }

    pub fn host_implementable(self) -> bool {
        matches!(self, Self::From | Self::Debug | Self::Display)
    }

    /// Roles defined by the public comparison module (not hash or arithmetic).
    pub fn comparison(self) -> bool {
        matches!(
            self,
            Self::PartialEq | Self::Eq | Self::PartialOrd | Self::Ord
        )
    }

    /// Protocols supplied by builtin scalars, conditional tuple/core-enum
    /// composition, and explicit or derived implementations.
    pub fn structural_protocol(self) -> bool {
        matches!(self, Self::PartialEq | Self::Eq | Self::Hash | Self::Debug)
    }
}

/// Only canonical reserved-role owners can provide language foundation source.
pub fn is_language_module(module: &ModuleIdentity) -> bool {
    module.package() == "kagari-core"
        && Protocol::ALL
            .into_iter()
            .any(|kind| module.path_eq(&[kind.module_segment()]))
}

#[cfg(test)]
mod identity_tests;
