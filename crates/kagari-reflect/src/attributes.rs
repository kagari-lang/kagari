//! Borrowed source attributes for generator-owned policies.
//!
//! Lookups operate on one declaration or member. Reading one argument checks
//! only that key. Consumers can inspect the remaining entries to reject
//! unknown operations, unexpected keys or unsupported forms.

use crate::Module;
use kagari_hir::hir::{
    attribute::{AttributeFact, AttributeForm, AttributeTarget, AttributeValue},
    item::source_map::AttributeSite,
};
use kagari_source::{
    identity::FileSpan,
    literal::{decode_string_literal, numeric_literal_parts, parse_integer_literal},
};
use thiserror::Error;

#[cfg(test)]
mod tests;

/// The outer attributes retained on one selected declaration or member.
#[derive(Debug, Clone, Copy)]
pub struct Attributes<'a> {
    module: Module<'a>,
    target: AttributeTarget,
}

impl<'a> Attributes<'a> {
    pub(crate) fn new(module: Module<'a>, target: AttributeTarget) -> Self {
        Self { module, target }
    }

    /// Declaring module, including an inline module when applicable.
    pub fn module(self) -> Module<'a> {
        self.module
    }

    /// Entire annotated declaration or member in the physical source.
    pub fn owner_span(self) -> FileSpan {
        self.module
            .location(self.module.hir().attribute_target_span(self.target))
    }

    /// Visit every occurrence in source order, including repeated names.
    pub fn iter(self) -> impl Iterator<Item = Attribute<'a>> {
        self.module
            .hir()
            .target_attribute_sites(self.target)
            .map(move |(fact, site)| Attribute {
                module: self.module,
                fact,
                site,
            })
    }

    /// Match an entire path such as `rpc::handler`, ignoring source trivia.
    pub fn named(self, path: &str) -> impl Iterator<Item = Attribute<'a>> {
        self.iter().filter(move |a| a.path() == path)
    }

    /// Select qualified names whose first segment equals `name`.
    pub fn in_namespace(self, name: &str) -> impl Iterator<Item = Attribute<'a>> {
        self.iter().filter(move |a| {
            a.fact
                .qualified_name()
                .is_some_and(|(first, _)| first == name)
        })
    }

    /// Return a unique occurrence or `None`. A duplicate reports both sites.
    pub fn one(self, path: &str) -> Result<Option<Attribute<'a>>, AttributeError> {
        let mut matches = self.named(path);
        let Some(first) = matches.next() else {
            return Ok(None);
        };
        if let Some(second) = matches.next() {
            return Err(AttributeError {
                kind: AttributeErrorKind::DuplicateAttribute(path.into()),
                span: second.span(),
                first: Some(first.span()),
            });
        }
        Ok(Some(first))
    }
}

/// One occurrence in the exact lowering and source revision of its owner.
#[derive(Debug, Clone, Copy)]
pub struct Attribute<'a> {
    module: Module<'a>,
    fact: &'a AttributeFact,
    site: &'a AttributeSite,
}

