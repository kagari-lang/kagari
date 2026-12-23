//! Exact source comparison for a successful check or a closed output.
//! Checks may vary ordinary function blocks with unchanged participation.
//! Output reuse also requires independent checked roots on both sides.
//! Their order, signatures and all text between them must be identical.

use crate::bytecode::compact_emit::replace::Document;
use crate::source::{
    admission::{CheckedCompilation, CheckedModule},
    lower::instances::MirLoweringOptions,
    types,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
    span::Span,
};
use kagari_exec::{abi::representation::semantic_representation, source::checked_text_fingerprint};
use kagari_hir::hir::{
    expr::{Condition, ExprKind, ops::BinaryOp},
    ids::{BodyOwner, HirOwner},
    item::function::{Function, FunctionKind},
    stmt::StmtKind,
};
use kagari_sema::{
    aggregates::CatalogView,
    compile_input::body::BodyRoot,
    db::{ProjectView, persistence::BodySession},
    program::update::SourceChanges,
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
};
use kagari_source::{identity::FileId, source::SourceFile};
use kagari_types::ty::{Ty, TyKind};
use lz4_flex::block::{compress_prepend_size, decompress_into, uncompressed_size};
use std::collections::{BTreeMap, HashSet};

struct Leaf<'a> {
    owner: Option<&'a DefinitionId>,
    block: Span,
}

#[derive(Default)]
pub(super) struct Edits {
    selected: Option<FileId>,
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
        owner: Some(
            module
                .environment()
                .definition(ResolvedName::Function(function.id))?,
        ),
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

type DocumentModules<'a> = Vec<(usize, &'a SourceFile)>;

pub(super) struct Layout<'a> {
    bytes: Vec<u8>,
    docs: BTreeMap<&'a str, DocumentModules<'a>>,
    limit: usize,
}

impl<'a> Layout<'a> {
    pub fn new(
        sources: impl ExactSizeIterator<Item = &'a SourceFile>,
        root: &ModuleIdentity,
        options: &MirLoweringOptions,
        domain: &[u8; 32],
        limit: usize,
    ) -> Option<Self> {
        let cancel = &options.cancel;
        let mut bytes = domain.to_vec();
        bytes.extend([
            options.optimization.level as u8,
            options.overflow.is_checked() as u8,
        ]);
        bytes.extend(options.max_type_nodes.to_le_bytes());
        bytes.extend(options.max_type_depth.to_le_bytes());
        Self::from_sources(sources, root, bytes, limit, cancel)
    }

    fn from_sources(
        sources: impl ExactSizeIterator<Item = &'a SourceFile>,
        root: &ModuleIdentity,
        mut bytes: Vec<u8>,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        number(&mut bytes, sources.len())?;
        let mut docs = BTreeMap::new();
        for (index, source) in sources.enumerate() {
            cancel.check().ok()?;
            let key = source.module_identity();
            field(&mut bytes, key.package().as_str().as_bytes())?;
            number(&mut bytes, key.path_len())?;
            for segment in key.segments() {
                field(&mut bytes, segment.as_bytes())?;
            }
            field(&mut bytes, source.name().as_bytes())?;
            bytes.push(u8::from(key == root));
            if bytes.len() > limit {
                return None;
            }

            docs.entry(source.name())
                .or_insert_with(Vec::new)
                .push((index, source));
        }
        if bytes.len() > limit {
            return None;
        }

        Some(Self { bytes, docs, limit })
    }

    pub fn select(
        view: &'a ProjectView,
        root: FileId,
        options: &MirLoweringOptions,
        session: &BodySession,
        limit: usize,
        previous: &[u8],
    ) -> Option<(Self, FileId)> {
        let cancel = &options.cancel;
        let root = view.module(root)?.source().module_identity();
        let order = session.root_order(view, root, cancel)?;
        let files = order
            .iter()
            .map(|id| {
                view.module_by_identity(id)
                    .map(|m| m.lowered().source.as_ref())
            })
            .collect::<Option<Vec<_>>>()?;
        let mut layout = Self::new(files.into_iter(), root, options, &session.domain(), limit)?;
        let mut prior = previous.strip_prefix(layout.bytes.as_slice())?;
        // Keep the exact prefix already compared. The first unequal document
        // selects a candidate closure. Every remaining difference must then
        // belong to an actually checked module of that closure.
        while let Some((_, modules)) = layout.docs.first_key_value() {
            cancel.check().ok()?;
            let source = modules.first()?.1;
            let row = prior;
            let compressed = take_field(&mut prior)?;
            let positions = take_field(&mut prior)?;
            if restore(compressed, source.text().as_bytes())? != source.text().as_bytes() {
                if source.module_identity().package() == root.package() || positions.is_empty() {
                    return None;
                }
                return Some((layout, source.id()));
            }
            let len = row.len() - prior.len();
            if len > limit - layout.bytes.len() {
                return None;
            }
            layout.bytes.extend_from_slice(&row[..len]);
            layout.docs.pop_first();
        }
        None
    }

    pub fn capture(
        self,
        program: &CheckedCompilation<'_>,
        previous: &[u8],
        cancel: &CancellationToken,
        projected: bool,
    ) -> Option<(Vec<u8>, Option<Edits>)> {
        self.compare(Mode::Output(program), previous, cancel, projected)
    }

