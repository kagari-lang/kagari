//! Query-local reference sites projected from the exact retained syntax and HIR origins.

pub(crate) mod generics;

use self::generics::GenericScopes;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::{
    hir::{
        ids::{ExprId, GenericParamId, PatternId, PlaceId, TypeRefId},
        pattern::PatternKind,
    },
    lower::LoweredModule,
};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::PathExpr,
    item::UseTree,
    misc::{Name, Path},
    module::ModuleSyntax,
    views::{PatternBoundView, TypeView},
    visit::NodeRef,
};
use std::collections::HashMap;

#[derive(Debug, Default)]
struct ExpressionSite {
    reference: Option<Span>,
    owner: Option<Span>,
    fields: Vec<Option<Span>>,
    path: Vec<Span>,
}

#[derive(Debug, Default)]
struct TypeSite {
    name: Option<Span>,
    path: Vec<Span>,
}

/// Coordinates always address the analysis text, never a copied declaration's location.
/// The borrowed lowering checks node identity/ownership before mapping its whole-node span.
#[derive(Debug)]
pub(crate) struct SourceSites<'a> {
    lowered: &'a LoweredModule,
    expressions: HashMap<(usize, usize), ExpressionSite>,
    generic_receivers: HashMap<usize, GenericParamId>,
    types: HashMap<(usize, usize), TypeSite>,
    patterns: HashMap<(usize, usize), Vec<Span>>,
    pattern_labels: HashMap<(usize, usize), Vec<Span>>,
    range_bounds: HashMap<(usize, usize), [Option<Span>; 2]>,
    pub(crate) imports: Vec<Vec<(usize, Span)>>,
}

fn key(span: Span) -> (usize, usize) {
    (span.start, span.end)
}

fn path_spans(path: Ast<'_, PathExpr>) -> Vec<Span> {
    path.path()
        .into_iter()
        .flat_map(|path| path.segments())
        .chain(path.name())
        .map(|name| name.body_span())
        .collect()
}

fn type_site(path: Option<Ast<'_, Path>>, terminal: Option<Ast<'_, Name>>) -> TypeSite {
    TypeSite {
        name: path
            .and_then(|path| path.terminal())
            .or(terminal)
            .map(|name| name.body_span()),
        path: path
            .map(|path| path.segments().map(|name| name.body_span()).collect())
            .unwrap_or_default(),
    }
}

impl<'a> SourceSites<'a> {
    pub(crate) fn build(
        lowered: &'a LoweredModule,
        syntax: &ModuleSyntax,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        Self::collect(lowered, syntax, None, cancel)
    }

    /// Builds only syntax sites relevant to this cursor; imports retain leaf order.
    pub(crate) fn at(
        lowered: &'a LoweredModule,
        syntax: &ModuleSyntax,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        Self::collect(lowered, syntax, Some(offset), cancel)
    }

