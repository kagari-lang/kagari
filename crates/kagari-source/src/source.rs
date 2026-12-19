use crate::{
    identity::{FileId, FileSpan, Revision},
    line_index::{LineIndex, Position, PositionEncoding},
};
use kagari_base::{
    identity::{ModuleIdentity, ModuleIdentityError},
    span::Span,
};
use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use thiserror::Error;

/// Maximum representable physical source length. Syntax stores 32-bit byte and
/// token positions; one extra token represents the end of the document.
/// A source buffer must also fit a single allocation on the current host.
pub const MAX_SOURCE_DOCUMENT_BYTES: usize = if usize::BITS > 32 {
    u32::MAX as usize - 1
} else {
    isize::MAX as usize
};

#[derive(Debug, Clone)]
struct CopiedSource {
    local: Span,
    original: Span,
    source: Arc<SourceFile>,
}

#[derive(Debug)]
struct SourceContent {
    text: String,
    lines: LineIndex,
}

/// One edit to a buffer, in the coordinates after any preceding edits.
pub enum Utf16Edit {
    Full(String),
    Range {
        range: Range<Position>,
        text: String,
    },
}

/// A batch contains an invalid UTF-16 text edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Utf16EditError {
    #[error("text edit range is reversed")]
    ReversedRange,
    #[error("invalid UTF-16 text edit position at line {line}, character {character}")]
    InvalidPosition { line: usize, character: usize },
}

/// The logical part of the physical text represented by a [`SourceFile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceExtent {
    /// The entire source; its logical and physical file IDs are the same.
    Whole,
    /// An inline module body in the physical source's original byte coordinates.
    Inline {
        /// File containing the physical text, even for nested inline modules.
        origin: FileId,
        /// Module content range, excluding its enclosing braces.
        range: Span,
    },
}

/// A copied fragment could not be recorded as source provenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SourceCopyError {
    #[error("invalid copy range")]
    InvalidLocalRange,
    #[error("source copy must be exact, disjoint and directly authored")]
    OriginalTextMismatch,
    #[error("source copy must be exact, disjoint and directly authored")]
    OverlappingLocalRange,
    #[error("source copy must be exact, disjoint and directly authored")]
    NotDirectlyAuthored,
}

#[derive(Debug)]
pub struct SourceFile {
    id: FileId,
    extent: SourceExtent,
    revision: Revision,
    module: ModuleIdentity,
    name: String,
    content: Arc<SourceContent>,
    copies: Vec<CopiedSource>,
    projections: OnceLock<Mutex<BTreeMap<ModuleIdentity, Weak<SourceFile>>>>,
}

impl Clone for SourceFile {
    fn clone(&self) -> Self {
        Self {
            copies: self.copies.clone(),
            ..self.clone_without_copies()
        }
    }
}

