//! An equality witness for the demand-producing part of a checked input.
//! The variable fields are complete, independently rooted function blocks.
//! Their order, signatures and all text between them must be identical.

use crate::bytecode::compact_emit::replace::Document;
use crate::source::{
    admission::{CheckedCompilation, CheckedModule},
    lower::instances::MirLoweringOptions,
    types,
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, observe, span::Span,
};
use kagari_exec::{abi::representation::semantic_representation, source::checked_text_fingerprint};
use kagari_hir::hir::{
    expr::{Condition, ExprKind, ops::BinaryOp},
    ids::{BodyOwner, HirOwner},
    item::function::{Function, FunctionKind},
    stmt::StmtKind,
};
use kagari_sema::{
    aggregates::CatalogView, compile_input::body::BodyRoot, program::update::SourceChanges,
    resolver::resolved::ResolvedName, typeck::table::CallTarget,
};
use kagari_types::ty::{Ty, TyKind};
use lz4_flex::block::{compress_prepend_size, decompress_into, uncompressed_size};
use std::collections::{BTreeMap, HashSet};

struct Leaf<'a> {
    owner: &'a DefinitionId,
    block: Span,
}

#[derive(Default)]
pub(super) struct Edits {
    pub changes: SourceChanges,
    pub documents: BTreeMap<String, Document>,
}

fn builtin(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(_))
}

// Use positive evidence before optimization. In particular even an erased
// call or a local declaration in an unreachable branch must disqualify a body.
fn independent<'a>(
    module: &'a CheckedModule<'a>,
    function: &Function,
    catalog: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Option<Leaf<'a>> {
    if function.kind != FunctionKind::User
        || function.is_async
        || !function.generic_params.is_empty()
    {
        return None;
    }
    let owner = BodyOwner::Function(function.id);
    let body = module.body_for(owner)?;
    let BodyRoot::Block(root) = body.root() else {
        return None;
    };
    let signature = body.enclosing_signature()?;
    if !builtin(&signature.return_type) || !signature.params.iter().all(|p| builtin(&p.ty)) {
        return None;
    }
    let nodes = &module.checked_analysis().lowered.module.nodes;
    for (id, _) in nodes.body_expression_sites(owner) {
        cancel.check().ok()?;
        let facts = body.expression_facts(id)?;
        if !builtin(facts.ty.as_ref()?)
            || facts.callable_conversion.is_some()
            || facts.interface_conversion.is_some()
        {
            return None;
        }
        let kind = body.expression(id)?.kind;
        if let ExprKind::Binary {
            op: BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge,
            lhs,
            ..
        } = kind
            && !types::direct_order(semantic_representation(&body.expression_facts(lhs)?.ty?))
        {
            return None;
        }
        if let Some(call) = facts.call {
            let CallTarget::TraitMethod { interface, .. } = call.target else {
                return None;
            };
            let operand = match kind {
                ExprKind::Binary { lhs, .. } => lhs,
                ExprKind::Prefix { expr, .. } => expr,
                _ => return None,
            };
            let receiver = body.expression_facts(operand)?.ty?;
            if !builtin(&receiver) || !catalog.exclusively_intrinsic(&interface, &receiver, cancel)
            {
                return None;
            }
        }
        match kind {
            ExprKind::Literal(_)
            | ExprKind::Block(_)
            | ExprKind::Prefix { .. }
            | ExprKind::Binary { .. }
            | ExprKind::If {
                condition: Condition::Expr(_),
                ..
            }
            | ExprKind::While {
                condition: Condition::Expr(_),
                ..
            }
            | ExprKind::Loop { .. }
            | ExprKind::Break(_)
            | ExprKind::Continue
            | ExprKind::Return(_) => {}
            ExprKind::Name { .. }
                if matches!(
                    facts.binding,
                    Some(ResolvedName::Local(_) | ResolvedName::Param(_))
                ) => {}
            _ => return None,
        }
    }
    Some(Leaf {
        owner: module
            .environment()
            .definition(ResolvedName::Function(function.id))?,
        block: body.block_span(root)?,
    })
}

fn number(out: &mut Vec<u8>, value: usize) -> Option<()> {
    out.extend(u32::try_from(value).ok()?.to_le_bytes());
    Some(())
}