    fn collect(
        lowered: &'a LoweredModule,
        syntax: &ModuleSyntax,
        offset: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut sites = Self {
            lowered,
            expressions: HashMap::new(),
            generic_receivers: HashMap::new(),
            types: HashMap::new(),
            patterns: HashMap::new(),
            pattern_labels: HashMap::new(),
            range_bounds: HashMap::new(),
            imports: Vec::new(),
        };
        let mut receivers = lowered
            .module
            .headers
            .generic_parameter_ids()
            .next()
            .map(|_| GenericScopes::default());
        syntax.visit_owned(&mut |node| {
            if cancel.check().is_err() {
                return false;
            }
            if let NodeRef::UseDecl(declaration) = node {
                if let Some(tree) = declaration.tree() {
                    sites.import_tree(&tree, Vec::new(), cancel);
                }
                return false;
            }
            if let Some(offset) = offset {
                let span = node.body_span();
                if offset < span.start || span.end < offset {
                    return false;
                }
            }
            if let Some(receivers) = &mut receivers
                && receivers.visit(node, &mut sites, cancel).is_err()
            {
                return false;
            }
            match node {
                NodeRef::FieldExpr(field) => {
                    sites.expressions.insert(
                        key(field.body_span()),
                        ExpressionSite {
                            reference: field.name().map(|name| name.body_span()),
                            ..Default::default()
                        },
                    );
                }
                NodeRef::PathExpr(path) => {
                    let spans = path_spans(path);
                    // For `m::E::` every authored name is a qualifier. Navigation
                    // resolves those prefixes, including any import aliases.
                    let reference = path.terminal().map(|name| name.body_span());
                    let owner = reference.and_then(|_| spans.iter().rev().nth(1).copied());
                    sites.expressions.insert(
                        key(path.body_span()),
                        ExpressionSite {
                            reference,
                            owner,
                            path: spans,
                            ..Default::default()
                        },
                    );
                    if let Some(arguments) = path.generic_args() {
                        let mut span = arguments.body_span();
                        if let Some(base) = path.path() {
                            span.start = base.body_span().start;
                        }
                        sites.types.insert(key(span), type_site(path.path(), None));
                    }
                }
                NodeRef::CollectionExpr(expr) => {
                    // Applied paths already supply their type site via PathExpr.
                    if let Some(path) = expr.path()
                        && path.generic_args().is_none()
                    {
                        sites
                            .types
                            .insert(key(path.body_span()), type_site(path.path(), None));
                    }
                }
                NodeRef::StructExpr(expr) => {
                    sites.expressions.insert(
                        key(expr.body_span()),
                        ExpressionSite {
                            reference: expr
                                .path()
                                .and_then(|path| path.terminal())
                                .map(|name| name.body_span()),
                            path: expr.path().map(path_spans).unwrap_or_default(),
                            fields: expr
                                .field_list()
                                .fields()
                                .map(|field| field.name().map(|name| name.body_span()))
                                .collect(),
                            ..Default::default()
                        },
                    );
                    if let Some(arguments) = expr.generic_args() {
                        let mut span = arguments.body_span();
                        if let Some(path) = expr.path() {
                            span.start = path.body_span().start;
                        }
                        sites.types.insert(
                            key(span),
                            TypeSite {
                                name: expr
                                    .path()
                                    .and_then(|path| path.path()?.terminal())
                                    .map(|name| name.body_span()),
                                ..Default::default()
                            },
                        );
                    }
                }
                NodeRef::FieldInit(field) if field.is_shorthand() => {
                    if let Some(name) = field.name() {
                        sites.expressions.insert(
                            key(name.body_span()),
                            ExpressionSite {
                                reference: Some(name.body_span()),
                                ..Default::default()
                            },
                        );
                    }
                }
                NodeRef::Pattern(pattern) => {
                    if let Some(path) = pattern.path() {
                        let key = key(pattern.body_span());
                        sites.patterns.insert(key, path_spans(path));
                        for field in pattern.fields() {
                            if cancel.check().is_err() {
                                return false;
                            }
                            if let Some(name) = field.name() {
                                sites
                                    .pattern_labels
                                    .entry(key)
                                    .or_default()
                                    .push(name.body_span());
                            }
                        }
                    } else if let Some(bounds) = pattern.range_bounds() {
                        // Keep left and right in place even for `0..=MAX` or a missing end.
                        let spans = bounds.map(|bound| match bound {
                            Some(PatternBoundView::Path(path)) => Some(path.body_span()),
                            _ => None,
                        });
                        if spans.iter().any(Option::is_some) {
                            sites.range_bounds.insert(key(pattern.body_span()), spans);
                        }
                    }
                }
                NodeRef::Type(ty) => {
                    let site = match ty.view() {
                        TypeView::Named(path) => type_site(Some(path), None),
                        TypeView::Applied(applied) => type_site(applied.path(), None),
                        TypeView::Qualified(qualified) => type_site(None, qualified.member()),
                        _ => return true,
                    };
                    sites.types.insert(key(ty.body_span()), site);
                }
                NodeRef::QualifiedType(ty) => {
                    sites
                        .types
                        .insert(key(ty.body_span()), type_site(None, ty.member()));
                }
                NodeRef::TraitRef(reference) => {
                    sites.types.insert(
                        key(reference.body_span()),
                        type_site(reference.path(), None),
                    );
                }
                _ => {}
            }
            true
        });
        cancel.check()?;
        Ok(sites)
    }

