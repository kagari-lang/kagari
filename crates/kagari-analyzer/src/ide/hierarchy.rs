//! Declaration roots and direct call/type edges over retained semantic views.

mod calls;
#[cfg(test)]
mod tests;
mod types;

use crate::{AnalyzerQueries, lexical_index::LexicalIndex};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::{
    identity::{FileId, FileSpan, Revision},
    source_database::SourceSnapshot,
};
use std::sync::Arc;

/// Selects the kinds of declaration admitted as hierarchy items.
#[derive(Clone, Copy)]
pub enum HierarchyKind {
    Call,
    Type,
}

impl HierarchyKind {
    fn accepts(self, definition: &DefinitionId) -> bool {
        match self {
            Self::Call => matches!(
                definition.kind(),
                Some(DefinitionKind::Function | DefinitionKind::Method)
            ),
            Self::Type => matches!(
                definition.kind(),
                Some(
                    DefinitionKind::Trait
                        | DefinitionKind::Struct
                        | DefinitionKind::Enum
                        | DefinitionKind::NativeType
                        | DefinitionKind::HostType
                )
            ),
        }
    }
}

/// Canonical declaration and its exact physical source extent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HierarchyItem {
    pub definition: DefinitionId,
    pub name: String,
    pub range: FileSpan,
    pub selection: FileSpan,
}

impl HierarchyItem {
    fn key(&self) -> ItemKey {
        (
            self.definition.clone(),
            self.selection.file,
            self.selection.revision,
            self.selection.range.start,
        )
    }
}

type ItemKey = (DefinitionId, FileId, Revision, usize);

/// Selects an unambiguous hierarchy root at a physical cursor. All owners of
/// the physical document must select the same declaration and authored site.
pub fn prepare(
    owners: &[Arc<ProjectView>],
    file: FileId,
    offset: usize,
    kind: HierarchyKind,
    cancel: &CancellationToken,
) -> Result<Option<HierarchyItem>, AnalysisError> {
    let mut agreed = None;
    for view in owners {
        cancel.check()?;
        let queries = view.queries();
        let Some(module) = queries.analysis_at(file, offset) else {
            continue;
        };
        let definition = match kind {
            HierarchyKind::Type => queries.nominal_type_at(file, offset, cancel)?,
            HierarchyKind::Call => match calls::callee_at(module, offset, cancel)? {
                Some(id) => Some(id),
                None => queries
                    .definition_at(file, offset, cancel)?
                    .and_then(|declaration| match declaration.id {
                        DeclarationId::Definition(id) => Some(id),
                        _ => None,
                    }),
            },
        };
        let Some(definition) = definition else {
            return Ok(None);
        };
        let Some(item) = item(view, &definition, kind, cancel)? else {
            return Ok(None);
        };
        if agreed.as_ref().is_some_and(|previous| previous != &item) {
            return Ok(None);
        }
        agreed = Some(item);
    }
    Ok(agreed)
}

/// Looks up a source declaration of the expected kind in one exact projection.
pub fn item(
    view: &ProjectView,
    definition: &DefinitionId,
    kind: HierarchyKind,
    cancel: &CancellationToken,
) -> Result<Option<HierarchyItem>, AnalysisError> {
    cancel.check()?;
    if !kind.accepts(definition) {
        return Ok(None);
    }
    let Some(module) = view.module_by_identity(definition.module()) else {
        return Ok(None);
    };
    let declarations = module.signature_declarations(cancel)?;
    let Some(declaration) = declarations.get(&DeclarationId::Definition(definition.clone())) else {
        return Ok(None);
    };
    let selection = declaration.origin;
    let source_item = match declarations.definition_target(definition) {
        Some(ResolvedName::Function(id)) => Some(Item::Function(id)),
        Some(ResolvedName::Struct(id)) => Some(Item::Struct(id)),
        Some(ResolvedName::Enum(id)) => Some(Item::Enum(id)),
        Some(ResolvedName::Trait(id)) => Some(Item::Trait(id)),
        Some(ResolvedName::NativeType(id)) => Some(Item::NativeType(id)),
        _ => None,
    };
    let range = source_item
        .and_then(|item| module.lowered().module.get_item_site(item))
        .and_then(|site| module.source().span(site.full))
        .filter(|span| {
            span.file == selection.file
                && span.revision == selection.revision
                && span.range.start <= selection.range.start
                && span.range.end >= selection.range.end
        })
        .unwrap_or(selection);
    Ok(Some(HierarchyItem {
        definition: definition.clone(),
        name: declaration.name.clone(),
        range,
        selection,
    }))
}

/// One side of a checked call relation, grouped by its declaration.
/// `ranges` always belong to the caller's physical file.
pub struct CallRelation {
    pub item: HierarchyItem,
    pub ranges: Vec<FileSpan>,
}

#[derive(Clone, Copy)]
pub enum CallDirection {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy)]
pub enum TypeDirection {
    Super,
    Sub,
}

/// Exact workspace projections and the optional lexical candidate index.
pub struct Hierarchy<'a> {
    views: &'a [Arc<ProjectView>],
    physical: &'a SourceSnapshot,
    lexical: Option<&'a LexicalIndex>,
}

impl<'a> Hierarchy<'a> {
    pub fn new(
        views: &'a [Arc<ProjectView>],
        physical: &'a SourceSnapshot,
        lexical: Option<&'a LexicalIndex>,
    ) -> Self {
        Self {
            views,
            physical,
            lexical,
        }
    }

    /// Groups actual static calls with their exact caller-side ranges.
    pub fn calls(
        &self,
        root: &HierarchyItem,
        direction: CallDirection,
        cancel: &CancellationToken,
    ) -> Result<Vec<CallRelation>, AnalysisError> {
        calls::relations(self, root, direction, cancel)
    }

    /// Gets direct authored inheritance and implementation neighbors.
    pub fn related_types(
        &self,
        root: &HierarchyItem,
        direction: TypeDirection,
        cancel: &CancellationToken,
    ) -> Result<Vec<HierarchyItem>, AnalysisError> {
        types::relations(self, root, direction, cancel)
    }
}