    fn compare(
        self,
        mode: Mode<'_>,
        previous: &[u8],
        cancel: &CancellationToken,
        projected: bool,
    ) -> Option<(Vec<u8>, Option<Edits>)> {
        let Self {
            mut bytes,
            docs,
            limit,
        } = self;
        let header = bytes.len();
        let mut prior = previous.strip_prefix(bytes.as_slice()).unwrap_or_default();
        let mut edits = Edits::default();
        if !prior.is_empty()
            && docs.values().all(|modules| {
                record(
                    mode,
                    modules,
                    Some(&mut prior),
                    &mut bytes,
                    &mut edits,
                    cancel,
                )
                .is_some()
                    && bytes.len() <= limit
            })
            && prior.is_empty()
            && (matches!(mode, Mode::Check(_)) || !edits.changes.changed.is_empty())
        {
            return Some((bytes, Some(edits)));
        }
        // A header or binding change can also invalidate classifications in
        // untouched files. Start a clean record, never promote a partial proof.
        if projected || bytes.len() > limit {
            return None;
        }
        bytes.truncate(header);
        for modules in docs.values() {
            record(mode, modules, None, &mut bytes, &mut edits, cancel)?;
            if bytes.len() > limit {
                return None;
            }
        }
        Some((bytes, None))
    }
}

fn restore(compressed: &[u8], text: &[u8]) -> Option<Vec<u8>> {
    let mut prior_text = Vec::new();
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
    Some(prior_text)
}

#[derive(Clone, Copy)]
enum Mode<'a> {
    Output(&'a CheckedCompilation<'a>),
    Check(&'a ProjectView),
}

impl<'a> Mode<'a> {
    fn collect(
        self,
        index: usize,
        source: &SourceFile,
        blocks: &mut Vec<(usize, Leaf<'a>)>,
        cancel: &CancellationToken,
    ) -> Option<()> {
        // An authored block cannot claim a generated projection.
        if source.copied_sources().next().is_some() {
            return Some(());
        }
        let module = match self {
            Self::Output(program) => program.module(source.module_identity())?,
            Self::Check(view) => {
                let hir = &view.module(source.id())?.lowered().module;
                for function in &hir.headers.functions {
                    cancel.check().ok()?;
                    if function.kind == FunctionKind::User
                        && let Some(body) = hir.function_body(function.id)
                    {
                        blocks.push((
                            index,
                            Leaf {
                                owner: None,
                                block: hir.block_span(body),
                            },
                        ));
                    }
                }
                return Some(());
            }
        };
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
        Some(())
    }
}

fn record(
    mode: Mode<'_>,
    modules: &[(usize, &SourceFile)],
    previous: Option<&mut &[u8]>,
    out: &mut Vec<u8>,
    edits: &mut Edits,
    cancel: &CancellationToken,
) -> Option<()> {
    cancel.check().ok()?;
    let source = modules.first()?.1;
    if modules
        .iter()
        .any(|(_, module)| source.origin_id() != module.origin_id())
    {
        return None;
    }
    let text = source.text().as_bytes();
    let mut prior_text = Vec::new();
    let mut prior_blocks = None;
    if let Some(input) = previous {
        let compressed = take_field(input)?;
        let positions = take_field(input)?;
        prior_text = restore(compressed, text)?;
        if prior_text == text {
            field(out, compressed)?;
            field(out, positions)?;
            return Some(());
        }
        prior_blocks = Some(positions);
    }
    observe::count("reuse.inspect_documents", 1);
    let mut blocks = Vec::new();
    for &(index, source) in modules {
        mode.collect(index, source, &mut blocks, cancel)?;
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
                if let Some(owner) = leaf.owner {
                    edits.changes.changed.insert(owner.clone());
                }
                ends.push((b as u32, end as u32));
            }
            (from, to) = (b, end);
        }
    }
    if let Some(prior) = prior_blocks {
        if !prior.is_empty() || prior_text.get(from..)? != text.get(to..)? || ends.is_empty() {
            return None;
        }
        if let Mode::Check(view) = mode {
            if let Some(prior) = edits.selected
                && view.module(prior)?.identity().package() != source.module_identity().package()
            {
                return None;
            }
            edits.selected = Some(source.id());
            return field(out, &positions);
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

// A check has no demand graph. Only ordinary function blocks may vary, and
// their paths must not change package participation for any module.
pub(super) fn verdict(
    view: &ProjectView,
    root: FileId,
    session: &BodySession,
    cancel: &CancellationToken,
) -> Option<(Vec<u8>, Option<FileId>)> {
    let _stage = observe::span("session.compare");
    let (previous, limit) = session.verdict();
    let identity = view.module(root)?.identity();
    let graph = view.module_graph();
    let order = session.root_order(view, identity, cancel)?;
    let mut header = session.domain().to_vec();
    number(&mut header, order.len())?;
    let mut files = Vec::with_capacity(order.len());
    for id in &order {
        cancel.check().ok()?;
        let node = graph.node(id)?;
        number(&mut header, node.dependencies().len())?;
        for dependency in node.dependencies() {
            cancel.check().ok()?;
            number(&mut header, order.binary_search(dependency).ok()?)?;
            if header.len() > limit {
                return None;
            }
        }
        if header.len() > limit {
            return None;
        }
        files.push(view.module(node.file)?.lowered().source.as_ref());
    }
    let layout = Layout::from_sources(files.into_iter(), identity, header, limit, cancel)?;
    let (record, changes) = layout.compare(Mode::Check(view), previous, cancel, false)?;
    let selected = changes.map_or(Some(root), |edits| edits.selected);
    Some((record, selected))
}
