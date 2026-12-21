//! Demand-built path provenance after semantic settlement and fact remapping.

use crate::sites::SourceSites;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    hir::expr::{ExprKind, ExprPath},
    imports::{
        BindingOrigin, DirectiveResolution, ImportKind, ResolvedTarget,
        bindings::LookupOutcome,
        catalog::{LookupContext, LookupHit, LookupResult},
        scope::DeclarationNames,
    },
    lower::LoweredModule,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::ModuleView,
    resolver::resolved::{ResolvedNames, project_name},
    typeck::table::{ResolvedTypeTarget, TypeReferenceFacts},
};
use kagari_types::names::NameNamespace;

fn type_hits(
    module: ModuleView<'_>,
    table: &impl TypeReferenceFacts,
    offset: Option<usize>,
    sites: &SourceSites<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<(Span, LookupHit)>, Cancelled> {
    let mut hits = Vec::new();
    let lowered = &module.lowered().module;
    let names = module.names();
    for (id, span) in lowered.nodes.type_ref_sites() {
        cancel.check()?;
        if !at_offset(span, offset) {
            continue;
        }
        let reference = lowered.type_ref(id);
        let Some(path) = reference.kind.path() else {
            continue;
        };
        let Some(target) = table.type_ref(id).and_then(|ty| ty.target.as_ref()) else {
            continue;
        };
        let Some(hit) = names
            .catalog
            .resolve_path(&names.items, path, NameNamespace::Type, cancel)
        else {
            continue;
        };
        let admitted = match (target, &hit.target) {
            (ResolvedTypeTarget::Source(expected), ResolvedTarget::Source(source)) => {
                names.catalog.source_definition(source) == Some(expected)
            }
            _ => false,
        };
        if !admitted {
            continue;
        }
        let spans = sites.type_path_spans(id);
        if spans.len() != path.len() {
            continue;
        }
        for (index, &span) in spans.iter().enumerate() {
            cancel.check()?;
            if at_offset(span, offset)
                && let Some(hit) = names.catalog.resolve_path(
                    &names.items,
                    path.prefix(index + 1),
                    NameNamespace::Type,
                    cancel,
                )
            {
                hits.push((span, hit));
            }
        }
    }
    Ok(hits)
}

fn expression_hits(
    lowered: &LoweredModule,
    names: &ResolvedNames,
    offset: Option<usize>,
    sites: &SourceSites<'_>,
    hits: &mut Vec<(Span, LookupHit)>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for (id, expr) in lowered.module.nodes.expressions() {
        cancel.check()?;
        if !at_offset(lowered.module.expr_span(id), offset) {
            continue;
        }
        let ExprKind::Name { path } = &expr.kind else {
            continue;
        };
        // The qualified receiver and trait are type sites; the member is selected
        // by the checker, never by the lexical value namespace.
        if matches!(path, ExprPath::Qualified { .. }) {
            continue;
        }
        let path = path.names(&lowered.module.nodes);
        let qualify = |path| {
            names
                .catalog
                .resolve_path(&names.items, path, NameNamespace::Type, cancel)
        };
        let selected = names.expr_resolution(id);
        let full = names
            .catalog
            .resolve_path(&names.items, path, NameNamespace::Value, cancel)
            .filter(|hit| {
                selected.as_ref().is_some_and(|selected| {
                    project_name(&names.catalog, &hit.target, names.items.source_unit()).as_ref()
                        == Some(selected)
                })
            });
        // A lexical binding must not acquire module provenance just because the
        // catalog also contains that spelling (including hoisted local functions).
        if selected.is_some() && full.is_none() {
            continue;
        }
        if let Some(member) = names.qualified_member(id)
            && !qualify(path.qualifier())
                .and_then(|hit| {
                    project_name(&names.catalog, &hit.target, names.items.source_unit())
                })
                .is_some_and(|owner| owner == member.owner)
        {
            continue;
        }
        let spans = sites.expr_path_spans(id);
        if spans.len() == path.len() {
            for (index, &span) in spans.iter().take(path.qualifier().len()).enumerate() {
                cancel.check()?;
                if at_offset(span, offset)
                    && let Some(hit) = qualify(path.prefix(index + 1))
                {
                    hits.push((span, hit));
                }
            }
            if let (Some(&span), Some(hit)) = (spans.last(), full)
                && at_offset(span, offset)
            {
                hits.push((span, hit));
            }
        } else if spans.is_empty()
            && let Some(hit) = full
        {
            // Synthetic shorthand name expressions have no PathExpr syntax.
            let span = sites
                .expr_reference_span(id)
                .unwrap_or_else(|| lowered.module.expr_span(id));
            if at_offset(span, offset) {
                hits.push((span, hit));
            }
        }
    }
    Ok(())
}

fn import_hits(
    names: &DeclarationNames,
    offset: Option<usize>,
    sites: &SourceSites<'_>,
    hits: &mut Vec<(Span, LookupHit)>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for (slot, directive) in names.imports.directives.iter().enumerate() {
        cancel.check()?;
        let Some(path_sites) = sites.imports.get(slot) else {
            continue;
        };
        for (end, span) in path_sites {
            cancel.check()?;
            if !at_offset(*span, offset) {
                continue;
            }
            let path = directive.path.segments();
            let prefix = &path[..*end];
            let terminal = *end == path.len();
            for namespace in NameNamespace::ALL {
                if namespace == NameNamespace::Value
                    && (!terminal || matches!(directive.kind, ImportKind::Glob))
                {
                    continue;
                }
                let selected = match &directive.resolution {
                    DirectiveResolution::Named(outcomes) => &outcomes[namespace],
                    DirectiveResolution::Glob(outcome) => outcome,
                };
                if *selected == LookupOutcome::Ambiguous {
                    continue;
                }
                let excluded = if matches!(directive.kind, ImportKind::Glob) {
                    NameNamespace::Type
                } else {
                    namespace
                };
                let ctx = LookupContext::new(&directive.id.unit).excluding(directive.id, excluded);
                let LookupResult::Found(mut hit) =
                    names.catalog.absolute(&ctx, prefix, namespace, cancel)?
                else {
                    continue;
                };
                // Terminal provenance must agree with settled category selection;
                // failed terminals may still have useful, resolved Type prefixes.
                if terminal && selected.target() != Some(&hit.target) {
                    continue;
                }
                hit.via.insert(
                    0,
                    match directive.kind {
                        ImportKind::Named { .. } => BindingOrigin::NamedImport(directive.id),
                        ImportKind::Glob => BindingOrigin::GlobImport(directive.id),
                    },
                );
                hits.push((*span, hit));
            }
        }
    }
    Ok(())
}

/// A selected navigation category and its origins, without import-solver work state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationTarget {
    /// Type or Value category selected by semantic resolution.
    pub namespace: NameNamespace,
    /// Canonical destination in the retained semantic snapshot.
    pub target: ResolvedTarget,
    /// Import origins in traversal order, including equal-target glob contributions.
    pub via: Vec<BindingOrigin>,
}

