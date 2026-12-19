//! Compiler source anchors. Compact diagnostics project only the ordered
//! documents and final word locations, without declaration provenance.

pub mod manifest;
mod references;

#[cfg(test)]
mod tests;

use blake3::{Hasher, hash};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
    span::Span,
};

/// Aggregate source text/metadata budget, checked before diagnostic projection.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;

/// Whether a complete declaration has a script body or only a declared origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthoredKind {
    Function,
    AsyncFunction,
    Native,
    Required,
    Constant,
    StaticInitializer,
    Declaration,
}

/// Complete authored declaration extent in one physical document.
///
/// For an inline `mod m { fn f() {} }`, `range` uses offsets in the containing
/// document, while `declaration` belongs to module `m`. Named locals have their
/// own records; a generated closure points to its enclosing authored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoredDeclaration {
    pub declaration: DefinitionId,
    pub kind: AuthoredKind,
    pub document: u32,
    pub range: Span,
    /// Exact complete-definition bytes, independent of movement within the document.
    pub fingerprint: [u8; 32],
}

/// Unkeyed BLAKE3 of exact UTF-8 bytes, including line endings.
pub fn text_fingerprint(text: &str) -> [u8; 32] {
    hash(text.as_bytes()).into()
}

/// The same content fingerprint with cooperative cancellation during large documents.
pub fn checked_text_fingerprint(
    text: &str,
    cancel: &CancellationToken,
) -> Result<[u8; 32], DefinitionReferenceError> {
    check_cancel(cancel)?;
    let mut hash = Hasher::new();
    for chunk in text.as_bytes().chunks(16 * 1024) {
        check_cancel(cancel)?;
        hash.update(chunk);
    }
    Ok(hash.finalize().into())
}