impl SourceFile {
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        let name = name.into();
        let module = ModuleIdentity::single_file(name.clone());
        Self::whole(
            name,
            text.into(),
            module,
            FileId::fresh(),
            Revision::default(),
        )
    }

    /// Creates a whole document with a fresh file identity and an explicit logical owner.
    /// The name is a display origin, not a lookup key; it is retained as supplied.
    ///
    /// # Errors
    ///
    /// Returns [`ModuleIdentityError`] if `module` is not a valid source owner.
    pub fn new_in_module(
        name: impl Into<String>,
        text: impl Into<String>,
        module: ModuleIdentity,
    ) -> Result<Self, ModuleIdentityError> {
        module.validate_source()?;
        Ok(Self::whole(
            name.into(),
            text.into(),
            module,
            FileId::fresh(),
            Revision::default(),
        ))
    }

    pub(crate) fn whole(
        name: String,
        text: String,
        module: ModuleIdentity,
        id: FileId,
        revision: Revision,
    ) -> Self {
        Self {
            id,
            extent: SourceExtent::Whole,
            revision,
            module,
            name,
            content: Arc::new(SourceContent {
                lines: LineIndex::new(&text),
                text,
            }),
            copies: vec![],
            projections: OnceLock::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn module_identity(&self) -> &ModuleIdentity {
        &self.module
    }

    pub fn text(&self) -> &str {
        &self.content.text
    }

    /// Returns the complete physical source text, including for an inline module.
    /// Reuses the string allocation when no other source snapshot retains it.
    pub fn into_text(self) -> String {
        match Arc::try_unwrap(self.content) {
            Ok(content) => content.text,
            Err(content) => content.text.clone(),
        }
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    /// The whole source or the inline module body selected within its physical text.
    pub fn extent(&self) -> SourceExtent {
        self.extent
    }

    /// The physical source containing this file's text ranges. Generated inline
    /// module sources preserve byte offsets and line endings from their origin.
    pub fn origin_id(&self) -> FileId {
        match self.extent {
            SourceExtent::Whole => self.id,
            SourceExtent::Inline { origin, .. } => origin,
        }
    }

    /// Creates a logical child sharing immutable physical text and line indexing.
    /// Byte ranges retain physical coordinates; no source text is rewritten or parsed.
    /// A supplied range is checked against the syntax when preparing analysis input.
    /// Returns an error if the child path exceeds the byte representation limit;
    /// source segment-count validation remains the responsibility of analysis.
    pub fn inline_module(
        parent: &Self,
        name: &str,
        id: FileId,
        range: Span,
    ) -> Result<Self, ModuleIdentityError> {
        let module = parent.module.child(name)?;
        Ok(Self {
            id,
            extent: SourceExtent::Inline {
                origin: parent.origin_id(),
                range,
            },
            revision: parent.revision,
            module,
            name: parent.name.clone(),
            content: parent.content.clone(),
            copies: parent.copies.clone(),
            projections: OnceLock::new(),
        })
    }

    /// The body range for an inline module, in physical byte coordinates.
    pub fn inline_range(&self) -> Option<Span> {
        match self.extent {
            SourceExtent::Whole => None,
            SourceExtent::Inline { range, .. } => Some(range),
        }
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn span(&self, range: Span) -> Option<FileSpan> {
        self.content.text.get(range.start..range.end)?;
        if let Some(copy) = self
            .copies
            .iter()
            .find(|copy| copy.local.start <= range.start && range.end <= copy.local.end)
        {
            return copy.source.span(Span::new(
                copy.original.start + range.start - copy.local.start,
                copy.original.start + range.end - copy.local.start,
            ));
        }
        Some(FileSpan {
            file: self.origin_id(),
            revision: self.revision,
            range,
        })
    }

    /// Record an exact copied fragment, retaining its authoritative source.
    /// Disjoint, byte-identical ranges keep generated analysis and navigation
    /// coordinates separate without accepting a stale or rewritten origin.
    pub fn add_copy(
        &mut self,
        local: Span,
        source: Arc<SourceFile>,
        original: Span,
    ) -> Result<(), SourceCopyError> {
        let text = self
            .content
            .text
            .get(local.start..local.end)
            .ok_or(SourceCopyError::InvalidLocalRange)?;
        if source.content.text.get(original.start..original.end) != Some(text) {
            return Err(SourceCopyError::OriginalTextMismatch);
        }
        if self
            .copies
            .iter()
            .any(|copy| local.start < copy.local.end && copy.local.start < local.end)
        {
            return Err(SourceCopyError::OverlappingLocalRange);
        }
        if source.extent != SourceExtent::Whole || !source.copies.is_empty() {
            return Err(SourceCopyError::NotDirectlyAuthored);
        }
        self.copies.push(CopiedSource {
            local,
            original,
            source,
        });
        self.projections.take();
        Ok(())
    }

    /// Keep the indexed text and its identity after span projection. Analysis
    /// edges to other files are unnecessary once each location has its origin.
    pub(crate) fn clone_without_copies(&self) -> Self {
        Self {
            id: self.id,
            extent: self.extent,
            revision: self.revision,
            module: self.module.clone(),
            name: self.name.clone(),
            content: self.content.clone(),
            copies: Vec::new(),
            projections: OnceLock::new(),
        }
    }

    pub fn copied_sources(&self) -> impl Iterator<Item = &SourceFile> {
        self.copies.iter().map(|copy| copy.source.as_ref())
    }

    /// Translate a navigation location back into this analysis view.
    pub fn local_range(&self, location: FileSpan) -> Option<Span> {
        if location.file == self.origin_id() && location.revision == self.revision {
            return (self.span(location.range)? == location).then_some(location.range);
        }
        self.copies.iter().find_map(|copy| {
            (location.file == copy.source.id
                && location.revision == copy.source.revision
                && copy.original.start <= location.range.start
                && location.range.end <= copy.original.end)
                .then(|| {
                    Span::new(
                        copy.local.start + location.range.start - copy.original.start,
                        copy.local.start + location.range.end - copy.original.start,
                    )
                })
        })
    }

    /// Borrow a zero-based line from this revision without its LF or CRLF terminator.
    /// A final line break leaves an empty last line. Out-of-range lines return `None`.
    pub fn line_text(&self, line: usize) -> Option<&str> {
        self.content.lines.line_text(self.text(), line)
    }

    pub fn position(&self, offset: usize, encoding: PositionEncoding) -> Option<Position> {
        self.content
            .lines
            .position(&self.content.text, offset, encoding)
    }

    pub fn offset(&self, position: Position, encoding: PositionEncoding) -> Option<usize> {
        self.content
            .lines
            .offset(&self.content.text, position, encoding)
    }

    /// Apply an ordered batch to the physical text and return the resulting buffer.
    /// Positions beyond a line's end clamp to that end. Nonexistent lines, reversed
    /// ranges and positions inside a surrogate pair reject the batch. The file's
    /// stored text and identity remain unchanged.
    pub fn apply_utf16_edits(
        &self,
        edits: impl IntoIterator<Item = Utf16Edit>,
    ) -> Result<String, Utf16EditError> {
        let mut staged: Option<String> = None;
        for edit in edits {
            match edit {
                Utf16Edit::Full(text) => staged = Some(text),
                Utf16Edit::Range { range, text } => {
                    let bytes = match staged.as_deref() {
                        Some(current) => utf16_edit_range(&LineIndex::new(current), current, range),
                        None => utf16_edit_range(&self.content.lines, self.text(), range),
                    }?;
                    staged
                        .get_or_insert_with(|| self.text().to_owned())
                        .replace_range(bytes, &text);
                }
            }
        }
        Ok(staged.unwrap_or_else(|| self.text().to_owned()))
    }

    /// Reuse a live binding from this exact allocation. The physical source never
    /// keeps an obsolete context alive, and a copied or edited source starts fresh.
    pub(crate) fn project(self: &Arc<Self>, module: ModuleIdentity) -> Arc<Self> {
        if self.module == module {
            return self.clone();
        }
        let mut projections = self.projections.get_or_init(Mutex::default).lock().unwrap();
        if let Some(projected) = projections.get(&module).and_then(Weak::upgrade) {
            return projected;
        }
        projections.retain(|_, projected| projected.strong_count() != 0);
        let projected = Arc::new(Self {
            module: module.clone(),
            ..self.as_ref().clone()
        });
        projections.insert(module, Arc::downgrade(&projected));
        projected
    }
}

fn utf16_edit_range(
    lines: &LineIndex,
    text: &str,
    range: Range<Position>,
) -> Result<Range<usize>, Utf16EditError> {
    if range.start > range.end {
        return Err(Utf16EditError::ReversedRange);
    }
    let offset = |position: Position| {
        lines
            .offset_utf16_clamped(text, position)
            .ok_or(Utf16EditError::InvalidPosition {
                line: position.line,
                character: position.character,
            })
    };
    Ok(offset(range.start)?..offset(range.end)?)
}

#[cfg(test)]
mod edits_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        diagnostic::{Diagnostic, DiagnosticKind},
        presentation::{Applicability, DiagnosticRecord, DiagnosticReport, Suggestion, TextEdit},
    };

    #[test]
    fn explicitly_owned_source_rejects_an_invalid_module_path() {
        let module = ModuleIdentity::single_file("owner")
            .child("bad/name")
            .unwrap();
        assert!(matches!(
            SourceFile::new_in_module("memory://api", "", module),
            Err(ModuleIdentityError::InvalidSegment(segment)) if segment == "bad/name"
        ));
    }

    #[test]
    fn diagnostic_reports_lease_only_projected_origins_until_the_last_reader_leaves() {
        let authored = Arc::new(SourceFile::new("input.kgr", "π value"));
        let authored_text = Arc::downgrade(&authored.content);
        let mut view = SourceFile::new("generated.kgr", "private value");
        let generated_text = Arc::downgrade(&view.content);
        let local = Span::new(8, 13);
        view.add_copy(local, authored.clone(), Span::new(3, 8))
            .unwrap();
        let diagnostic = Diagnostic::error(DiagnosticKind::UnexpectedToken).with_span(local);
        let mut record = DiagnosticRecord::from_diagnostic(&diagnostic, &view);
        let span = record.span.unwrap();
        let related = SourceFile::new("consumer.kgr", "read(value)");
        let edit_site = related.span(Span::new(5, 10)).unwrap();
        let edit = |span| TextEdit {
            span,
            replacement: "count".into(),
        };
        record.suggestions.push(
            Suggestion::new(
                "rename both occurrences".into(),
                vec![edit(span), edit(edit_site)],
                Applicability::MaybeIncorrect,
            )
            .unwrap(),
        );
        let report = DiagnosticReport::capture(vec![record], |id| {
            view.copied_sources()
                .chain([&related])
                .find(|source| source.id() == id)
        });
        drop((authored, view, related));
        assert!(generated_text.upgrade().is_none());
        let reader = report.clone();
        drop(report);
        assert!(authored_text.upgrade().is_some());
        assert_eq!(reader.source(span).unwrap().name(), "input.kgr");
        assert_eq!(reader.excerpt(span), Some("value"));
        assert_eq!(reader.source(edit_site).unwrap().name(), "consumer.kgr");
        assert_eq!(reader.excerpt(edit_site), Some("value"));
        for (start, end) in [(1, 3), (5, 4), (8, 9)] {
            assert!(
                reader
                    .excerpt(FileSpan {
                        range: Span { start, end },
                        ..span
                    })
                    .is_none()
            );
        }
        assert_eq!(
            reader.excerpt(FileSpan {
                range: Span::new(8, 8),
                ..span
            }),
            Some("")
        );
        assert!(!format!("{reader:?}").contains("π value"));
        drop(reader);
        assert!(authored_text.upgrade().is_none());
    }

    #[test]
    fn exact_copies_preserve_authored_navigation_and_analysis_offsets() {
        let original = Arc::new(SourceFile::new("core.kgr", "// π\ntrait Add {}"));
        let retained = original.as_ref().clone();
        assert!(Arc::ptr_eq(&retained.content, &original.content));
        let mut view = SourceFile::new("native.kgr", "type Native;\ntrait Add {}\nfn next();");
        let local = Span::new(13, 25);
        let authored = Span::new(6, 18);
        view.add_copy(local, original.clone(), authored).unwrap();
        let location = view.span(Span::new(19, 22)).unwrap();
        assert_eq!(location, original.span(Span::new(12, 15)).unwrap());
        assert_eq!(view.local_range(location), Some(Span::new(19, 22)));
        assert_eq!(view.copied_sources().next().unwrap().id(), original.id());
        assert_eq!(
            view.add_copy(local, original.clone(), authored),
            Err(SourceCopyError::OverlappingLocalRange)
        );
        assert_eq!(
            view.add_copy(Span::new(0, 4), original.clone(), Span::new(12, 15)),
            Err(SourceCopyError::OriginalTextMismatch)
        );
        assert_eq!(
            view.add_copy(
                Span::new(0, view.text().len() + 1),
                original.clone(),
                authored
            ),
            Err(SourceCopyError::InvalidLocalRange)
        );
        let inline = Arc::new(
            SourceFile::inline_module(&original, "nested", FileId::fresh(), authored).unwrap(),
        );
        assert!(Arc::ptr_eq(&inline.content, &original.content));
        assert_eq!(inline.span(authored), original.span(authored));
        for encoding in [PositionEncoding::Utf8, PositionEncoding::Utf16] {
            let position = inline.position(authored.start, encoding).unwrap();
            assert_eq!(Some(position), original.position(authored.start, encoding));
            assert_eq!(inline.offset(position, encoding), Some(authored.start));
        }
        let mut other_view = SourceFile::new("other.kgr", view.text());
        assert_eq!(
            other_view.add_copy(local, inline, authored),
            Err(SourceCopyError::NotDirectlyAuthored)
        );
        let mut stale = location;
        stale.revision = Revision(1);
        assert!(view.local_range(stale).is_none());
        assert!(
            view.span(Span::new(0, 4))
                .is_some_and(|span| span.file == view.id())
        );
    }
}
