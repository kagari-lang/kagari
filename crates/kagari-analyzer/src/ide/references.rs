//! Two-stage workspace search over retained semantic views.

mod edit;
mod target;
#[cfg(test)]
mod tests;

use self::target::{Scope, Target};
use crate::{
    AnalyzerQueries,
    file::FileQueries,
    ide::highlight::occurrences::{Occurrences, Symbol},
    lexical_index::LexicalIndex,
    snapshot::{CursorTarget, MethodTarget},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{BindingId, DeclarationId},
};
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// Exact workspace inputs for two-stage references and refactoring.
///
/// Owners admit the cursor. Consumers include the downstream selections that can
/// see its declaration, each with its own bindings for the same physical files.
pub struct WorkspaceQueries<'a> {
    owners: &'a [Arc<ProjectView>],
    consumers: &'a [Arc<ProjectView>],
    physical: &'a SourceSnapshot,
    lexical: Option<&'a LexicalIndex>,
}

/// Declaration sites and uses for local renames in one request. The IDs
/// and borrowed spellings are only meaningful in this module projection.
pub(crate) struct BindingRenames<'a> {
    file: FileQueries<'a>,
    document: &'a SourceFile,
    declarations: BTreeMap<usize, (Span, BindingId)>,
    uses: HashMap<BindingId, Vec<Span>>,
    identifiers: HashSet<&'a str>,
}

/// A verified identifier rewrite in current physical source coordinates.
#[derive(Debug, PartialEq, Eq)]
pub struct RenamePlan {
    /// Selection shown to the user before prompting for a new name.
    pub selected: Span,
    /// Deduplicated, non-overlapping identifier spans to replace.
    pub changes: Vec<FileSpan>,
}

impl<'a> WorkspaceQueries<'a> {
    /// Creates a query over an exact physical snapshot and its projected views.
    /// An incomplete lexical index falls back to semantic verification of the scope.
    pub fn new(
        owners: &'a [Arc<ProjectView>],
        consumers: &'a [Arc<ProjectView>],
        physical: &'a SourceSnapshot,
        lexical: Option<&'a LexicalIndex>,
    ) -> Self {
        Self {
            owners,
            consumers,
            physical,
            lexical,
        }
    }

