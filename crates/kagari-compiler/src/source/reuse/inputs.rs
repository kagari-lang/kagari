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

type Documents<'a> = BTreeMap<&'a str, &'a SourceFile>;

pub(super) struct Layout<'a> {
    pub(super) bytes: Vec<u8>,
    docs: Documents<'a>,
    limit: usize,
}

fn identity(out: &mut Vec<u8>, key: &ModuleIdentity) -> Option<()> {
    field(out, key.package().as_str().as_bytes())?;
    number(out, key.path_len())?;
    for segment in key.segments() {
        field(out, segment.as_bytes())?;
    }
    Some(())
}

impl<'a> Layout<'a> {
    pub fn new(
        sources: impl Iterator<Item = &'a SourceFile>,
        root: &ModuleIdentity,
        options: Option<&MirLoweringOptions>,
        session: &BodySession,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        let mut bytes = session.domain().to_vec();
        // Both uses carry the same root facts. Only executable reuse
        // compares the additional lowering configuration.
        if let Some(options) = options {
            bytes.extend([
                options.optimization.level as u8,
                options.overflow.is_checked() as u8,
            ]);
            bytes.extend(options.max_type_nodes.to_le_bytes());
            bytes.extend(options.max_type_depth.to_le_bytes());
        } else {
            // Check never grants executable reuse. Keep the producer's
            // settings opaque so a successful build can seed the same check.
            const WIDTH: usize = 2 + 2 * size_of::<usize>();
            bytes.extend_from_slice(session.verdict().get(32..32 + WIDTH).unwrap_or(&[0; WIDTH]));
        }
        identity(&mut bytes, root)?;
        let mut docs = BTreeMap::new();
        for source in sources {
            cancel.check().ok()?;
            if source.id() == source.origin_id()
                && session.contains(source.module_identity().package())
                && docs.insert(source.name(), source).is_some()
            {
                return None;
            }
        }
        number(&mut bytes, docs.len())?;
        for (name, file) in &docs {
            cancel.check().ok()?;
            field(&mut bytes, name.as_bytes())?;
            identity(&mut bytes, file.module_identity())?;
            if bytes.len() > limit {
                return None;
            }
        }
        Some(Self { bytes, docs, limit })
    }

    // An exact match needs no catalog. Otherwise the first changed physical
    // file schedules a candidate. Only compare() may accept its new blocks.
    pub fn select(
        &mut self,
        previous: &[u8],
        cancel: &CancellationToken,
    ) -> Option<Option<FileId>> {
        let mut prior = previous.strip_prefix(self.bytes.as_slice())?;
        while let Some((_, source)) = self.docs.first_key_value() {
            cancel.check().ok()?;
            let row = prior;
            let compressed = take_field(&mut prior)?;
            take_field(&mut prior)?;
            if restore(compressed, source.text().as_bytes())? != source.text().as_bytes() {
                return Some(Some(source.id()));
            }
            let len = row.len() - prior.len();
            if len > self.limit.checked_sub(self.bytes.len())? {
                return None;
            }
            self.bytes.extend_from_slice(&row[..len]);
            self.docs.pop_first();
        }
        prior.is_empty().then_some(None)
    }

    pub fn check(
        self,
        view: &ProjectView,
        session: &BodySession,
        cancel: &CancellationToken,
        projected: bool,
    ) -> Option<(Vec<u8>, Option<FileId>)> {
        let (record, changes) =
            self.compare(Mode::Check(view), session.verdict(), cancel, projected)?;
        Some((record, changes.and_then(|edits| edits.selected)))
    }

    pub fn capture(
        self,
        program: &'a CheckedCompilation<'a>,
        previous: &[u8],
        cancel: &CancellationToken,
        projected: bool,
    ) -> Option<(Vec<u8>, Option<Edits>)> {
        self.compare(Mode::Output(program), previous, cancel, projected)
    }

