//! Demand-built path provenance after semantic settlement and fact remapping.

use crate::sites::SourceSites;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    AnalyzedModule,
    analysis::FileAnalysis,
    hir::expr::{ExprKind, ExprPath},
    imports::{
        BindingOrigin, DirectiveResolution, ImportKind, ResolvedTarget, SourceItem,
        bindings::LookupOutcome,
        catalog::{LookupContext, LookupHit, LookupResult},
    },
    typeck::table::ResolvedTypeTarget,
};
use kagari_types::names::NameNamespace;

fn type_hits(
    facts: &AnalyzedModule,
    sites: &SourceSites<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<(Span, LookupHit)>, Cancelled> {
    let mut hits = Vec::new();
    for (id, reference) in facts.lowered.module.nodes.types() {
        cancel.check()?;
        let Some(path) = reference.kind.path() else {
            continue;
        };
        let Some(target) = facts
            .typed
            .type_table()
            .type_ref(id)
            .and_then(|ty| ty.target.as_ref())
        else {
            continue;
        };
        let Some(hit) =
            facts
                .names
                .catalog
                .resolve_path(&facts.names.items, path, NameNamespace::Type, cancel)
        else {
            continue;
        };
        let admitted = match (target, &hit.target) {
            (ResolvedTypeTarget::Source(expected), ResolvedTarget::Source(source)) => {
                facts.names.catalog.source_definition(source) == Some(expected)
            }
            (ResolvedTypeTarget::Struct(expected), ResolvedTarget::Source(source)) => {
                matches!(source.item, SourceItem::Struct(actual) if actual == *expected)
                    && source.unit.matches(&facts.lowered, &facts.names.catalog)
            }
            (ResolvedTypeTarget::Enum(expected), ResolvedTarget::Source(source)) => {
                matches!(source.item, SourceItem::Enum(actual) if actual == *expected)
                    && source.unit.matches(&facts.lowered, &facts.names.catalog)
            }
            (ResolvedTypeTarget::Trait(expected), ResolvedTarget::Source(source)) => {
                matches!(source.item, SourceItem::Trait(actual) if actual == *expected)
                    && source.unit.matches(&facts.lowered, &facts.names.catalog)
            }
            (ResolvedTypeTarget::NativeType(expected), ResolvedTarget::Source(source)) => {
                matches!(source.item, SourceItem::NativeType(actual) if actual == *expected)
                    && source.unit.matches(&facts.lowered, &facts.names.catalog)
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
            if let Some(hit) = facts.names.catalog.resolve_path(
                &facts.names.items,
                path.prefix(index + 1),
                NameNamespace::Type,
                cancel,
            ) {
                hits.push((span, hit));
            }
        }
    }
    Ok(hits)
}

fn expression_hits(
    facts: &AnalyzedModule,
    sites: &SourceSites<'_>,
    hits: &mut Vec<(Span, LookupHit)>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let names = &facts.names;
    for (id, expr) in facts.lowered.module.nodes.expressions() {
        cancel.check()?;
        let ExprKind::Name { path } = &expr.kind else {
            continue;
        };
        // The qualified receiver and trait are type sites; the member is selected
        // by the checker, never by the lexical value namespace.
        if matches!(path, ExprPath::Qualified { .. }) {
            continue;
        }
        let path = path.names(&facts.lowered.module.nodes);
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
                    names
                        .catalog
                        .resolved_name(&hit.target, names.items.source_unit())
                        .as_ref()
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
                    names
                        .catalog
                        .resolved_name(&hit.target, names.items.source_unit())
                })
                .is_some_and(|owner| owner == member.owner)
        {
            continue;
        }
        let spans = sites.expr_path_spans(id);
        if spans.len() == path.len() {
            for (index, &span) in spans.iter().take(path.qualifier().len()).enumerate() {
                cancel.check()?;
                if let Some(hit) = qualify(path.prefix(index + 1)) {
                    hits.push((span, hit));
                }
            }
            if let (Some(&span), Some(hit)) = (spans.last(), full) {
                hits.push((span, hit));
            }
        } else if spans.is_empty()
            && let Some(hit) = full
        {
            // Synthetic shorthand name expressions have no PathExpr syntax.
            let span = sites
                .expr_reference_span(id)
                .unwrap_or_else(|| facts.lowered.module.expr_span(id));
            hits.push((span, hit));
        }
    }
    Ok(())
}

fn import_hits(
    facts: &AnalyzedModule,
    sites: &SourceSites<'_>,
    hits: &mut Vec<(Span, LookupHit)>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let names = &facts.names;
    for (slot, directive) in names.imports.directives.iter().enumerate() {
        cancel.check()?;
        let Some(path_sites) = sites.imports.get(slot) else {
            continue;
        };
        for (end, span) in path_sites {
            cancel.check()?;
            let prefix = &directive.segments[..*end];
            let terminal = *end == directive.segments.len();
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
    analysis: &'a FileAnalysis,
    hits: Vec<(Span, LookupHit)>,
}

impl<'a> NavigationIndex<'a> {
    /// Builds navigation from settled checked targets; cancellation publishes no index.
    pub fn build(
        analysis: &'a FileAnalysis,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let facts = analysis.result().facts();
        let sites = SourceSites::build(&facts.lowered, &analysis.syntax(), cancel)?;
        let mut hits = type_hits(facts, &sites, cancel)?;
        expression_hits(facts, &sites, &mut hits, cancel)?;
        import_hits(facts, &sites, &mut hits, cancel)?;
        cancel.check()?;
        Ok(Self { analysis, hits })
    }

    /// The exact semantic result that owns the indexed nodes and definition IDs.
    pub fn analysis(&self) -> &'a FileAnalysis {
        self.analysis
    }

    pub(crate) fn hits(&self) -> &[(Span, LookupHit)] {
        &self.hits
    }
}