    /// Finds explicit references to the canonical declaration, including aliases.
    pub fn references(
        &self,
        file: FileId,
        offset: usize,
        include_declaration: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<FileSpan>, AnalysisError> {
        let Some(target) = self.select(file, offset, cancel)? else {
            return Ok(Vec::new());
        };
        self.find_references(&target, include_declaration, cancel)
    }

    fn find_references(
        &self,
        target: &Target,
        include_declaration: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<FileSpan>, AnalysisError> {
        let ids = self.candidates(&target.scope, &target.name, cancel)?;
        let mut locations = BTreeMap::new();
        for consumer in self.consumers {
            self.visit(
                consumer,
                target,
                &target.scope,
                ids.as_ref(),
                cancel,
                |_, document, sites, symbol| {
                    for site in sites.sites() {
                        cancel.check()?;
                        if site.symbol == *symbol
                            && (site.alias.is_some()
                                || site.ambiguous_alias
                                || spelling(document, site.span) == Some(&target.name))
                            && (include_declaration || !site.declaration)
                        {
                            let location = physical_span(document, site.span);
                            locations.insert(location_key(location), location);
                        }
                    }
                    Ok(())
                },
            )?;
        }
        if include_declaration && let Some(origin) = target.origin {
            locations.insert(location_key(origin), origin);
        }
        Ok(locations.into_values().collect())
    }

    /// Resolves implementations of a trait, trait method or nominal type.
    /// A named receiver selects declarations by their outer type constructor.
    /// Signature lookup never asks unrelated bodies for facts.
    pub fn implementations(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<FileSpan>, AnalysisError> {
        let Some(definition) = self.implementation_target(file, offset, cancel)? else {
            return Ok(Vec::new());
        };
        let (trait_id, method) = match definition.kind() {
            Some(
                DefinitionKind::Struct
                | DefinitionKind::Enum
                | DefinitionKind::NativeType
                | DefinitionKind::HostType,
            ) => return self.receiver_implementations(&definition, cancel),
            Some(DefinitionKind::Trait) => (&definition, None),
            Some(DefinitionKind::Method) => {
                let Some(owner) = definition
                    .parent()
                    .filter(|id| id.kind() == Some(DefinitionKind::Trait))
                else {
                    return Ok(Vec::new());
                };
                (owner, Some(&definition))
            }
            _ => return Ok(Vec::new()),
        };
        let mut locations = BTreeMap::new();
        for view in self.consumers {
            cancel.check()?;
            if view.module_by_identity(trait_id.module()).is_none() {
                continue;
            }
            let catalog = view.aggregates(cancel)?.scope(cancel)?;
            for implementation in catalog.declared_trait_implementations(trait_id, cancel) {
                let implementation = implementation?;
                let id = match method {
                    Some(method) => {
                        let Some(id) = implementation.methods.get(method) else {
                            continue;
                        };
                        id
                    }
                    None => &implementation.id,
                };
                let Some(module) = view.module_by_identity(id.module()) else {
                    continue;
                };
                // A generated method shares its implementation's request site.
                let site = if method.is_none()
                    || module
                        .declarations()
                        .derived_impl(&implementation.id)
                        .is_some()
                {
                    module.implementation_location(&implementation.id)
                } else {
                    module
                        .signature_declarations(cancel)?
                        .get(&DeclarationId::Definition(id.clone()))
                        .map(|declaration| declaration.origin)
                };
                if let Some(site) = site {
                    locations.insert(location_key(site), site);
                }
            }
        }
        Ok(locations.into_values().collect())
    }

    // Only the selected name is needed. Building every reference here would
    // check unrelated bodies even for a cursor on a type declaration.
    fn implementation_target(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<DefinitionId>, AnalysisError> {
        let mut agreed = None;
        for view in self.owners {
            cancel.check()?;
            if view.module(file).is_none() {
                continue;
            }
            let queries = view.queries();
            let Some((_, target)) =
                queries.target_at(file, offset, MethodTarget::Contract, cancel)?
            else {
                return Ok(None);
            };
            let declaration = match target {
                CursorTarget::Declaration(declaration) => declaration,
                CursorTarget::Derived(_, _, contract) => contract.clone(),
                _ => return Ok(None),
            };
            let DeclarationId::Definition(id) = &declaration.id else {
                return Ok(None);
            };
            // A shared alias can resolve to different types in its owners.
            let selected = if id.kind() == Some(DefinitionKind::TypeAlias) {
                let Some(receiver) = queries.alias_nominal_at(id, file, offset, cancel)? else {
                    return Ok(None);
                };
                if receiver.kind() == Some(DefinitionKind::Trait) {
                    return Ok(None);
                }
                receiver
            } else {
                id.clone()
            };
            let candidate = (declaration.origin, selected);
            if agreed
                .as_ref()
                .is_some_and(|previous| previous != &candidate)
            {
                return Ok(None);
            }
            agreed = Some(candidate);
        }
        Ok(agreed.map(|(_, selected)| selected))
    }

    fn receiver_implementations(
        &self,
        receiver: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Vec<FileSpan>, AnalysisError> {
        let mut locations = BTreeMap::new();
        for view in self.consumers {
            cancel.check()?;
            if view.module_by_identity(receiver.module()).is_none() {
                continue;
            }
            let catalog = view.aggregates(cancel)?.scope(cancel)?;
            for implementation in catalog.declared_receiver_implementations(receiver, cancel) {
                let id = &implementation?.id;
                if let Some(site) = view
                    .module_by_identity(id.module())
                    .and_then(|module| module.implementation_location(id))
                {
                    locations.insert(location_key(site), site);
                }
            }
            // Inherent blocks can live outside the defining module, use a
            // transparent alias and have no members. Neither a name posting
            // nor the method index covers them. Inspect only lowered headers.
            for module in view.modules() {
                cancel.check()?;
                if module.items().impls.is_empty() {
                    continue;
                }
                let types = module.signatures(cancel)?.signature_facts();
                for header in &module.items().impls {
                    cancel.check()?;
                    if header.trait_ref.is_none()
                        && let Some(ty) = header.for_type.and_then(|id| types.type_ref(id))
                        && ty
                            .ty
                            .nominal_identity()
                            .is_some_and(|(id, _)| id == receiver)
                        && let Some(id) = module.declarations().impl_identity(header.id)
                        && let Some(site) = module.implementation_location(id)
                    {
                        locations.insert(location_key(site), site);
                    }
                }
            }
        }
        Ok(locations.into_values().collect())
    }

    fn select(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Target>, AnalysisError> {
        // Embedded declarations can anchor a search without joining the
        // editable document index. Only retained owners supply their text.
        let Some(document) = self.physical.file(file).or_else(|| {
            self.owners
                .iter()
                .find_map(|view| view.physical_sources().file(file))
        }) else {
            return Ok(None);
        };
        let mut agreed: Option<Target> = None;
        for view in self.owners {
            cancel.check()?;
            let Some(module) = view.queries().analysis_at(file, offset) else {
                continue;
            };
            let sites = Occurrences::build(view, module, document, cancel)?;
            let Some(symbol) = sites.symbol_at(offset, cancel)? else {
                return Ok(None);
            };
            let Some(site) = sites
                .sites()
                .filter(|site| {
                    site.symbol == *symbol && site.span.start <= offset && offset < site.span.end
                })
                .min_by_key(|site| site.span.end - site.span.start)
            else {
                return Ok(None);
            };
            let Some(selected) = Target::at(view, document, &sites, site, cancel)? else {
                return Ok(None);
            };
            if agreed
                .as_ref()
                .is_some_and(|first| !first.agrees(&selected))
            {
                return Ok(None);
            }
            agreed = Some(selected);
        }
        Ok(agreed)
    }

    fn candidates(
        &self,
        scope: &Scope,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<BTreeSet<FileId>>, AnalysisError> {
        if let Scope::Local(file) = scope {
            return Ok(Some(BTreeSet::from([*file])));
        }
        match self.lexical {
            Some(index) => Ok(index.candidates(name, self.physical, cancel)?),
            None => Ok(None),
        }
    }

    fn visit(
        &self,
        view: &ProjectView,
        target: &Target,
        scope: &Scope,
        ids: Option<&BTreeSet<FileId>>,
        cancel: &CancellationToken,
        mut visit: impl FnMut(
            ModuleView<'_>,
            &SourceFile,
            &Occurrences,
            &Symbol,
        ) -> Result<(), AnalysisError>,
    ) -> Result<(), AnalysisError> {
        if let Some(owner) = target.owner()
            && view.module_by_identity(owner).is_none()
        {
            return Ok(());
        }
        let scan = |module: ModuleView<'_>| {
            cancel.check()?;
            let file = module.source().origin_id();
            if !scope.allows(module.identity(), file) {
                return Ok(());
            }
            // Foundation and copied declaration sources can be navigation targets;
            // the workspace index tracks authored physical inputs only.
            let Some(document) = self.physical.file(file) else {
                return Ok(());
            };
            if document.revision() != module.source().revision() {
                return Ok(());
            }
            let sites = Occurrences::build(view, module, document, cancel)?;
            if let Some(symbol) = target.symbol_in(&sites, document, cancel)? {
                visit(module, document, &sites, symbol)?;
            }
            Ok(())
        };
        match ids {
            Some(ids) => view
                .modules_for_files(ids.iter().copied(), cancel)?
                .into_iter()
                .try_for_each(scan),
            None => view.modules().try_for_each(scan),
        }
    }
}

fn physical_span(document: &SourceFile, range: Span) -> FileSpan {
    FileSpan {
        file: document.id(),
        revision: document.revision(),
        range,
    }
}

fn spelling(document: &SourceFile, span: Span) -> Option<&str> {
    document.text().get(span.start..span.end)
}

fn location_key(site: FileSpan) -> (FileId, usize, usize) {
    (site.file, site.range.start, site.range.end)
}