    fn compare(
        self,
        mode: Mode<'a>,
        previous: &[u8],
        cancel: &CancellationToken,
        projected: bool,
    ) -> Option<(Vec<u8>, Option<Edits>)> {
        let Self {
            mut bytes,
            docs,
            limit,
        } = self;
        let mut logical = BTreeMap::<_, Vec<_>>::new();
        let mut add = |source: &'a SourceFile| {
            if docs.contains_key(source.name()) {
                logical.entry(source.name()).or_default().push(source);
            }
        };
        match mode {
            Mode::Output(program) => {
                for module in program.modules() {
                    cancel.check().ok()?;
                    add(module.source());
                }
            }
            Mode::Check(view) => {
                for module in view.modules() {
                    cancel.check().ok()?;
                    add(module.source());
                }
            }
        }
        for modules in logical.values_mut() {
            cancel.check().ok()?;
            modules.sort_unstable_by_key(|m| m.module_identity());
        }
        let header = bytes.len();
        let mut prior = previous.strip_prefix(bytes.as_slice()).unwrap_or_default();
        let mut edits = Edits::default();
        if !prior.is_empty()
            && docs.values().all(|source| {
                record(
                    mode,
                    source,
                    logical.get(source.name()).map(Vec::as_slice),
                    Some(&mut prior),
                    (&mut bytes, limit),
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
        for source in docs.values() {
            record(
                mode,
                source,
                logical.get(source.name()).map(Vec::as_slice),
                None,
                (&mut bytes, limit),
                &mut edits,
                cancel,
            )?;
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
        let (hir, checked) = match self {
            Self::Check(view) => (&view.module(source.id())?.lowered().module, None),
            Self::Output(program) => {
                let module = program.module(source.module_identity())?;
                (&module.checked_analysis().lowered.module, Some(module))
            }
        };
        let mut blocked = HashSet::new();
        let catalog = if let Some(module) = checked {
            for (id, stmt) in hir.nodes.statements() {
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
            Some(module.environment().aggregates().scope(cancel).ok()?)
        } else {
            None
        };
        for function in &hir.headers.functions {
            cancel.check().ok()?;
            if function.kind != FunctionKind::User {
                continue;
            }
            let Some(body) = hir.function_body(function.id) else {
                continue;
            };
            let block = hir.block_span(body);
            let owner = checked.zip(catalog.as_ref()).and_then(|(module, catalog)| {
                if blocked.contains(&HirOwner::Body(BodyOwner::Function(function.id))) {
                    return None;
                }
                let leaf = independent(module, function, catalog, cancel)?;
                (leaf.block == block).then_some(leaf.owner)?
            });
            blocks.push((index, Leaf { owner, block }));
        }
        Some(())
    }
}

fn record(
    mode: Mode<'_>,
    source: &SourceFile,
    modules: Option<&[&SourceFile]>,
    previous: Option<&mut &[u8]>,
    (out, limit): (&mut Vec<u8>, usize),
    edits: &mut Edits,
    cancel: &CancellationToken,
) -> Option<()> {
    cancel.check().ok()?;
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
    let mut positions = Vec::new();
    let remaining = limit.checked_sub(out.len())?;
    let modules = modules?;
    number(&mut positions, modules.len())?;
    for (index, &module) in modules.iter().enumerate() {
        cancel.check().ok()?;
        if source.id() != module.origin_id() || source.revision() != module.revision() {
            return None;
        }
        let key = module.module_identity();
        identity(&mut positions, key)?;
        let edges = match mode {
            Mode::Check(view) => view.module_graph().node(key)?.dependencies(),
            Mode::Output(program) => program.dependencies(key)?,
        };
        number(&mut positions, edges.len())?;
        if positions.len() > remaining {
            return None;
        }
        for edge in edges {
            cancel.check().ok()?;
            identity(&mut positions, edge)?;
            if positions.len() > remaining {
                return None;
            }
        }
        mode.collect(index, module, &mut blocks, cancel)?;
    }
    if let Some(prior) = prior_blocks {
        prior_blocks = Some(prior.strip_prefix(positions.as_slice())?);
    }
    blocks.sort_unstable_by_key(|(_, leaf)| leaf.block.start);
    u32::try_from(text.len()).ok()?;
    field(out, &compress_prepend_size(text))?;
    let remaining = limit.checked_sub(out.len())?;
    let mut ends = Vec::new();
    let (mut from, mut to) = (0, 0);
    for (index, leaf) in blocks {
        cancel.check().ok()?;
        let Span { start, end } = leaf.block;
        for n in [index, start, end] {
            number(&mut positions, n)?;
        }
        // Check can revisit any ordinary block. Replacing executable code
        // additionally requires independence on *both* sides of every edit.
        positions.push(u8::from(leaf.owner.is_some()));
        if positions.len() > remaining {
            return None;
        }
        if let Some(ref mut prior) = prior_blocks {
            if take_number(prior)? != index {
                return None;
            }
            let a = take_number(prior)?;
            let b = take_number(prior)?;
            let (&independent, rest) = prior.split_first()?;
            *prior = rest;
            if prior_text.get(from..a)? != text.get(to..start)? {
                return None;
            }
            if prior_text.get(a..b)? != text.get(start..end)? {
                if matches!(mode, Mode::Output(_)) {
                    if independent != 1 {
                        return None;
                    }
                    edits.changes.changed.insert(leaf.owner?.clone());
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
