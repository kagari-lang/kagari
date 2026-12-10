//! Semantic diagnostic payloads anchored to the source maps of the owning snapshot.

use crate::DiagnosticBuffer;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    hir::{
        attribute::AssociatedOwner,
        ids::{
            BodyOwner, ExprId, FieldId, GenericParamId, HirOwner, ParamId, TypeRefId, VariantId,
        },
        item::{Item, Module},
        nodes::{BodyRoot, BodySourceKind},
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind, Severity};
use smallvec::SmallVec;

/// A diagnostic retains exact offsets relative to its anchor, including a missing span.
/// Offsets preserve token precision when the node's range is wider than the diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchoredDiagnostic<A> {
    pub anchor: A,
    pub severity: Severity,
    pub kind: DiagnosticKind,
    range: DiagnosticRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiagnosticRange {
    Missing,
    Whole,
    Within { start: usize, end: usize },
}

impl<A> AnchoredDiagnostic<A> {
    fn new(anchor: A, site: Span, diagnostic: &Diagnostic) -> Self {
        let range = match diagnostic.span {
            None => DiagnosticRange::Missing,
            Some(span) if span == site => DiagnosticRange::Whole,
            Some(span) => {
                debug_assert!(contains(site, span));
                DiagnosticRange::Within {
                    start: span.start - site.start,
                    end: span.end - site.start,
                }
            }
        };
        Self {
            anchor,
            severity: diagnostic.severity,
            kind: diagnostic.kind.clone(),
            range,
        }
    }

    fn at(&self, site: Option<Span>) -> Diagnostic {
        let span = site.and_then(|site| match self.range {
            DiagnosticRange::Missing => None,
            DiagnosticRange::Whole => Some(site),
            DiagnosticRange::Within { start, end } => (end <= site.end - site.start)
                .then(|| Span::new(site.start + start, site.start + end)),
        });
        Diagnostic {
            severity: self.severity,
            kind: self.kind.clone(),
            span,
        }
    }
}

/// A declaration-stage source location, keyed by the matching lowering's headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAnchor {
    Item(Item),
    Field(FieldId),
    Variant(VariantId),
    Parameter(ParamId),
    GenericParameter(GenericParamId),
    AssociatedType(AssociatedOwner, usize),
    AssociatedConst(AssociatedOwner, usize),
    TypeRef(TypeRefId),
    ModuleRoot,
}

impl ItemAnchor {
    fn span(self, lowered: &LoweredModule) -> Option<Span> {
        let module = &lowered.module;
        Some(match self {
            Self::Item(id) => module.item_site(id).full,
            Self::Field(id) => module.field_site(id).full,
            Self::Variant(id) => module.variant_site(id).full,
            Self::Parameter(id) => module.parameter_site(id).full,
            Self::GenericParameter(id) => module.generic_parameter_site(id).full,
            Self::AssociatedType(owner, slot) => module.associated_type_site(owner, slot).full,
            Self::AssociatedConst(owner, slot) => module.associated_const_site(owner, slot).full,
            Self::TypeRef(id) => module.type_ref_span(id),
            Self::ModuleRoot => Span::new(0, lowered.source.text().len()),
        })
    }
}

impl AnchoredDiagnostic<ItemAnchor> {
    /// Projects a signature diagnostic using the result's matching lowering.
    pub fn project(&self, lowered: &LoweredModule) -> Diagnostic {
        self.at(self.anchor.span(lowered))
    }
}

/// Source range within an executable owner. Slot numbers do not identify a lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyAnchor {
    Node { kind: BodySourceKind, slot: u32 },
    BodyRoot,
    OwnerHeader,
}

impl AnchoredDiagnostic<BodyAnchor> {
    /// Projects against an active body with the same checked source structure.
    pub fn project(&self, module: &Module, owner: BodyOwner) -> Diagnostic {
        self.at(self.body_site(module, owner))
    }

    pub(super) fn body_site(&self, module: &Module, owner: BodyOwner) -> Option<Span> {
        match self.anchor {
            BodyAnchor::Node { kind, slot } => {
                module.nodes.body_source_span(owner, kind, slot as usize)
            }
            BodyAnchor::BodyRoot => body_root(module, owner),
            BodyAnchor::OwnerHeader => Some(module.item_site(owner_item(owner)).full),
        }
    }
}

