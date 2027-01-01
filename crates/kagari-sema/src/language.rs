//! Source-level application of the compiler-owned language contracts.
use kagari_types::language::Protocol;

pub(crate) mod attributes;
pub(crate) mod items;
pub(crate) mod native;
pub mod semantics;
pub(crate) mod types;

/// Compiler-owned source attributes, including controls consumed during lowering.
pub const SOURCE_ATTRIBUTES: &[&str] = &["lang", "derive", "test", "cfg"];

/// Reserved source spellings. Only the optional lint pass interprets their arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintAttribute {
    Allow,
    Warn,
    Deny,
    Expect,
}

impl LintAttribute {
    pub const ALL: [(&'static str, Self); 4] = [
        ("allow", Self::Allow),
        ("warn", Self::Warn),
        ("deny", Self::Deny),
        ("expect", Self::Expect),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find_map(|(key, value)| (name == key).then_some(value))
    }
}

/// Protocol names accepted in a derive list, in canonical implementation order.
pub const DERIVABLE: [Protocol; 4] = [
    Protocol::Debug,
    Protocol::PartialEq,
    Protocol::Eq,
    Protocol::Hash,
];