    fn import_tree(
        &mut self,
        tree: &Ast<'_, UseTree>,
        mut base: Vec<(usize, Span)>,
        cancel: &CancellationToken,
    ) {
        if cancel.check().is_err() {
            return;
        }
        if let Some(path) = tree.path() {
            for segment in path.segments() {
                if segment.text().is_some() {
                    base.push((base.len() + 1, segment.body_span()));
                }
            }
        }
        let children = tree.nested_trees().collect::<Vec<_>>();
        if children.is_empty() {
            self.imports.push(base);
        } else {
            for child in children {
                self.import_tree(&child, base.clone(), cancel);
            }
        }
    }

    pub(crate) fn expr_reference_span(&self, id: ExprId) -> Option<Span> {
        self.expressions
            .get(&key(self.lowered.module.expr_span(id)))?
            .reference
    }

    pub(crate) fn expr_owner_span(&self, id: ExprId) -> Option<Span> {
        self.expressions
            .get(&key(self.lowered.module.expr_span(id)))?
            .owner
    }

    pub(crate) fn expr_path_spans(&self, id: ExprId) -> &[Span] {
        let span = self.lowered.module.expr_span(id);
        self.expressions
            .get(&key(span))
            .map_or(&[], |site| &site.path)
    }

    pub(crate) fn struct_field_spans(&self, id: ExprId) -> Option<&[Option<Span>]> {
        Some(
            &self
                .expressions
                .get(&key(self.lowered.module.expr_span(id)))?
                .fields,
        )
    }

    pub(crate) fn place_member_span(&self, id: PlaceId) -> Option<Span> {
        self.expressions
            .get(&key(self.lowered.module.place_span(id)))?
            .reference
    }

    pub(crate) fn place_path_spans(&self, id: PlaceId) -> &[Span] {
        self.expressions
            .get(&key(self.lowered.module.place_span(id)))
            .map_or(&[], |site| &site.path)
    }

    pub(crate) fn pattern_reference_span(&self, id: PatternId) -> Option<Span> {
        let nodes = &self.lowered.module.nodes;
        match nodes.pattern(id).kind {
            // Includes shorthand fields, which have no nested pattern syntax.
            PatternKind::Name { local } => Some(nodes.local_span(local)),
            PatternKind::EnumVariant { path, .. } | PatternKind::Struct { path, .. } => self
                .pattern_path_spans(id)
                .get(path.qualifier().len())
                .copied(),
            _ => None,
        }
    }

    /// Sema omits unknown, absent and duplicate labels. Consume an identity
    /// only when the next written name matches, never by field position.
    pub(crate) fn pattern_fields<'s, 'f: 's>(
        &'s self,
        id: PatternId,
        fields: &'f [DefinitionId],
    ) -> impl Iterator<Item = (Span, &'f DefinitionId)> + 's {
        let mut resolved = fields.iter().peekable();
        let text = self.lowered.source.text();
        self.pattern_labels
            .get(&key(self.lowered.module.pattern_span(id)))
            .into_iter()
            .flatten()
            .filter_map(move |&span| {
                let name = &text[span.start..span.end];
                resolved
                    .next_if(|id| id.name() == Some(name))
                    .map(|id| (span, id))
            })
    }

    pub(crate) fn pattern_path_spans(&self, id: PatternId) -> &[Span] {
        self.patterns
            .get(&key(self.lowered.module.pattern_span(id)))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn range_bound_spans(&self, id: PatternId) -> [Option<Span>; 2] {
        self.range_bounds
            .get(&key(self.lowered.module.pattern_span(id)))
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn type_name_span(&self, id: TypeRefId) -> Option<Span> {
        self.types
            .get(&key(self.lowered.module.type_ref_span(id)))?
            .name
    }

    pub(crate) fn type_path_spans(&self, id: TypeRefId) -> &[Span] {
        let span = self.lowered.module.type_ref_span(id);
        self.types.get(&key(span)).map_or(&[], |site| &site.path)
    }
}
