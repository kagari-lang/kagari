//! Resolved-symbol occurrences limited to one physical document.

pub(crate) mod occurrences;

use crate::{ide::highlight::occurrences::Occurrences, snapshot::SnapshotQueries};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::analysis::error::AnalysisError;
use kagari_source::identity::FileId;
use std::collections::BTreeMap;

/// How the selected symbol participates at a source site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OccurrenceKind {
    /// A declaration, type reference or other non-value site.
    Text,
    /// A use of a value, including a receiver read along an assignment path.
    Read,
    /// The destination of an assignment or explicit field initialization.
    Write,
}

/// One exact token range in the requested physical source revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentOccurrence {
    /// UTF-8 byte range, excluding surrounding trivia.
    pub span: Span,
    /// Role of the selected identity at this range.
    pub kind: OccurrenceKind,
}

impl SnapshotQueries<'_> {
    /// Find occurrences of the symbol selected at a physical UTF-8 byte offset.
    ///
    /// Returns `None` for an unresolved or ambiguous site. Only logical modules
    /// of this physical document are searched, including inline modules.
    pub fn document_highlights(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<DocumentOccurrence>>, AnalysisError> {
        cancel.check()?;
        let Some(source) = self.analysis.physical_sources().file(file) else {
            return Ok(None);
        };
        let Some(active) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let sites = Occurrences::build(self.analysis, active, source, cancel)?;
        let Some(symbol) = sites.symbol_at(offset, cancel)? else {
            return Ok(None);
        };
        let mut ranges = BTreeMap::new();
        sites.collect(symbol, &mut ranges, cancel)?;
        if !symbol.is_binding() {
            for module in self.analysis.modules() {
                cancel.check()?;
                let origin = module.source();
                if origin.origin_id() == file && origin.id() != active.source().id() {
                    Occurrences::build(self.analysis, module, source, cancel)?.collect(
                        symbol,
                        &mut ranges,
                        cancel,
                    )?;
                }
            }
        }
        let mut occurrences = Vec::with_capacity(ranges.len());
        for ((start, end), kind) in ranges {
            cancel.check()?;
            occurrences.push(DocumentOccurrence {
                span: Span::new(start, end),
                kind,
            });
        }
        cancel.check()?;
        Ok(Some(occurrences))
    }
}
