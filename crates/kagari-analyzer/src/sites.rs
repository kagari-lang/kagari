//! Query-local reference sites projected from the exact retained syntax and HIR origins.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    hir::ids::{ExprId, PatternId, PlaceId, TypeRefId},
    lower::LoweredModule,
};
use kagari_syntax::ast::{
    borrow::Ast,
    item::UseTree,
    misc::{Name, Path},
    module::ModuleSyntax,
    views::TypeView,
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
    types: HashMap<(usize, usize), TypeSite>,
    patterns: HashMap<(usize, usize), Span>,
    pub(crate) imports: Vec<Vec<(usize, Span)>>,
}

fn key(span: Span) -> (usize, usize) {
    (span.start, span.end)
}

fn type_site(path: Option<Ast<'_, Path>>, terminal: Option<Ast<'_, Name>>) -> TypeSite {
    TypeSite {
        name: path
            .and_then(|path| path.segments().last())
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
            types: HashMap::new(),
            patterns: HashMap::new(),
            imports: Vec::new(),
        };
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
                    let path_segments = path
                        .path()
                        .map(|path| path.segments().collect::<Vec<_>>())
                        .unwrap_or_default();
                    let owner = path_segments
                        .get(
                            path_segments
                                .len()
                                .saturating_sub(if path.name().is_some() { 1 } else { 2 }),
                        )
                        .filter(|_| path.name().is_some() || path_segments.len() >= 2)
                        .map(|name| name.body_span());
                    sites.expressions.insert(
                        key(path.body_span()),
                        ExpressionSite {
                            reference: path
                                .name()
                                .or_else(|| path.path()?.segments().last())
                                .or_else(|| path.qualified_type()?.member())
                                .map(|name| name.body_span()),
                            owner,
                            path: path_segments
                                .into_iter()
                                .chain(path.name())
                                .map(|name| name.body_span())
                                .collect(),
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
                                .and_then(|path| {
                                    path.name().or_else(|| path.path()?.segments().last())
                                })
                                .map(|name| name.body_span()),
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
                                    .and_then(|path| path.path()?.segments().last())
                                    .map(|name| name.body_span()),
                                ..Default::default()
                            },
                        );
                    }
                }
                NodeRef::FieldInit(field) if field.value().is_none() => {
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
                    if let Some(name) = pattern
                        .path()
                        .and_then(|path| path.name().or_else(|| path.path()?.segments().last()))
                    {
                        sites
                            .patterns
                            .insert(key(pattern.body_span()), name.body_span());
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
                        TypeSite {
                            name: reference
                                .path()
                                .and_then(|path| path.segments().last())
                                .map(|name| name.body_span()),
                            ..Default::default()
                        },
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

    pub(crate) fn pattern_reference_span(&self, id: PatternId) -> Option<Span> {
        self.patterns
            .get(&key(self.lowered.module.pattern_span(id)))
            .copied()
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
