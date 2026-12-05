//! Source binding categories, independent of canonical definition identity.

use kagari_common::identity::DefinitionKind;

/// Independent lookup and conflict domains for source declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NameNamespace {
    Type,
    Value,
}

impl NameNamespace {
    pub const ALL: [Self; 2] = [Self::Type, Self::Value];

    /// Classify named definitions that can bind a module-level name.
    pub fn of_definition(kind: DefinitionKind) -> Option<Self> {
        match kind {
            DefinitionKind::Struct
            | DefinitionKind::Enum
            | DefinitionKind::Trait
            | DefinitionKind::NativeType
            | DefinitionKind::HostType => Some(Self::Type),
            DefinitionKind::Function
            | DefinitionKind::Const
            | DefinitionKind::Static
            | DefinitionKind::Variant => Some(Self::Value),
            _ => None,
        }
    }
}