impl From<&LookupHit> for NavigationTarget {
    fn from(hit: &LookupHit) -> Self {
        Self {
            namespace: hit.namespace,
            target: hit.target,
            via: hit.via.clone(),
        }
    }
}

/// Path navigation derived only on demand from one exact settled semantic owner.
#[derive(Debug)]
pub struct NavigationIndex<'a> {
    analysis: ModuleView<'a>,
    hits: Vec<(Span, LookupHit)>,
}

impl<'a> NavigationIndex<'a> {
    /// Builds navigation from settled checked targets; cancellation publishes no index.
    pub fn build(
        analysis: ModuleView<'a>,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        cancel.check()?;
        let facts = analysis.analyze(cancel)?.facts();
        let sites = SourceSites::build(&facts.lowered, &analysis.syntax(), cancel)?;
        let mut hits = type_hits(analysis, facts.typed.type_table(), None, &sites, cancel)?;
        expression_hits(
            &facts.lowered,
            &facts.names,
            None,
            &sites,
            &mut hits,
            cancel,
        )?;
        import_hits(analysis.names(), None, &sites, &mut hits, cancel)?;
        cancel.check()?;
        Ok(Self { analysis, hits })
    }

    /// The exact semantic result that owns the indexed nodes and definition IDs.
    pub fn analysis(&self) -> ModuleView<'a> {
        self.analysis
    }

    pub(crate) fn hits(&self) -> &[(Span, LookupHit)] {
        &self.hits
    }
}

/// Cursor-local path provenance, using the applicable body or header facts.
pub(crate) fn cursor_hits(
    module: ModuleView<'_>,
    names: Option<&ResolvedNames>,
    table: &impl TypeReferenceFacts,
    offset: usize,
    sites: &SourceSites<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<(Span, LookupHit)>, Cancelled> {
    let mut hits = type_hits(module, table, Some(offset), sites, cancel)?;
    if let Some(names) = names {
        expression_hits(
            module.lowered(),
            names,
            Some(offset),
            sites,
            &mut hits,
            cancel,
        )?;
    }
    import_hits(module.names(), Some(offset), sites, &mut hits, cancel)?;
    cancel.check()?;
    Ok(hits)
}

fn at_offset(span: Span, offset: Option<usize>) -> bool {
    offset.is_none_or(|offset| span.start <= offset && offset < span.end)
}
