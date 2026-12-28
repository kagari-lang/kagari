mod alias;

use self::alias::{AliasRoute, classifies_alias};
use crate::{
    declarations::AlternativeBindings, ide::highlight::OccurrenceKind, navigation::NavigationIndex,
    sites::SourceSites,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::{expr::ExprKind, pattern::PatternKind, place::PlaceKind, stmt::StmtKind},
    imports::{ImportKind, NamespaceId, ResolvedTarget},
};
use kagari_sema::{
    AnalyzedModule,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
    typeck::table::{CallTarget, ResolvedTypeTarget},
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_syntax::ast::visit::NodeRef;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Symbol {
    Declaration(DeclarationId),
    Namespace(ModuleIdentity),
}

impl Symbol {
    fn definition(id: &DefinitionId) -> Self {
        Self::Declaration(DeclarationId::Definition(id.clone()))
    }

    pub(crate) fn is_binding(&self) -> bool {
        matches!(self, Self::Declaration(DeclarationId::Binding(_)))
    }
}

pub(crate) struct Site {
    pub(crate) symbol: Symbol,
    pub(crate) span: Span,
    pub(crate) declaration: bool,
    pub(crate) alias: Option<FileSpan>,
    pub(crate) ambiguous_alias: bool,
    pub(crate) kind: OccurrenceKind,
}

#[derive(Default)]
pub(crate) struct Occurrences(Vec<Site>);

type AliasSpellings = BTreeMap<(usize, usize), Vec<(Symbol, AliasRoute)>>;

impl Occurrences {
    pub(crate) fn build(
        project: &ProjectView,
        module: ModuleView<'_>,
        document: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let facts = module.analyze(cancel)?.facts();
        let syntax = module.syntax();
        let sites = SourceSites::build(&facts.lowered, &syntax, cancel)?;
        let mut projection = Projection {
            facts,
            sites,
            document,
            occurrences: Self::default(),
            aliases: BTreeMap::new(),
        };
        projection.declarations(cancel)?;
        projection.types(cancel)?;
        projection.expressions(cancel)?;
        projection.places(cancel)?;
        projection.patterns_and_aliases(module, cancel)?;
        // Reuse settled navigation provenance for path qualifiers and import leaves.
        for (span, hit) in
            NavigationIndex::with_sites(module, facts, &projection.sites, cancel)?.hits()
        {
            cancel.check()?;
            let symbol = projection.path_target(&hit.target);
            if let Some(symbol) = &symbol
                && let Some(alias) = classifies_alias(project, document, *span, hit, cancel)?
            {
                projection.record_alias(*span, symbol.clone(), alias);
            }
            projection.push(symbol, Some(*span), OccurrenceKind::Text);
        }
        for site in &mut projection.occurrences.0 {
            cancel.check()?;
            if let Some(aliases) = projection.aliases.get(&(site.span.start, site.span.end)) {
                for (_, route) in aliases.iter().filter(|(symbol, _)| *symbol == site.symbol) {
                    match route {
                        AliasRoute::Binding(binding)
                            if site.alias.is_none() || site.alias == Some(*binding) =>
                        {
                            site.alias = Some(*binding);
                        }
                        _ => site.ambiguous_alias = true,
                    }
                }
            }
        }
        Ok(projection.occurrences)
    }

    pub(crate) fn sites(&self) -> impl Iterator<Item = &Site> {
        self.0.iter()
    }

    pub(crate) fn symbol_at(
        &self,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&Symbol>, Cancelled> {
        let mut best = None;
        let mut selected = None;
        for site in &self.0 {
            cancel.check()?;
            if !(site.span.start <= offset && offset < site.span.end) {
                continue;
            }
            // Select the bound local in a shorthand pattern and the value
            // read in a shorthand initializer. Distinct targets of equal
            // priority (e.g. a dual-category import) remain ambiguous.
            let priority = (
                site.span.end - site.span.start,
                !(site.declaration && site.symbol.is_binding()),
                site.kind != OccurrenceKind::Read,
            );
            if best.is_none_or(|best| priority < best) {
                best = Some(priority);
                selected = Some(&site.symbol);
            } else if best == Some(priority) && selected != Some(&site.symbol) {
                selected = None;
            }
        }
        Ok(selected)
    }

    pub(super) fn collect(
        &self,
        symbol: &Symbol,
        ranges: &mut BTreeMap<(usize, usize), OccurrenceKind>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for site in &self.0 {
            cancel.check()?;
            if &site.symbol == symbol {
                ranges
                    .entry((site.span.start, site.span.end))
                    .and_modify(|kind| *kind = (*kind).max(site.kind))
                    .or_insert(site.kind);
            }
        }
        Ok(())
    }
}

struct Projection<'a> {
    facts: &'a AnalyzedModule,
    sites: SourceSites<'a>,
    document: &'a SourceFile,
    occurrences: Occurrences,
    aliases: AliasSpellings,
}

impl Projection<'_> {
    fn record_alias(&mut self, span: Span, symbol: Symbol, alias: AliasRoute) {
        self.aliases
            .entry((span.start, span.end))
            .or_default()
            .push((symbol, alias));
    }

    fn declarations(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let facts = self.facts;
        for declaration in facts.declarations.iter() {
            cancel.check()?;
            self.declaration(declaration, declaration.origin);
        }
        Ok(())
    }

    fn declaration(&mut self, declaration: &Declaration, origin: FileSpan) {
        if !declaration.name.is_empty()
            && !declaration.name.starts_with('<')
            && let Some(site) = self.occurrences.push_physical(
                self.document,
                self.declared_symbol(&declaration.id),
                origin,
                OccurrenceKind::Text,
            )
        {
            site.declaration = true;
        }
    }

    fn types(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let facts = self.facts;
        let types = facts.typed.type_table();
        for (id, _) in facts.lowered.module.nodes.type_ref_sites() {
            cancel.check()?;
            let Some(target) = types.type_ref(id).and_then(|ty| ty.target.as_ref()) else {
                continue;
            };
            if let Some((span, binder)) =
                self.sites
                    .generic_type_receiver(id, target, &facts.declarations)
            {
                self.push(
                    Some(Symbol::Declaration(binder.id.clone())),
                    Some(span),
                    OccurrenceKind::Text,
                );
            }
            let symbol = match target {
                ResolvedTypeTarget::Source(id) | ResolvedTypeTarget::AssociatedType(id) => {
                    Symbol::definition(id)
                }
                ResolvedTypeTarget::Generic { owner, position } => {
                    Symbol::Declaration(DeclarationId::GenericParameter {
                        owner: owner.clone(),
                        position: *position,
                    })
                }
            };
            self.push(
                Some(symbol),
                self.sites.type_name_span(id),
                OccurrenceKind::Text,
            );
        }
        Ok(())
    }

    fn expressions(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let facts = self.facts;
        let types = facts.typed.type_table();
        for (id, expr) in facts.lowered.module.nodes.expressions() {
            cancel.check()?;
            if let Some((span, binder)) =
                self.sites
                    .generic_expr_receiver(id, &expr.kind, types, &facts.declarations)
            {
                self.push(
                    Some(Symbol::Declaration(binder.id.clone())),
                    Some(span),
                    OccurrenceKind::Text,
                );
            }
            let span = self.sites.expr_reference_span(id);
            match expr.kind {
                ExprKind::Name { .. } => {
                    let resolved = facts
                        .names
                        .expr_resolution(id)
                        .and_then(|name| self.name(name));
                    let constant = types
                        .associated_const(id)
                        .map(|fact| Symbol::definition(&fact.member));
                    let constructor = types.enum_constructor(id);
                    let variant = constructor.and_then(|target| target.variant.as_ref());
                    let target = constant
                        .or_else(|| variant.map(Symbol::definition))
                        .or(resolved);
                    self.push(target, span, OccurrenceKind::Read);
                    if let Some(target) = constructor {
                        self.push(
                            Some(Symbol::definition(&target.enumeration)),
                            self.sites.expr_owner_span(id),
                            OccurrenceKind::Text,
                        );
                    }
                }
                ExprKind::Field { .. } => {
                    self.push(
                        types.expr_field(id).map(Symbol::definition),
                        span,
                        OccurrenceKind::Read,
                    );
                }
                ExprKind::StructInit { .. } => {
                    if let Some(init) = types.struct_init(id) {
                        // Navigation owns the written Type path (possibly an alias).
                        // The expanded struct supplies only the field identities here.
                        if let Some(spans) = self.sites.struct_field_spans(id) {
                            for (span, id) in spans.iter().copied().zip(&init.fields) {
                                cancel.check()?;
                                if let Some(id) = id
                                    && let Some(site) =
                                        span.and_then(|span| facts.lowered.source.span(span))
                                {
                                    self.occurrences.push_physical(
                                        self.document,
                                        Symbol::definition(id),
                                        site,
                                        OccurrenceKind::Write,
                                    );
                                }
                            }
                        }
                    } else if let Some(variant) = types
                        .enum_constructor(id)
                        .and_then(|init| init.variant.as_ref())
                    {
                        self.push(
                            Some(Symbol::definition(variant)),
                            span,
                            OccurrenceKind::Read,
                        );
                    }
                }
                ExprKind::Call { callee, .. } => {
                    let Some(call) = types.call_resolution(id) else {
                        continue;
                    };
                    // In `Token()` the callee names the receiver, not Fn::call.
                    if call.receiver == Some(callee) {
                        continue;
                    }
                    let target = match call.target {
                        CallTarget::SourceFunction(id)
                        | CallTarget::TraitMethod { method: id, .. } => {
                            Some(Symbol::definition(&id))
                        }
                        CallTarget::Function(id) => self.name(ResolvedName::Function(id)),
                        _ => None,
                    };
                    self.push(
                        target,
                        self.sites.expr_reference_span(callee),
                        OccurrenceKind::Read,
                    );
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn places(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let facts = self.facts;
        let nodes = &facts.lowered.module.nodes;
        let types = facts.typed.type_table();
        let mut writes = HashSet::new();
        for (_, stmt) in nodes.statements() {
            cancel.check()?;
            if let StmtKind::Assign { target, .. } = stmt.kind {
                writes.insert(target);
            }
        }
        for (id, place) in nodes.places() {
            cancel.check()?;
            let target = match place.kind {
                PlaceKind::Name(_) => facts
                    .names
                    .place_resolution(id)
                    .and_then(|name| self.name(name)),
                PlaceKind::Field { .. } => types.place_field(id).map(Symbol::definition),
                _ => None,
            };
            let kind = if writes.contains(&id) {
                OccurrenceKind::Write
            } else {
                OccurrenceKind::Read
            };
            self.push(target, self.sites.place_member_span(id), kind);
        }
        Ok(())
    }

    fn patterns_and_aliases(
        &mut self,
        module: ModuleView<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let facts = self.facts;
        let types = facts.typed.type_table();
        let nodes = &facts.lowered.module.nodes;
        let mut alternatives = AlternativeBindings::default();
        for (id, pattern) in nodes.patterns() {
            cancel.check()?;
            if let PatternKind::Or(branches) = pattern.kind {
                alternatives.record(nodes, branches, || cancel.check())?;
            }
            let constructor = match facts.names.pattern_constructor(id) {
                Some(ResolvedName::UnitConstructor(structure)) => Some(structure),
                _ => types.pattern_variant(id),
            };
            self.push(
                constructor.map(Symbol::definition),
                self.sites.pattern_reference_span(id),
                OccurrenceKind::Read,
            );
            if let PatternKind::Struct { fields, .. } = pattern.kind
                && let Some(ids) = types.pattern_fields(id)
            {
                let mut children = fields.iter();
                for (span, field) in self.sites.pattern_fields(id, ids) {
                    cancel.check()?;
                    // A shorthand constructor owns the token. Keep the implicit
                    // field reference for search and joint-edit rejection.
                    let child = children
                        .find(|child| nodes.pattern_span(child.pattern).start >= span.start);
                    let kind = if child.is_some_and(|child| {
                        nodes.pattern_span(child.pattern) == span
                            && matches!(
                                facts.names.pattern_constructor(child.pattern),
                                Some(ResolvedName::UnitConstructor(_))
                            )
                    }) {
                        OccurrenceKind::Text
                    } else {
                        OccurrenceKind::Read
                    };
                    if let Some(site) = facts.lowered.source.span(span) {
                        self.occurrences.push_physical(
                            self.document,
                            Symbol::definition(field),
                            site,
                            kind,
                        );
                    }
                }
            }
        }
        for (span, declaration) in alternatives.sites(nodes, &facts.declarations) {
            cancel.check()?;
            if let Some(origin) = facts.lowered.source.span(span) {
                self.declaration(declaration, origin);
            }
        }
        let mut aliases = HashMap::new();
        for directive in &facts.names.imports.directives {
            cancel.check()?;
            if matches!(directive.kind, ImportKind::Named { alias: Some(_) })
                && let Some(site) = directive.span
                && site.file == self.document.id()
                && site.revision == self.document.revision()
            {
                aliases.insert(
                    (site.range.start, site.range.end),
                    (site, &directive.resolution),
                );
            }
        }
        if aliases.is_empty() {
            return cancel.check();
        }
        module.syntax().visit_owned(&mut |node| {
            if cancel.check().is_err() {
                return false;
            }
            if let NodeRef::UseTree(tree) = node {
                let span = tree.body_span();
                if let Some(alias) = tree.alias()
                    && let Some((leaf, resolution)) = aliases.get(&(span.start, span.end))
                {
                    for target in resolution.targets() {
                        if let Some(symbol) = self.path_target(target) {
                            let span = alias.body_span();
                            self.record_alias(span, symbol.clone(), AliasRoute::Binding(*leaf));
                            self.push(Some(symbol), Some(span), OccurrenceKind::Text);
                        }
                    }
                }
            }
            true
        });
        cancel.check()
    }

    fn name(&self, name: ResolvedName) -> Option<Symbol> {
        match name {
            ResolvedName::Definition(id) | ResolvedName::UnitConstructor(id) => {
                Some(Symbol::Declaration(DeclarationId::Definition(id)))
            }
            ResolvedName::Namespace(id) => self.path_target(&ResolvedTarget::Namespace(id)),
            _ => Some(self.declared_symbol(&self.facts.declarations.target(name)?.id)),
        }
    }

    fn declared_symbol(&self, id: &DeclarationId) -> Symbol {
        // The parent-local `mod` header and qualified paths name the same child.
        if let DeclarationId::Definition(id) = id
            && id.kind() == Some(DefinitionKind::Module)
            && let Some(name) = id.name()
            && let Ok(child) = id.module().child(name)
            && self.facts.names.catalog.source_unit(&child).is_some()
        {
            return Symbol::Namespace(child);
        }
        Symbol::Declaration(id.clone())
    }

    fn path_target(&self, target: &ResolvedTarget) -> Option<Symbol> {
        let catalog = &self.facts.names.catalog;
        match target {
            ResolvedTarget::Source(source)
            | ResolvedTarget::UnitConstructor(source)
            | ResolvedTarget::Namespace(NamespaceId::Associated(source)) => {
                catalog.source_definition(source).map(Symbol::definition)
            }
            ResolvedTarget::Namespace(id) => catalog
                .module_for_namespace(id)
                .cloned()
                .map(Symbol::Namespace),
        }
    }

    fn push(&mut self, symbol: Option<Symbol>, span: Option<Span>, kind: OccurrenceKind) {
        if let Some(symbol) = symbol
            && let Some(site) = span.and_then(|span| self.facts.lowered.source.span(span))
        {
            self.occurrences
                .push_physical(self.document, symbol, site, kind);
        }
    }
}

impl Occurrences {
    fn push_physical(
        &mut self,
        document: &SourceFile,
        symbol: Symbol,
        site: FileSpan,
        kind: OccurrenceKind,
    ) -> Option<&mut Site> {
        if site.file == document.id()
            && site.revision == document.revision()
            && site.range.start < site.range.end
        {
            self.0.push(Site {
                symbol,
                span: site.range,
                kind,
                declaration: false,
                alias: None,
                ambiguous_alias: false,
            });
            return self.0.last_mut();
        }
        None
    }
}