pub(crate) fn anchor_items(
    lowered: &LoweredModule,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<SmallVec<[AnchoredDiagnostic<ItemAnchor>; 4]>, Cancelled> {
    if diagnostics.is_empty() {
        return Ok(SmallVec::new());
    }
    let module = &lowered.module;
    let headers = &module.headers;
    let mut sites = Vec::new();
    for (id, span) in module
        .nodes
        .type_ref_sites()
        .take_while(|(id, _)| id.owner() == HirOwner::Declaration)
    {
        cancel.check()?;
        sites.push((ItemAnchor::TypeRef(id), span));
    }
    let declarations = headers
        .items
        .iter()
        .copied()
        .chain(headers.functions.iter().map(|f| Item::Function(f.id)));
    for item in declarations {
        cancel.check()?;
        sites.push((ItemAnchor::Item(item), module.item_site(item).full));
    }
    for id in headers
        .structs
        .iter()
        .flat_map(|item| &item.fields)
        .chain(headers.native_types.iter().flat_map(|item| &item.fields))
        .map(|field| field.id)
    {
        cancel.check()?;
        sites.push((ItemAnchor::Field(id), module.field_site(id).full));
    }
    for id in headers
        .enums
        .iter()
        .flat_map(|item| &item.variants)
        .map(|variant| variant.id)
    {
        cancel.check()?;
        sites.push((ItemAnchor::Variant(id), module.variant_site(id).full));
    }
    for param in headers.functions.iter().flat_map(|f| &f.params) {
        cancel.check()?;
        sites.push((
            ItemAnchor::Parameter(param.id),
            module.parameter_site(param.id).full,
        ));
    }
    for id in headers.generic_parameter_ids() {
        cancel.check()?;
        sites.push((
            ItemAnchor::GenericParameter(id),
            module.generic_parameter_site(id).full,
        ));
    }
    for (owner, types, consts) in headers
        .traits
        .iter()
        .map(|item| {
            (
                AssociatedOwner::Trait(item.id),
                item.associated_types.len(),
                item.associated_consts.len(),
            )
        })
        .chain(headers.impls.iter().map(|item| {
            (
                AssociatedOwner::Impl(item.id),
                item.associated_types.len(),
                item.associated_consts.len(),
            )
        }))
    {
        for slot in 0..types {
            cancel.check()?;
            sites.push((
                ItemAnchor::AssociatedType(owner, slot),
                module.associated_type_site(owner, slot).full,
            ));
        }
        for slot in 0..consts {
            cancel.check()?;
            sites.push((
                ItemAnchor::AssociatedConst(owner, slot),
                module.associated_const_site(owner, slot).full,
            ));
        }
    }
    let fallback = (
        ItemAnchor::ModuleRoot,
        Span::new(0, lowered.source.text().len()),
    );
    diagnostics
        .iter_mut()
        .map(|diagnostic| {
            let (anchor, site) = closest(&sites, diagnostic.span, cancel)?.unwrap_or(fallback);
            let anchored = AnchoredDiagnostic::new(anchor, site, diagnostic);
            *diagnostic = anchored.project(lowered);
            Ok(anchored)
        })
        .collect()
}

/// Use the constant's authored site when an initializer expression has no source extent.
pub(super) fn expr_diagnostic_span(module: &Module, expr: ExprId) -> Span {
    let span = module.expr_span(expr);
    if span.start == span.end
        && let HirOwner::Body(BodyOwner::Const(id)) = expr.owner()
    {
        module.item_site(Item::Const(id)).name_or_full()
    } else {
        span
    }
}

pub(super) fn owner_item(owner: BodyOwner) -> Item {
    match owner {
        BodyOwner::Function(id) => Item::Function(id),
        BodyOwner::Const(id) => Item::Const(id),
        BodyOwner::Static(id) => Item::Static(id),
    }
}

fn body_root(module: &Module, owner: BodyOwner) -> Option<Span> {
    Some(match module.nodes.body_root(owner)? {
        BodyRoot::Block(id) => module.block_span(id),
        BodyRoot::Expr(id) => module.expr_span(id),
    })
}

pub(super) fn anchor_body(
    module: &Module,
    owner: BodyOwner,
    diagnostics: &mut [Diagnostic],
    cancel: &CancellationToken,
) -> Result<SmallVec<[AnchoredDiagnostic<BodyAnchor>; 4]>, Cancelled> {
    if diagnostics.is_empty() {
        return Ok(SmallVec::new());
    }
    let mut sites = Vec::new();
    for (kind, slot, span) in module.nodes.body_source_sites(owner) {
        cancel.check()?;
        let slot = u32::try_from(slot).expect("HIR body source slot fits u32");
        sites.push((BodyAnchor::Node { kind, slot }, span));
    }
    if let Some(root) = body_root(module, owner) {
        sites.push((BodyAnchor::BodyRoot, root));
    }
    let header = module.item_site(owner_item(owner)).full;
    let mut anchored = SmallVec::new();
    for diagnostic in diagnostics {
        let location = closest(&sites, diagnostic.span, cancel)?.or_else(|| {
            diagnostic
                .span
                .is_none_or(|span| contains(header, span))
                .then_some((BodyAnchor::OwnerHeader, header))
        });
        // Diagnostics outside the body owner's source extent stay at module level.
        if let Some((anchor, site)) = location {
            let diagnostic_anchor = AnchoredDiagnostic::new(anchor, site, diagnostic);
            *diagnostic = diagnostic_anchor.project(module, owner);
            anchored.push(diagnostic_anchor);
        }
    }
    Ok(anchored)
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn closest<A: Copy>(
    sites: &[(A, Span)],
    target: Option<Span>,
    cancel: &CancellationToken,
) -> Result<Option<(A, Span)>, Cancelled> {
    let Some(target) = target else {
        return Ok(None);
    };
    let mut best = None;
    let mut width = usize::MAX;
    for (index, &(anchor, span)) in sites.iter().enumerate() {
        if index % 64 == 0 {
            cancel.check()?;
        }
        if !contains(span, target) {
            continue;
        }
        let candidate = span.end - span.start;
        if candidate < width {
            best = Some((anchor, span));
            width = candidate;
            if span == target {
                break;
            }
        }
    }
    Ok(best)
}