fn field(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    number(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Some(())
}

fn take_number(input: &mut &[u8]) -> Option<usize> {
    let (number, tail) = input.split_first_chunk::<4>()?;
    *input = tail;
    Some(u32::from_le_bytes(*number) as usize)
}

fn take_field<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = take_number(input)?;
    let (field, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some(field)
}

pub(super) fn capture(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    domain: &[u8; 32],
    previous: &[u8],
    limit: usize,
) -> Option<(Vec<u8>, Option<Edits>)> {
    let cancel = &options.cancel;
    let mut bytes = domain.to_vec();
    bytes.extend([
        options.optimization.level as u8,
        options.overflow.is_checked() as u8,
    ]);
    bytes.extend(options.max_type_nodes.to_le_bytes());
    bytes.extend(options.max_type_depth.to_le_bytes());
    number(&mut bytes, program.modules().len())?;
    let mut docs = BTreeMap::new();
    for (index, module) in program.modules().iter().enumerate() {
        cancel.check().ok()?;
        let source = module.source();
        let key = source.module_identity();
        field(&mut bytes, key.package().as_str().as_bytes())?;
        number(&mut bytes, key.path_len())?;
        for segment in key.segments() {
            field(&mut bytes, segment.as_bytes())?;
        }
        field(&mut bytes, source.name().as_bytes())?;

        docs.entry(source.name())
            .or_insert_with(Vec::new)
            .push((index, module));
    }
    if bytes.len() > limit {
        return None;
    }
    let header = bytes.len();
    let mut prior = previous.strip_prefix(bytes.as_slice()).unwrap_or_default();
    let mut edits = Edits::default();
    if !prior.is_empty()
        && docs.values().all(|modules| {
            record(modules, Some(&mut prior), &mut bytes, &mut edits, cancel).is_some()
                && bytes.len() <= limit
        })
        && prior.is_empty()
        && !edits.changes.changed.is_empty()
    {
        return Some((bytes, Some(edits)));
    }
    // A header or binding change can also invalidate classifications in
    // untouched files. Start a clean record, never promote a partial proof.
    if bytes.len() > limit {
        return None;
    }
    bytes.truncate(header);
    for modules in docs.values() {
        record(modules, None, &mut bytes, &mut edits, cancel)?;
        if bytes.len() > limit {
            return None;
        }
    }
    Some((bytes, None))
}

fn record(
    modules: &[(usize, &CheckedModule<'_>)],
    previous: Option<&mut &[u8]>,
    out: &mut Vec<u8>,
    edits: &mut Edits,
    cancel: &CancellationToken,
) -> Option<()> {
    cancel.check().ok()?;
    let source = modules.first()?.1.source();
    if modules
        .iter()
        .any(|(_, module)| source.origin_id() != module.source().origin_id())
    {
        return None;
    }
    let text = source.text().as_bytes();
    let mut prior_text = Vec::new();
    let mut prior_blocks = None;
    if let Some(input) = previous {
        let compressed = take_field(input)?;
        let positions = take_field(input)?;
        let (size, data) = uncompressed_size(compressed).ok()?;
        // Do not allocate old scratch in proportion to an unchecked length.
        // A large deletion can simply use fresh lowering.
        if size > text.len().checked_mul(2)? {
            return None;
        }
        prior_text.try_reserve_exact(size).ok()?;
        prior_text.resize(size, 0);
        if decompress_into(data, &mut prior_text).ok()? != size {
            return None;
        }
        if prior_text == text {
            field(out, compressed)?;
            field(out, positions)?;
            return Some(());
        }
        prior_blocks = Some(positions);
    }
    observe::count("reuse.inspect_documents", 1);
    let mut blocks = Vec::new();
    for &(index, module) in modules {
        let source = module.source();
        // A generated projection can refer to another physical document.
        // Its provider text is fixed by the compiler and provider domain.
        if source.copied_sources().next().is_some() {
            continue;
        }
        let nodes = &module.checked_analysis().lowered.module.nodes;
        let catalog = module.environment().aggregates().scope(cancel).ok()?;
        let mut blocked = HashSet::new();
        for (id, stmt) in nodes.statements() {
            cancel.check().ok()?;
            if !matches!(
                stmt.kind,
                StmtKind::Expr(_)
                    | StmtKind::Binding {
                        ty: None,
                        else_block: None,
                        ..
                    }
            ) {
                blocked.insert(id.owner());
            }
        }
        for function in &module.headers().functions {
            cancel.check().ok()?;
            if !blocked.contains(&HirOwner::Body(BodyOwner::Function(function.id)))
                && let Some(leaf) = independent(module, function, &catalog, cancel)
            {
                blocks.push((index, leaf));
            }
        }
    }

    blocks.sort_unstable_by_key(|(_, leaf)| leaf.block.start);
    u32::try_from(text.len()).ok()?;
    field(out, &compress_prepend_size(text))?;
    let mut positions = Vec::new();
    let mut ends = Vec::new();
    let (mut from, mut to) = (0, 0);
    for (index, leaf) in blocks {
        cancel.check().ok()?;
        let Span { start, end } = leaf.block;
        for n in [index, start, end] {
            number(&mut positions, n)?;
        }
        if let Some(ref mut prior) = prior_blocks {
            if take_number(prior)? != index {
                return None;
            }
            let a = take_number(prior)?;
            let b = take_number(prior)?;
            if prior_text.get(from..a)? != text.get(to..start)? {
                return None;
            }
            if prior_text.get(a..b)? != text.get(start..end)? {
                edits.changes.changed.insert(leaf.owner.clone());
                ends.push((b as u32, end as u32));
            }
            (from, to) = (b, end);
        }
    }
    if let Some(prior) = prior_blocks {
        if !prior.is_empty() || prior_text.get(from..)? != text.get(to..)? || ends.is_empty() {
            return None;
        }
        edits.documents.insert(
            source.name().to_string(),
            Document {
                length: text.len().try_into().ok()?,
                fingerprint: checked_text_fingerprint(source.text(), cancel).ok()?,
                ends,
            },
        );
    }
    field(out, &positions)
}
