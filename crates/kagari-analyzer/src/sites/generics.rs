//! Lexical owners of generic parameters in the retained syntax.

use super::SourceSites;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{ExprId, GenericParamId, TypeRefId},
};
use kagari_sema::{
    declarations::{Declaration, Declarations},
    typeck::table::{CallTarget, ResolvedTypeTarget, TypeTable},
};
use kagari_syntax::ast::{
    borrow::Ast,
    misc::{GenericParamList, Name},
    visit::NodeRef,
};
use kagari_types::ty::TyKind;
use std::collections::HashMap;

/// A named local function owns its own generic environment. A method,
/// unlike a local function, also sees its trait or impl parameters.
pub(crate) fn starts_generic_scope(node: NodeRef<'_>) -> bool {
    matches!(
        node,
        NodeRef::ModuleBody(_) | NodeRef::FnDef(_) | NodeRef::StaticDef(_)
    )
}

pub(crate) fn type_parameters(node: NodeRef<'_>) -> Option<Ast<'_, GenericParamList>> {
    match node {
        NodeRef::FnDef(node) => node.generic_params(),
        NodeRef::MethodDef(node) => node.generic_params(),
        NodeRef::StructDef(node) => node.generic_params(),
        NodeRef::EnumDef(node) => node.generic_params(),
        NodeRef::TraitDef(node) => node.generic_params(),
        NodeRef::ImplBlock(node) => node.generic_params(),
        NodeRef::TypeAlias(node) => node.generic_params(),
        NodeRef::NativeTypeDef(node) => node.generic_params(),
        NodeRef::AssociatedType(node) => node.generic_params(),
        _ => None,
    }
}

/// Only a two-segment path can have an implicit generic receiver.
pub(crate) fn receiver(node: NodeRef<'_>) -> Option<Ast<'_, Name>> {
    let NodeRef::Path(path) = node else {
        return None;
    };
    let mut segments = path.segments();
    let first = segments.next()?;
    segments.next()?;
    segments.next().is_none().then_some(first)
}

struct Frame<'a> {
    end: usize,
    reset: bool,
    parameters: Option<Ast<'a, GenericParamList>>,
    names: HashMap<&'a str, Span>,
}

/// Scoped to one ordered traversal. Read a parameter list once, only
/// if a lookup enters this scope, and drop it when leaving the owner.
#[derive(Default)]
pub(crate) struct GenericScopes<'a> {
    frames: Vec<Frame<'a>>,
    declarations: HashMap<usize, GenericParamId>,
}

impl<'a> GenericScopes<'a> {
    pub(crate) fn enter(&mut self, node: NodeRef<'a>) {
        let reset = starts_generic_scope(node);
        let parameters = type_parameters(node);
        if reset || parameters.is_some() {
            let span = node.body_span();
            self.leave_before(span.start);
            self.frames.push(Frame {
                end: span.end,
                reset,
                parameters,
                names: HashMap::new(),
            });
        }
    }

    fn leave_before(&mut self, start: usize) {
        while self.frames.last().is_some_and(|frame| frame.end <= start) {
            self.frames.pop();
        }
    }

    pub(crate) fn binding(
        &mut self,
        offset: usize,
        spelling: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Span>, Cancelled> {
        self.leave_before(offset);
        for frame in self.frames.iter_mut().rev() {
            if let Some(list) = frame.parameters.take() {
                for param in list.params() {
                    cancel.check()?;
                    if let Some(name) = param.name() {
                        frame.names.insert(name.source_text(), name.body_span());
                    }
                }
            }
            if let Some(&binder) = frame.names.get(spelling) {
                return Ok(Some(binder));
            }
            if frame.reset {
                break;
            }
        }
        Ok(None)
    }

    // A lexical match is a candidate until confirmed by the checked operation.
    pub(super) fn visit(
        &mut self,
        node: NodeRef<'a>,
        sites: &mut SourceSites<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.enter(node);
        let Some(first) = receiver(node) else {
            return Ok(());
        };
        let binder = self.binding(first.body_span().start, first.source_text(), cancel)?;
        if let Some(binder) = binder {
            let module = &sites.lowered.module;
            if self.declarations.is_empty() {
                for id in module.headers.generic_parameter_ids() {
                    cancel.check()?;
                    if let Some(span) = module.generic_parameter_site(id).name {
                        self.declarations.insert(span.start, id);
                    }
                }
            }
            if let Some(&id) = self.declarations.get(&binder.start) {
                sites.generic_receivers.insert(first.body_span().start, id);
            }
        }
        Ok(())
    }
}

impl SourceSites<'_> {
    fn generic_receiver<'d>(
        &self,
        spans: &[Span],
        declarations: &'d Declarations,
    ) -> Option<(Span, &'d Declaration)> {
        let &[head, _] = spans else {
            return None;
        };
        let &id = self.generic_receivers.get(&head.start)?;
        Some((head, declarations.generic_parameter(id)?))
    }

    /// A projection can already have been normalized by a bound equality.
    /// Use the selected member, not the resulting type, to admit its head.
    pub(crate) fn generic_type_receiver<'d>(
        &self,
        id: TypeRefId,
        target: &ResolvedTypeTarget,
        declarations: &'d Declarations,
    ) -> Option<(Span, &'d Declaration)> {
        if !matches!(target, ResolvedTypeTarget::AssociatedType(_)) {
            return None;
        }
        self.generic_receiver(self.type_path_spans(id), declarations)
    }

    pub(crate) fn generic_expr_receiver<'d>(
        &self,
        id: ExprId,
        kind: &ExprKind<'_>,
        table: &TypeTable,
        declarations: &'d Declarations,
    ) -> Option<(Span, &'d Declaration)> {
        if self.generic_receivers.is_empty() {
            return None;
        }
        match *kind {
            ExprKind::Name { .. } => {
                let site = self.generic_receiver(self.expr_path_spans(id), declarations)?;
                matches!(
                    table.associated_const(id)?.receiver.kind(),
                    TyKind::Parameter(_)
                )
                .then_some(site)
            }
            ExprKind::Call { callee, .. } => {
                let site = self.generic_receiver(self.expr_path_spans(callee), declarations)?;
                let call = table.call_resolution(id)?;
                (call.receiver.is_none() && matches!(call.target, CallTarget::TraitMethod { .. }))
                    .then_some(site)
            }
            _ => None,
        }
    }
}
