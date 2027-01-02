//! Compare the initializer and the consumer with a typed hole at the same
//! evaluation slot. Successful type checking alone does not establish equality.

use super::{Change, Origin, Site, binding_type, inline::sole_read};
use crate::{
    file::{FileFacts, FileQueries},
    ide::{
        code_actions::recheck,
        imports::SourceEdit,
        type_origins::{TypeOrigins, TypeTargets},
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::{
    expr::{
        ExprKind,
        ops::{BinaryOp, PrefixOp},
    },
    ids::{BodyOwner, ExprId, TypeRefId},
    nodes::BodyRoot,
    pattern::PatternKind,
    stmt::StmtKind,
};
use kagari_sema::{
    aggregates::{CatalogView, implementations::ImplementationSearchLimits},
    db::ProjectView,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds,
        table::{CallTarget, ResolvedCall, ResolvedTypeTarget},
    },
};
use kagari_syntax::ast::borrow::AstNode;
use kagari_types::ty::{NominalTy, Ty};
use std::{
    collections::BTreeMap,
    mem::{Discriminant, discriminant},
    ops::Range,
};

const MAX_NODES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::ide::code_actions) struct Evidence {
    expression: Fragment,
    destination: Fragment,
    consumer: Consumer,
    statements: usize,
    tail: bool,
    // Physical origins distinguish providers with the same canonical ID. Only
    // capture these on the original side: a draft has a new physical revision.
    origins: Vec<Option<Origin>>,
    type_sources: TypeOrigins<Origin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Consumer {
    Binding(Ty),
    Return(Ty),
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub(in crate::ide::code_actions) struct Fragment {
    nodes: Vec<(Ty, Kind, Option<Box<Call>>)>,
    references: Vec<(Ty, Option<TypeTarget>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TypeTarget {
    Source(DefinitionId),
    Associated(DefinitionId),
    Generic(DefinitionId, usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Hole,
    Literal,
    Binding(Range<usize>, bool),
    Item(DefinitionId),
    Prefix(Discriminant<PrefixOp>),
    Binary(Discriminant<BinaryOp>),
    Cast,
    Field(DefinitionId),
    Call(usize),
    Index,
    Tuple(usize),
    Array(usize),
    String(usize),
    Format(bool),
    Struct(DefinitionId, Vec<DefinitionId>, Vec<DefinitionId>, bool),
    Variant(DefinitionId, Option<Vec<usize>>),
    Return(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Call {
    target: DefinitionId,
    receiver: bool,
    arguments: Vec<Ty>,
    parameters: Vec<Ty>,
    result: Ty,
    interface: Option<NominalTy>,
    implementation: Option<(DefinitionId, Vec<Ty>, DefinitionId)>,
}

pub(super) fn checked(
    view: &ProjectView,
    file: &FileQueries<'_>,
    site: &Site<'_>,
    change: &Change<'_>,
    cancel: &CancellationToken,
) -> Option<Evidence> {
    let physical = file.module.source().origin_id();
    let text = view.physical_sources().file(physical)?.text();
    if text.len() > recheck::DOCUMENT_BYTES {
        return None;
    }
    let mut targets = TypeTargets::new(cancel);
    let mut before = capture(file, site, change, Some(&mut targets), cancel)?;
    let mut drafts = recheck::prepare(view, physical, cancel)?;
    let function = |f: &FileQueries<'_>| {
        let BodyOwner::Function(id) = f.body_owner()? else {
            return None;
        };
        f.facts()
            .declarations
            .definition(ResolvedName::Function(id))
            .cloned()
    };
    // A later read can constrain even an unannotated val, e.g. in
    // `val wide: i64 = identity(3)`. Check a discarded copy before the
    // original binding/consumer so neither its name nor its context leaks in.
    {
        let (at, index) = match &site.declaration {
            Some(decl) => (decl.binding.body_span().start, decl.index),
            None => (
                site.anchor.body_span().start,
                site.statement.unwrap_or(before.statements),
            ),
        };
        let span = change.value.0.body_span();
        let value = text.get(span.start..span.end)?;
        let probe = SourceEdit {
            span: Span::new(at, at),
            text: format!("val _ = {value}; "),
        };
        let draft = drafts.edited(&[probe])?;
        let body = recheck::body(&draft, physical, site.block.start, cancel)?;
        let isolated = body.queries(cancel);
        let owner = isolated.body_owner()?;
        let hir = &isolated.facts().lowered.module;
        let BodyRoot::Block(block) = hir.nodes.body_root(owner)? else {
            return None;
        };
        let stmt = hir.block(block).statements().nth(index)?;
        let StmtKind::Binding {
            pattern,
            initializer,
            ty: None,
            ..
        } = hir.stmt(stmt).kind
        else {
            return None;
        };
        if function(file)? != function(&isolated)?
            || hir.stmt_span(stmt).start != at
            || !matches!(hir.pattern(pattern).kind, PatternKind::Wildcard)
            || Proof::new(&isolated, hir.expr_span(initializer), None, cancel)?
                .fragment(initializer, None)?
                != before.expression
        {
            return None;
        }
    }
    let draft = drafts.edited(&change.edits)?;
    let body = recheck::body(&draft, physical, site.block.start, cancel)?;
    let updated = body.queries(cancel);
    if function(file)? != function(&updated)?
        || before != capture(&updated, site, change, None, cancel)?
    {
        return None;
    }

    if let Consumer::Binding(ty) | Consumer::Return(ty) = &before.consumer {
        targets.record(ty)?;
    }
    for fragment in [&before.expression, &before.destination] {
        fragment.origins(view, &mut before.origins, &mut targets, cancel)?;
    }
    before.type_sources = targets.origins(view, Origin)?;
    Some(before)
}

impl Fragment {
    pub(in crate::ide::code_actions) fn origins(
        &self,
        view: &ProjectView,
        origins: &mut Vec<Option<Origin>>,
        targets: &mut TypeTargets<'_>,
        cancel: &CancellationToken,
    ) -> Option<()> {
        for (ty, kind, call) in &self.nodes {
            cancel.check().ok()?;
            targets.record(ty)?;
            let mut origin = |id: &DefinitionId| {
                let location = view
                    .declaration(&DeclarationId::Definition(id.clone()))
                    .map(|d| d.origin);
                origins.push(location.map(Origin));
            };
            match kind {
                Kind::Item(id) | Kind::Field(id) | Kind::Struct(id, ..) | Kind::Variant(id, _) => {
                    origin(id)
                }
                _ => (),
            }
            if let Some(call) = call {
                origin(&call.target);
                targets.record(&call.result)?;
                for ty in call.arguments.iter().chain(&call.parameters) {
                    targets.record(ty)?;
                }
                if let Some(interface) = &call.interface {
                    targets.record(interface)?;
                }
                if let Some((id, args, method)) = &call.implementation {
                    for ty in args {
                        targets.record(ty)?;
                    }
                    origin(method);
                    let location = view
                        .module_by_identity(id.module())?
                        .implementation_location(id)?;
                    origins.push(Some(Origin(location)));
                }
            }
        }
        Some(())
    }

    /// Compare copied blocks in the original physical coordinate system.
    pub(in crate::ide::code_actions) fn relocate(
        &mut self,
        map: impl Fn(&Range<usize>) -> Option<Range<usize>>,
    ) -> Option<()> {
        for (_, kind, _) in &mut self.nodes {
            if let Kind::Binding(range, _) = kind {
                *range = map(range)?;
            }
        }
        Some(())
    }

    pub(in crate::ide::code_actions) fn comparison(&mut self, original: BinaryOp) -> Option<()> {
        let (_, Kind::Binary(op), _) = self.nodes.first_mut()? else {
            return None;
        };
        *op = discriminant(&original);
        Some(())
    }
}

fn capture(
    file: &FileQueries<'_>,
    site: &Site<'_>,
    change: &Change<'_>,
    original_targets: Option<&mut TypeTargets<'_>>,
    cancel: &CancellationToken,
) -> Option<Evidence> {
    let edited = original_targets.is_none();
    let facts = file.facts();
    let owner @ BodyOwner::Function(function) = file.body_owner()? else {
        return None;
    };
    let hir = &facts.lowered.module;
    let table = facts.typed.type_table();
    let BodyRoot::Block(root) = hir.nodes.body_root(owner)? else {
        return None;
    };
    if hir.block_span(root).start != site.block.start {
        return None;
    }
    let block = hir.block(root);
    let inline = change.binding.is_some();
    let bound = inline != edited;
    let statements = block.statements().len().checked_sub(usize::from(bound))?;
    let index = match site.statement {
        Some(index) => index.checked_sub(usize::from(inline))?,
        None => statements,
    };
    let (root, consumer) = if site.statement.is_some() {
        let stmt = block
            .statements()
            .nth(index.checked_add(usize::from(bound))?)?;
        match hir.stmt(stmt).kind {
            StmtKind::Binding {
                initializer,
                pattern,
                else_block: None,
                writeability,
                ..
            } if writeability.is_val() => {
                let PatternKind::Name { local } = hir.pattern(pattern).kind else {
                    return None;
                };
                if facts.names.pattern_constructor(pattern).is_some() {
                    return None;
                }
                (initializer, Consumer::Binding(table.local_type(local)?))
            }
            StmtKind::Expr(expr) => (expr, Consumer::Value),
            _ => return None,
        }
    } else {
        (block.tail_expr()?, Consumer::Value)
    };
    let (root, consumer) = if let ExprKind::Return(Some(value)) = hir.expr(root).kind {
        (
            value,
            Consumer::Return(
                facts
                    .typed
                    .signatures()
                    .function(function)?
                    .return_type
                    .clone(),
            ),
        )
    } else {
        (root, consumer)
    };
    let hole = change
        .path
        .edges
        .iter()
        .try_fold(root, |id, edge| edge.child(facts, id))?;
    let value = if bound {
        let stmt = block.statements().nth(index)?;
        let StmtKind::Binding {
            initializer,
            pattern,
            writeability,
            ty: None,
            else_block: None,
        } = hir.stmt(stmt).kind
        else {
            return None;
        };
        let PatternKind::Name { local } = hir.pattern(pattern).kind else {
            return None;
        };
        if !writeability.is_val()
            || facts.names.pattern_constructor(pattern).is_some()
            || sole_read(facts, owner, local, cancel)? != hole
        {
            return None;
        }
        binding_type(facts, local, initializer, hole)?;
        initializer
    } else {
        hole
    };
    if !edited && (value != change.value.1 || hole != change.path.id) {
        return None;
    }
    // A written consumer annotation is outside the expression fragments. The
    // draft only needs the initializer and consumer in its own coordinates.
    let anchor = if edited {
        hir.expr_span(root)
    } else {
        site.anchor.body_span()
    };
    let region = Span::new(anchor.start.min(hir.expr_span(value).start), anchor.end);
    let mut proof = Proof::new(file, region, original_targets, cancel)?;
    let expression = proof.fragment(value, None)?;
    let destination = proof.fragment(root, Some(hole))?;
    Some(Evidence {
        expression,
        destination,
        consumer,
        statements,
        tail: block.tail_expr().is_some(),
        origins: Vec::new(),
        type_sources: Vec::new(),
    })
}

pub(in crate::ide::code_actions) struct Proof<'a> {
    facts: FileFacts<'a>,
    catalog: CatalogView<'a>,
    bounds: GenericBounds,
    type_sites: BTreeMap<(usize, usize), TypeRefId>,
    cancel: &'a CancellationToken,
    remaining: usize,
}

impl<'a> Proof<'a> {
    pub(in crate::ide::code_actions) fn new(
        file: &'a FileQueries<'_>,
        region: Span,
        mut original_targets: Option<&mut TypeTargets<'_>>,
        cancel: &'a CancellationToken,
    ) -> Option<Self> {
        let owner = file.body_owner()?;
        let facts = file.facts();
        let catalog = facts.aggregates.scope(cancel).ok()?;
        let bounds = file.body_assumptions(owner, &catalog, cancel).ok()??;
        // Index only this rewrite in this lowering. Nested references may
        // share a start, and swapped branches are visited out of source order.
        let mut type_sites = BTreeMap::new();
        for (id, span) in facts.lowered.module.nodes.body_type_ref_sites(owner) {
            cancel.check().ok()?;
            if region.start <= span.start && span.end <= region.end {
                type_sites.insert((span.start, id.index()), id);
                if let Some(targets) = &mut original_targets {
                    targets.reference(facts.typed.type_table().type_ref(id)?)?;
                }
            }
        }
        Some(Self {
            facts,
            type_sites,
            catalog,
            bounds,
            cancel,
            remaining: MAX_NODES,
        })
    }

    fn fragment(&mut self, root: ExprId, hole: Option<ExprId>) -> Option<Fragment> {
        self.capture(root, hole, false)
    }

    /// Rewrites preserve the entire control-flow region, unlike moving a value
    /// into an independent initializer. Its returns and constructors stay put.
    pub(in crate::ide::code_actions) fn copied(&mut self, root: ExprId) -> Option<Fragment> {
        self.capture(root, None, true)
    }

    fn capture(&mut self, root: ExprId, hole: Option<ExprId>, copied: bool) -> Option<Fragment> {
        let hir = &self.facts.lowered.module;
        let table = self.facts.typed.type_table();
        let mut fragment = Fragment::default();
        let mut pending = vec![root];
        let mut found = false;
        while let Some(id) = pending.pop() {
            self.cancel.check().ok()?;
            self.remaining = self.remaining.checked_sub(1)?;
            let ty = table.expr_type(id)?;
            if ty.is_unresolved()
                || (!copied && ty.is_never())
                || table.interface_coercion(id).is_some()
                || table.callable_coercion(id).is_some()
                || table.method_template(id).is_some()
                || table.associated_const(id).is_some()
            {
                return None;
            }
            if Some(id) == hole {
                found = true;
                fragment.nodes.push((ty, Kind::Hole, None));
                continue;
            }
            let call = table.call_resolution(id);
            let kind = match hir.expr(id).kind {
                ExprKind::Literal(_) => Kind::Literal,
                ExprKind::Return(value) if copied => {
                    pending.extend(value);
                    Kind::Return(value.is_some())
                }
                expr if copied && table.enum_constructor(id).is_some() => {
                    let constructor = table.enum_constructor(id)?;
                    match expr {
                        ExprKind::Name { .. } => (),
                        ExprKind::Call { args, .. } if args.len() <= self.remaining => {
                            pending.extend(args.iter().rev())
                        }
                        ExprKind::StructInit {
                            fields, base: None, ..
                        } if fields.len() <= self.remaining => {
                            pending.extend(fields.iter().rev().map(|field| field.value))
                        }
                        _ => return None,
                    }
                    Kind::Variant(
                        constructor.variant.clone()?,
                        constructor.field_slots.clone(),
                    )
                }
                ExprKind::Name { .. } => match self.facts.names.expr_resolution(id)? {
                    name @ (ResolvedName::Local(_) | ResolvedName::Param(_)) => {
                        let binding = self.facts.names.binding(&name)?;
                        let range = self.facts.declarations.target(name)?.origin.range;
                        Kind::Binding(range.start..range.end, binding.writeability.is_val())
                    }
                    ResolvedName::Definition(id) | ResolvedName::UnitConstructor(id) => {
                        Kind::Item(id)
                    }
                    name => Kind::Item(self.facts.declarations.definition(name)?.clone()),
                },
                ExprKind::Prefix { op, expr } => {
                    pending.push(expr);
                    Kind::Prefix(discriminant(&op))
                }
                ExprKind::Cast { expr, .. } => {
                    pending.push(expr);
                    Kind::Cast
                }
                ExprKind::Binary { lhs, op, rhs } => {
                    pending.extend([rhs, lhs]);
                    Kind::Binary(discriminant(&op))
                }
                ExprKind::Field { receiver, .. } => {
                    pending.push(receiver);
                    Kind::Field(table.expr_field(id)?.clone())
                }
                ExprKind::Call { args, .. } if args.len() <= self.remaining => {
                    pending.extend(args.iter().rev());
                    pending.extend(call.as_ref()?.receiver);
                    Kind::Call(args.len())
                }
                ExprKind::Index { receiver, index } => {
                    pending.extend([index, receiver]);
                    Kind::Index
                }
                ExprKind::StructInit { fields, base, .. } if fields.len() <= self.remaining => {
                    let init = table.struct_init(id)?;
                    pending.extend(base);
                    pending.extend(fields.iter().rev().map(|field| field.value));
                    Kind::Struct(
                        init.structure.clone(),
                        init.fields.iter().cloned().collect::<Option<_>>()?,
                        init.base_fields.clone(),
                        base.is_some(),
                    )
                }
                ExprKind::Tuple(items) if items.len() <= self.remaining => {
                    pending.extend(items.iter().rev());
                    Kind::Tuple(items.len())
                }
                ExprKind::Array { elements, .. } if elements.len() <= self.remaining => {
                    pending.extend(elements.iter().rev());
                    Kind::Array(elements.len())
                }
                ExprKind::InterpolatedString(parts) if parts.len() <= self.remaining => {
                    pending.extend(parts.iter().rev());
                    Kind::String(parts.len())
                }
                ExprKind::FormatPart { expr, debug } => {
                    call.as_ref()?;
                    pending.push(expr);
                    Kind::Format(debug)
                }
                _ => return None,
            };
            if pending.len() > self.remaining {
                return None;
            }
            let call = match call {
                Some(call) => Some(Box::new(self.call(call)?)),
                None => None,
            };
            fragment.nodes.push((ty, kind, call));
        }
        let range = hir.expr_span(root);
        let hole = hole.map(|id| hir.expr_span(id));
        let mut references = Vec::new();
        for (_, &id) in self
            .type_sites
            .range((range.start, 0)..=(range.end, usize::MAX))
        {
            self.cancel.check().ok()?;
            let span = hir.nodes.type_ref_span(id);
            if span.end > range.end
                || hole.is_some_and(|h| h.start <= span.start && span.end <= h.end)
            {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            references.push(id);
        }
        // Preserve the HIR slot order of the original per-fragment comparison.
        references.sort_unstable_by_key(|id| id.index());
        for id in references {
            self.cancel.check().ok()?;
            let reference = table.type_ref(id)?;
            if reference.ty.is_unresolved() {
                return None;
            }
            let target = reference.target.as_ref().map(|target| match target {
                ResolvedTypeTarget::Source(id) => TypeTarget::Source(id.clone()),
                ResolvedTypeTarget::AssociatedType(id) => TypeTarget::Associated(id.clone()),
                ResolvedTypeTarget::Generic { owner, position } => {
                    TypeTarget::Generic(owner.clone(), *position)
                }
            });
            fragment.references.push((reference.ty.clone(), target));
        }
        (found == hole.is_some()).then_some(fragment)
    }

    fn call(&self, call: ResolvedCall) -> Option<Call> {
        let signature = call.signature?;
        if signature.return_type.is_unresolved()
            || signature
                .params
                .iter()
                .chain(&call.type_arguments)
                .any(Ty::is_unresolved)
        {
            return None;
        }
        let mut implementation = None;
        let (target, interface) = match call.target {
            CallTarget::Function(id) => (
                self.facts
                    .declarations
                    .definition(ResolvedName::Function(id))?
                    .clone(),
                None,
            ),
            CallTarget::SourceFunction(id) => (id, None),
            CallTarget::TraitMethod { method, interface } => {
                let receiver = self.facts.typed.type_table().expr_type(call.receiver?)?;
                if let Some((id, args)) = self
                    .catalog
                    .concrete_interface_implementation(
                        &interface,
                        &receiver,
                        &self.bounds,
                        ImplementationSearchLimits::PROOF,
                        self.cancel,
                    )
                    .ok()?
                {
                    let selected = self.catalog.implementation_signature(&id)?;
                    let target = self
                        .catalog
                        .implementation_method_target(selected, &method)?;
                    implementation = Some((id, args, target.clone()));
                } else if !self
                    .catalog
                    .exclusively_intrinsic(&interface, &receiver, self.cancel)
                {
                    return None;
                }
                (method, Some(interface))
            }
            CallTarget::Value | CallTarget::TerminatingCallee => return None,
        };
        Some(Call {
            target,
            receiver: call.receiver.is_some(),
            arguments: call.type_arguments,
            parameters: signature.params,
            result: signature.return_type,
            interface,
            implementation,
        })
    }
}
