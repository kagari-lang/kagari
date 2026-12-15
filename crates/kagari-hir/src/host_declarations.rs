//! Compare generated Host declarations without importing executable provider facts.
//! The SDK emits only closed declarations with explicit qualified type paths.
//! This comparison is conservative for hand edits such as reordering members.

use blake3::{Hash, Hasher};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::{package::PackageEnvironment, source::SourceFile};
use kagari_syntax::{lexer::lex_with_cancellation, token::TokenKind};

const MARKER: &str = "// kagari-host-v1 ";

/// Editor-only evidence for a canonical declaration module. A match does
/// not identify an installation or authorize compilation or execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence(Hash);

impl Evidence {
    /// Read an optional first-line marker from a published document.
    /// Returns an error if its digest is malformed.
    pub fn parse(text: &str) -> Result<Option<Self>, String> {
        text.lines()
            .next()
            .and_then(|line| line.strip_prefix(MARKER))
            .map(|hex| {
                Hash::from_hex(hex)
                    .map(Self)
                    .map_err(|_| "malformed Host declaration digest".to_owned())
            })
            .transpose()
    }

    /// Produce a comment suitable for prefixing the generated document.
    pub fn header(&self) -> String {
        format!("{MARKER}{}\n", self.0)
    }

    /// Capture the owner, declaration tokens and resolved package qualifiers.
    /// For example, changing the target of `items` in `items::Item` changes
    /// the digest even with unchanged text. Comments, formatting and disk
    /// locations are excluded. Returns an error on cancellation.
    pub fn capture(
        source: &SourceFile,
        packages: &PackageEnvironment,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let owner = source.module_identity();
        let mut hasher = Hasher::new_derive_key("kagari generated Host declarations v1");
        field(&mut hasher, owner.package().as_str());
        for segment in owner.segments() {
            field(&mut hasher, segment);
        }
        field(&mut hasher, "");
        let scope = packages.scope(owner.package());
        let text = source.text();
        let tokens = lex_with_cancellation(text, cancel)?;
        let mut significant = tokens.iter().filter(|t| !t.kind.is_trivia()).peekable();
        let mut qualified = false;
        while let Some(token) = significant.next() {
            cancel.check()?;
            let spelling = &text[token.span.start..token.span.end];
            field(&mut hasher, spelling);
            if !qualified
                && token.kind == TokenKind::Ident
                && significant
                    .peek()
                    .is_some_and(|next| next.kind == TokenKind::ColonColon)
            {
                let target = scope
                    .and_then(|s| s.dependency_aliases.get(spelling))
                    .map(|id| id.as_str())
                    .unwrap_or_default();
                field(&mut hasher, target);
            }
            qualified = token.kind == TokenKind::ColonColon;
        }
        Ok(Self(hasher.finalize()))
    }

    /// Check the effective editor document in its current importer scope.
    /// Returns an error on cancellation or a conflicting declaration.
    pub fn validate(
        &self,
        source: &SourceFile,
        packages: &PackageEnvironment,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if *self != Self::capture(source, packages, cancel).map_err(|_| "cancelled")? {
            return Err("module, declarations or imported type owners changed".into());
        }
        Ok(())
    }
}

fn field(hash: &mut Hasher, value: &str) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}
