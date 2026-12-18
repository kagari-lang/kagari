//! Instantiate a callee with fresh SSA definitions, blocks and source scope.
//! The continuation owns the original result definitions. In particular a
//! faulting child cannot clobber an earlier result in the same physical home.
use super::Op;
use kagari_exec::jit::ScalarTerminator as Term;
use kagari_exec::{
    abi::representation::ValueType,
    decode_limits::MAX_INSTRUCTIONS,
    jit::{
        BlockParams, CallTarget, DirectCall, EnumOp, EnumPayload, FieldLayout, FieldShape, Home,
        JitBlock, JitBody, JitSlot, JumpKind, ScalarCondition, Transfer,
        rename::{self, Rename},
        working::{Fragment, InlineScope, ReceiverFields},
    },
};
use std::{collections::BTreeSet, mem, ops::Range};

struct Names(Vec<u32>);

impl Rename for Names {
    fn read(&mut self, id: &mut u32) {
        *id = self.0[*id as usize];
    }

    fn write(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn root(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write_root(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn selected(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn forwarded(&mut self, id: &mut u32) {
        self.read(id);
    }
}

/// Keep Compact words as the low coordinates of a scope-local key.
/// Snapshot offsets move independently of physical bank bases.
pub(in crate::compact::graph) fn relocate(op: &mut Op, base: usize, first: u32) {
    match op {
        Op::Field { pc, .. }
        | Op::Array { pc, .. }
        | Op::Numeric { pc, .. }
        | Op::Equal { pc, .. }
        | Op::Literal { pc, .. }
        | Op::StaticRoot { pc, .. }
        | Op::Poll { pc }
        | Op::FrameFits { pc, .. }
        | Op::Primitive { pc, .. }
        | Op::ArrayRepeat { pc, .. }
        | Op::Concat { pc, .. }
        | Op::Enum { pc, .. } => *pc += base,
        Op::Direct(site) => site.pc += base,
        Op::Call(site) => site.pc += base as u32,
        Op::Dispatch(group) => {
            group.call.pc += base as u32;
            for arm in &mut group.arms {
                arm.pc += base;
                arm.args.scalars.first += first;
            }
        }
        Op::Allocate(plan) => plan.site.pc += base as u32,
        Op::Construct(site) => site.pc += base as u32,
        Op::Effect { pc, .. } => *pc += base as u32,
        Op::ReleaseWindow
        | Op::Copy { .. }
        | Op::CopyRoot { .. }
        | Op::ClearRoot { .. }
        | Op::StageRoot { .. }
        | Op::Constant { .. }
        | Op::Hash { .. }
        | Op::BindArrayLength { .. } => {}
    }
    let snapshot = match op {
        Op::Call(site) => &mut site.args.scalars,
        Op::Direct(site) => &mut site.args.scalars,
        Op::Dispatch(group) => &mut group.call.args.scalars,
        Op::Primitive { args, .. } | Op::Concat { args, .. } => &mut args.scalars,
        Op::Allocate(plan) => &mut plan.site.args.scalars,
        Op::Construct(site) => &mut site.args.scalars,
        Op::Enum {
            operation: EnumOp::Construct { payload, .. },
            ..
        } => match payload {
            EnumPayload::Root(args) | EnumPayload::Nested { args, .. } => &mut args.scalars,
            EnumPayload::Scalar(values) => values,
            EnumPayload::Empty => return,
        },
        _ => return,
    };
    snapshot.first += first;
}

fn relocate_term(term: &mut Term, start: usize, base: usize) {
    match term {
        Term::Jump { target, kind } => {
            *target += start;
            if let JumpKind::BackEdge(pc) = kind {
                *pc += base;
            }
        }
        Term::Branch { yes, no, .. } => {
            *yes += start;
            *no += start;
        }
        Term::Switch { cases, default, .. } => {
            *default += start;
            for (_, to) in cases {
                *to += start;
            }
        }
        Term::Select(table) => {
            table.target += start;
            table.default += start;
            table.site.1 += base;
        }
        Term::ForLoop { back, exit, pc, .. } => {
            *back += start;
            *exit += start;
            *pc += base as u32;
        }
        Term::Trap { pc } | Term::Return { pc, .. } | Term::NativeFailure { pc, .. } => *pc += base,
    }
}

fn define(homes: &mut Vec<Home>, home: Home) -> u32 {
    let id = homes.len() as u32;
    homes.push(home);
    id
}

fn components(slot: JitSlot) -> Vec<u32> {
    match slot {
        JitSlot::Scalar(id) | JitSlot::Root(id) => vec![id],
        JitSlot::Empty => vec![],
        JitSlot::Group(words, root) => words.as_slice().iter().copied().chain(root).collect(),
    }
}

fn jump(target: usize) -> Term {
    Term::Jump {
        target,
        kind: JumpKind::Forward,
    }
}

fn ingress(
    caller: &mut JitBody,
    child: &JitBody,
    site: &DirectCall,
    prefix: Option<ReceiverFields>,
    from: usize,
    homes: &mut Vec<Home>,
) -> Option<Names> {
    let args = site.args.scalars;
    let first = args.first as usize;
    let inputs = caller
        .ssa
        .operands
        .get(first..first + usize::from(args.count))?;
    let (refs, scalars) = prefix.map_or((0, 0), |c| (c.refs, c.scalars));
    if child.param_count != inputs.len() + usize::from(scalars)
        || child.ref_count != usize::from(site.args.roots) + usize::from(refs)
    {
        return None;
    }
    let roots = site.args.deferred_roots(&caller.ssa.operands);
    let locals = &mut caller.ssa.working.roots;
    let root_base = locals.len();
    if root_base + child.refs.len() > u16::MAX as usize {
        return None;
    }
    locals.extend_from_slice(&child.refs);
    let mut names = Vec::with_capacity(child.ssa.homes.len());
    let ops = &mut caller.blocks[from].instructions;
    ops.push(Op::Poll { pc: site.pc });
    for (i, &home) in child.ssa.homes.iter().enumerate() {
        let (home, root) = match home {
            Home::Scalar(s) => (Home::Value(child.slots[s as usize]), false),
            Home::Root(r) => (Home::Local((root_base + r as usize) as u16), true),
            _ => return None,
        };
        if i >= child.param_count + child.ref_count {
            names.push(define(homes, home));
            continue;
        }
        let index = if root { i - child.param_count } else { i };
        let leading = prefix.map_or(0, |c| if root { c.refs } else { c.scalars }) as usize;
        if index < leading {
            let c = prefix?;
            let dst = define(homes, home);
            ops.push(Op::Field {
                pc: site.pc,
                receiver: c.receiver,
                layout: FieldLayout {
                    shape: FieldShape::Prefix,
                    refs: c.refs,
                    scalars: c.scalars,
                    ordinal: index as u16,
                },
                transfer: if root {
                    Transfer::ReadRoot(dst)
                } else {
                    Transfer::ReadScalar(dst)
                },
            });
            names.push(dst);
        } else if root {
            // A child can reassign its parameter and carry it around a loop.
            let dst = define(homes, home);
            ops.push(Op::CopyRoot {
                dst,
                src: *roots.get(index - leading)?,
            });
            names.push(dst);
        } else {
            names.push(*inputs.get(index - leading)?);
        }
    }
    Some(Names(names))
}

/// Substitute one call. The owner discards the private candidate if an
/// operand or a budget prevents completing the entire nested expansion.
/// Compute the active outgoing root staging depth right before `(from, at)`.
pub(super) fn staged_at(body: &JitBody, from: usize, at: usize) -> u32 {
    let block = &body.blocks[from];
    let mut staged = block.staged_entry;
    for op in &block.instructions[..at] {
        if let Op::StageRoot { dst, .. } = *op {
            staged = staged.max(dst + 1 - body.refs.len() as u32);
        } else if op.consumes_window() {
            staged = 0;
        }
    }
    staged
}

pub(super) fn apply(
    body: &mut JitBody,
    child: &JitBody,
    site: &DirectCall,
    from: usize,
    at: usize,
    partial: Option<(Vec<usize>, u64)>,
) -> Option<Range<usize>> {
    let start = body.blocks.len();
    let success = start + child.blocks.len();
    let residual = success + 1;
    let exit = if partial.is_some() {
        residual + 1
    } else {
        success
    };
    let first = u32::try_from(body.ssa.operands.len()).ok()?;
    first.checked_add(u32::try_from(child.ssa.operands.len()).ok()?)?;
    let base = (body.ssa.working.scopes.len() + 1).checked_mul(MAX_INSTRUCTIONS)?;
    u32::try_from(base.checked_add(MAX_INSTRUCTIONS)?).ok()?;
    let mut inputs = site.captures.map(|c| ReceiverFields {
        receiver: c.receiver,
        refs: c.refs,
        scalars: c.scalars,
    });
    if let Op::Call(call) = &body.blocks[from].instructions[at]
        && let CallTarget::Interface {
            receiver,
            implementation: Some(target),
            ..
        } = call.target
    {
        if target.index() != site.target {
            return None;
        }
        inputs = Some(ReceiverFields {
            receiver,
            refs: u16::from(!child.scalar_receiver),
            scalars: u16::from(child.scalar_receiver),
        });
    }
    body.ssa.working.scopes.push(InlineScope {
        target: site.target,
        call: site.pc,
        operands: first,
        definitions: u32::try_from(body.ssa.homes.len()).ok()?,
        roots: u16::try_from(body.ssa.working.roots.len()).ok()?,
        arguments: site.args.scalars,
        inputs,
    });
    let block = &mut body.blocks[from];
    let mut continuation = JitBlock {
        staged_entry: 0,
        parameters: BlockParams::default(),
        instructions: block.instructions.split_off(at + 1),
        terminator: mem::replace(&mut block.terminator, jump(start)),
    };
    block.instructions.pop()?;
    let mut staged = block.staged_entry;
    for op in &block.instructions {
        if let Op::StageRoot { dst, .. } = *op {
            staged = staged.max(dst + 1 - body.refs.len() as u32);
        } else if op.consumes_window() {
            staged = 0;
        }
    }
    if staged != 0 && partial.is_some() {
        return None;
    }
    if staged != 0
        && child
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(Op::consumes_window)
    {
        // A single argument window cannot serve two outstanding calls.
        return None;
    }
    let mut joins = mem::take(&mut body.ssa.joins).into_vec();
    for to in continuation
        .terminator
        .successors()
        .collect::<BTreeSet<_>>()
    {
        body.blocks[to]
            .parameters
            .split_predecessor(&mut joins, from as u32, exit as u32);
    }
    let mut homes = mem::take(&mut body.ssa.homes).into_vec();
    let mut names = ingress(body, child, site, inputs, from, &mut homes)?;
    if let Some((blocks, need)) = partial.as_ref() {
        body.ssa.working.fragments.push(Fragment {
            call: site.pc,
            blocks: blocks.clone(),
            success,
            residual,
        });
        let dst = define(&mut homes, Home::Value(ValueType::Bool));
        let entry = &mut body.blocks[from];
        entry.instructions[at] = Op::FrameFits {
            pc: site.pc,
            dst,
            need: *need,
        };
        entry.terminator = Term::Branch {
            condition: ScalarCondition::Truthy(dst),
            yes: start,
            no: residual,
        };
    }
    let mut operands = mem::take(&mut body.ssa.operands).into_vec();
    operands.extend(child.ssa.operands.iter().map(|&id| names.0[id as usize]));
    body.ssa.operands = operands.into_boxed_slice();

    let mut returned = Vec::new();
    let mut results = Vec::new();
    // Keep root results in private homes until after the successful
    // path's polls. A failed admission can't expose a partial result.
    let final_ids = components(site.result);
    let mut destinations = final_ids.clone();
    if partial.is_some() {
        for dst in &mut destinations {
            let mut home = homes[*dst as usize];
            if let Home::Root(r) = home {
                let local = u16::try_from(body.ssa.working.roots.len()).ok()?;
                body.ssa.working.roots.push(body.refs[r as usize].clone());
                home = Home::Local(local);
            }
            *dst = define(&mut homes, home);
        }
    }
    let exits = child
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, Term::Return { .. }))
        .count();
    if exits == 0 {
        return None;
    }
    for block in &child.blocks {
        let mut clone = block.clone();
        clone.parameters = BlockParams::default();
        clone.staged_entry = staged;
        if let Some(join) = block.parameters.get(&child.ssa.joins) {
            let mut rows = join
                .predecessors()
                .iter()
                .enumerate()
                .map(|(i, &pred)| {
                    (
                        if pred == BlockParams::ENTRY {
                            from as u32
                        } else {
                            start as u32 + pred
                        },
                        i,
                    )
                })
                .collect::<Vec<_>>();
            rows.sort_unstable();
            let preds = rows.iter().map(|&(p, _)| p).collect::<Vec<_>>();
            for (dst, args) in join.columns() {
                clone.parameters.push(
                    &mut joins,
                    &preds,
                    names.0[dst as usize],
                    rows.iter().map(|&(_, i)| names.0[args[i] as usize]),
                );
            }
        }
        for op in &mut clone.instructions {
            rename::instruction(op, &mut names);
            relocate(op, base, first);
        }
        let term = &mut clone.terminator;
        rename::terminator(term, &mut names);
        if let Term::Return { value, .. } = *term {
            returned.push(body.blocks.len() as u32);
            let sources = components(value);
            if sources.len() != destinations.len() {
                return None;
            }
            for (&dest, src) in destinations.iter().zip(sources) {
                let home = homes[dest as usize];
                let dst = if exits == 1 {
                    dest
                } else {
                    define(&mut homes, home)
                };
                clone
                    .instructions
                    .push(if matches!(home, Home::Root(_) | Home::Local(_)) {
                        Op::CopyRoot { dst, src }
                    } else {
                        Op::Copy { dst, src }
                    });
                results.push(dst);
            }
            if staged != 0 {
                clone.instructions.push(Op::ReleaseWindow);
            }
            *term = jump(success);
        } else {
            relocate_term(term, start, base);
        }
        body.blocks.push(clone);
    }
    let mut merge = JitBlock {
        parameters: BlockParams::default(),
        staged_entry: 0,
        instructions: vec![],
        terminator: jump(exit),
    };
    if exits > 1 {
        for (i, &dst) in destinations.iter().enumerate() {
            merge.parameters.push(
                &mut joins,
                &returned,
                dst,
                (0..exits).map(|r| results[r * destinations.len() + i]),
            );
        }
    }
    if partial.is_some() {
        let mut fallback = site.clone();
        let mut fresh = |dst: u32| {
            let home = homes[dst as usize];
            define(&mut homes, home)
        };
        fallback.result = match site.result {
            JitSlot::Group(words, root) => {
                JitSlot::Group(words.map(&mut fresh), root.map(&mut fresh))
            }
            JitSlot::Scalar(id) => JitSlot::Scalar(fresh(id)),
            JitSlot::Root(id) => JitSlot::Root(fresh(id)),
            JitSlot::Empty => JitSlot::Empty,
        };
        for ((dst, mut src), slow) in final_ids
            .into_iter()
            .zip(destinations)
            .zip(components(fallback.result))
        {
            let home = homes[dst as usize];
            if matches!(home, Home::Root(_)) {
                let committed = define(&mut homes, home);
                merge.instructions.push(Op::CopyRoot {
                    src,
                    dst: committed,
                });
                src = committed;
            }
            continuation.parameters.push(
                &mut joins,
                &[success as u32, residual as u32],
                dst,
                [src, slow],
            );
        }
        body.blocks.push(merge);
        body.blocks.push(JitBlock {
            parameters: BlockParams::default(),
            staged_entry: 0,
            instructions: vec![Op::Direct(Box::new(fallback))],
            terminator: jump(exit),
        });
    } else {
        continuation.parameters = merge.parameters;
    }
    body.blocks.push(continuation);
    body.ssa.homes = homes.into_boxed_slice();
    body.ssa.joins = joins.into_boxed_slice();
    Some(start..success)
}