impl<'a> Attribute<'a> {
    /// Normalized full name, including any `::` segments.
    pub fn path(self) -> &'a str {
        &self.fact.name
    }

    /// Uninterpreted form. A marker, assigned value and empty list stay distinct.
    pub fn form(self) -> &'a AttributeForm {
        &self.fact.form
    }

    /// Physical range of the complete outer attribute.
    pub fn span(self) -> FileSpan {
        self.module.location(self.site.full)
    }

    /// Physical range of the annotated declaration or member.
    pub fn owner_span(self) -> FileSpan {
        Attributes::new(self.module, self.fact.target).owner_span()
    }

    /// Visit all outer entries and their sites. Requires a parenthesized list.
    pub fn arguments(self) -> Result<impl ExactSizeIterator<Item = Argument<'a>>, AttributeError> {
        let AttributeForm::Arguments(entries) = self.form() else {
            return Err(self.error(AttributeErrorKind::ExpectedList));
        };
        Ok(entries
            .iter()
            .zip(self.site.arguments.iter())
            .map(move |(entry, &span)| Argument {
                name: entry.name.as_deref(),
                value: &entry.value,
                span: self.module.location(span),
            }))
    }

    /// Decode one named literal. Only absence within a list returns `None`.
    /// A duplicate, incorrect form, wrong type or overflow is an error.
    pub fn get<T: FromLiteral>(self, key: &str) -> Result<Option<T>, AttributeError> {
        let mut matches = self.arguments()?.filter(|arg| arg.name == Some(key));
        let Some(first) = matches.next() else {
            return Ok(None);
        };
        if let Some(second) = matches.next() {
            return Err(AttributeError {
                kind: AttributeErrorKind::DuplicateKey(key.into()),
                span: second.span,
                first: Some(first.span),
            });
        }
        first.read().map(Some)
    }

    /// As [`Self::get`], reporting a missing key at the attribute.
    pub fn require<T: FromLiteral>(self, key: &str) -> Result<T, AttributeError> {
        self.get(key)?
            .ok_or_else(|| self.error(AttributeErrorKind::MissingKey(key.into())))
    }

    /// Decode unnamed entry `index`, counting from zero and skipping named entries.
    /// Missing positions and list or literal mismatches are errors.
    pub fn positional<T: FromLiteral>(self, index: usize) -> Result<T, AttributeError> {
        self.arguments()?
            .filter(|arg| arg.name.is_none())
            .nth(index)
            .ok_or_else(|| self.error(AttributeErrorKind::MissingPosition(index)))?
            .read()
    }

    fn error(self, kind: AttributeErrorKind) -> AttributeError {
        AttributeError {
            kind,
            span: self.span(),
            first: None,
        }
    }
}

/// A named or positional entry. Nested lists share the outer source range.
#[derive(Debug, Clone, Copy)]
pub struct Argument<'a> {
    pub name: Option<&'a str>,
    pub value: &'a AttributeValue,
    pub span: FileSpan,
}

impl Argument<'_> {
    /// Decode a literal or report its expected type at this entry.
    pub fn read<T: FromLiteral>(self) -> Result<T, AttributeError> {
        if let AttributeValue::Literal(text) = self.value
            && let Some(value) = T::from_literal(text)
        {
            return Ok(value);
        }
        Err(AttributeError {
            kind: AttributeErrorKind::ExpectedLiteral(T::EXPECTED),
            span: self.span,
            first: None,
        })
    }
}

/// Decode a Kagari literal token, including delimiters and any type suffix.
/// A path or a list never enters this conversion.
pub trait FromLiteral: Sized {
    /// Expected source type for diagnostics.
    const EXPECTED: &'static str;

    /// Reject invalid or unrepresentable values by returning `None`.
    fn from_literal(text: &str) -> Option<Self>;
}

impl FromLiteral for bool {
    const EXPECTED: &'static str = "bool";

    fn from_literal(text: &str) -> Option<Self> {
        text.parse().ok()
    }
}

impl FromLiteral for String {
    const EXPECTED: &'static str = "String";

    fn from_literal(text: &str) -> Option<Self> {
        decode_string_literal(text).ok()
    }
}

fn integer<T: TryFrom<u64>>(text: &str, expected: &str) -> Option<T> {
    if numeric_literal_parts(text)
        .1
        .is_some_and(|suffix| suffix != expected)
    {
        return None;
    }
    T::try_from(parse_integer_literal(text).ok()?).ok()
}

macro_rules! integer_literals {
    ($($ty:ty),+) => {$(
        impl FromLiteral for $ty {
            const EXPECTED: &'static str = stringify!($ty);

            fn from_literal(text: &str) -> Option<Self> {
                integer(text, Self::EXPECTED)
            }
        }
    )+};
}

integer_literals!(i8, i16, i32, i64, u8, u16, u32, u64);

/// A policy read failure with a primary site and any prior occurrence.
#[derive(Debug, Error)]
#[error("{kind}")]
pub struct AttributeError {
    pub kind: AttributeErrorKind,
    pub span: FileSpan,
    pub first: Option<FileSpan>,
}

/// Why an occurrence or an argument did not satisfy a requested read.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AttributeErrorKind {
    #[error("duplicate attribute `{0}`")]
    DuplicateAttribute(String),
    #[error("expected an attribute argument list")]
    ExpectedList,
    #[error("duplicate argument `{0}`")]
    DuplicateKey(String),
    #[error("missing argument `{0}`")]
    MissingKey(String),
    #[error("missing positional argument at index {0}")]
    MissingPosition(usize),
    #[error("expected a literal representable as `{0}`")]
    ExpectedLiteral(&'static str),
}
