//! Selects hint subjects before any body is checked.

use crate::ide::{
    annotations::{self, BindingSite},
    inlay_hints::HintKinds,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_sema::db::ModuleView;
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        visit::{ElementRef, NodeRef},
    },
    kind::SyntaxKind,
    parser::ParseLimits,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Subjects {
    pub(super) calls: BTreeMap<(usize, usize), Vec<Argument>>,
    pub(super) bindings: Vec<BindingSite>,
    pub(super) closure_parameters: BTreeSet<(usize, usize)>,
    pub(super) receivers: BTreeSet<(usize, usize)>,
}

pub(super) struct Argument {
    pub(super) index: usize,
    pub(super) offset: usize,
}

impl Subjects {
    pub(super) fn includes_local(&self, span: Span) -> bool {
        // Declaration patterns are disjoint and visited in source order.
        let index = self
            .bindings
            .partition_point(|site| site.pattern.end < span.end);
        self.bindings
            .get(index)
            .is_some_and(|site| site.pattern.start <= span.start)
            || self.closure_parameters.contains(&(span.start, span.end))
    }
}

pub(super) fn gather(
    module: ModuleView<'_>,
    viewport: Span,
    kinds: HintKinds,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Subjects>, Cancelled> {
    let syntax = module.syntax();
    let mut collector = Collector {
        viewport,
        kinds,
        text: module.source().text(),
        cancel,
        bodies: BTreeMap::new(),
    };
    collector.visit(
        NodeRef::ModuleBody(syntax.body()),
        None,
        annotations::limits(module),
    )?;
    Ok(collector.bodies)
}

pub(super) fn overlap(left: Span, right: Span) -> bool {
    left.start < right.end && right.start < left.end
}

pub(super) fn contains_point(span: Span, offset: usize) -> bool {
    span.start <= offset && offset < span.end
}

struct Collector<'a> {
    viewport: Span,
    kinds: HintKinds,
    text: &'a str,
    cancel: &'a CancellationToken,
    bodies: BTreeMap<usize, Subjects>,
}

impl Collector<'_> {
    fn visit(
        &mut self,
        node: NodeRef<'_>,
        inherited: Option<usize>,
        limits: ParseLimits,
    ) -> Result<(), Cancelled> {
        self.cancel.check()?;
        if !overlap(node.body_span(), self.viewport) || matches!(node, NodeRef::ModuleDef(_)) {
            return Ok(());
        }
        let limits = annotations::inside(limits, node);
        let owner = match node {
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::ConstDef(_)
            | NodeRef::StaticDef(_) => node.declaration_name().map(|name| name.body_span().start),
            _ => inherited,
        };
        if let Some(owner) = owner {
            self.add(node, owner, limits)?;
        }
        for next in node.children() {
            self.visit(next, owner, limits)?;
        }
        Ok(())
    }

    fn add(
        &mut self,
        node: NodeRef<'_>,
        owner: usize,
        limits: ParseLimits,
    ) -> Result<(), Cancelled> {
        match node {
            NodeRef::CallExpr(call) if self.kinds.parameter_names => {
                // HIR erases parentheses and can compact a missing argument.
                // Keep visible syntax positions and reject uncertain pairing.
                let mut args = call.args();
                let mut visible = Vec::new();
                for (index, entry) in call.data().arguments.entries.iter().enumerate() {
                    self.cancel.check()?;
                    if entry.element.as_ref().is_none()
                        || entry
                            .separator
                            .as_ref()
                            .is_some_and(|comma| comma.as_ref().is_none())
                    {
                        return Ok(());
                    }
                    let offset = args.next().expect("present argument").body_span().start;
                    if contains_point(self.viewport, offset) {
                        visible.push(Argument { index, offset });
                    }
                }
                if !visible.is_empty() {
                    let span = call.body_span();
                    self.bodies
                        .entry(owner)
                        .or_default()
                        .calls
                        .insert((span.start, span.end), visible);
                }
            }
            NodeRef::BindingStmt(binding)
                if self.kinds.binding_types && binding.data().annotation.is_none() =>
            {
                if let Some(pattern) = binding.pattern()
                    && pattern.body_span().start < self.viewport.end
                    && self.viewport.start <= pattern.body_span().end
                {
                    self.bodies
                        .entry(owner)
                        .or_default()
                        .bindings
                        .push(BindingSite::new(pattern.body_span(), limits));
                }
            }
            NodeRef::ClosureParam(param)
                if self.kinds.closure_parameter_types && param.data().annotation.is_none() =>
            {
                if let Some(name) = param.name() {
                    let span = name.body_span();
                    if contains_point(self.viewport, span.end) {
                        self.bodies
                            .entry(owner)
                            .or_default()
                            .closure_parameters
                            .insert((span.start, span.end));
                    }
                }
            }
            _ if self.kinds.chained_types => self.chain(node, owner),
            _ => {}
        }
        Ok(())
    }

    fn chain(&mut self, node: NodeRef<'_>, owner: usize) {
        let (receiver, punctuation) = match node {
            NodeRef::FieldExpr(expr) => (expr.receiver(), SyntaxKind::Dot),
            NodeRef::IndexExpr(expr) => (expr.receiver(), SyntaxKind::LBracket),
            NodeRef::AwaitExpr(expr) => (expr.expr(), SyntaxKind::Dot),
            _ => return,
        };
        let Some(receiver) = receiver else { return };
        let span = receiver.body_span();
        if !contains_point(self.viewport, span.end) {
            return;
        }
        let separator = node
            .elements()
            .into_iter()
            .find_map(|element| match element {
                ElementRef::Token(token)
                    if token.kind() == punctuation && token.span().start >= span.end =>
                {
                    Some(token.span().start)
                }
                _ => None,
            });
        if separator.is_some_and(|at| self.text[span.end..at].contains(['\r', '\n'])) {
            self.bodies
                .entry(owner)
                .or_default()
                .receivers
                .insert((span.start, span.end));
        }
    }
}
