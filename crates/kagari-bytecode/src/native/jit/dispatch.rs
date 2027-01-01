//! Rank guarded closure predictions after exact constructor resolution.
//! No prediction proves a closed set. Every arm keeps its live tag check and miss.

use super::calls::direct_call;
use crate::{
    native::{check, scalar::ProjectionError},
    program::{CompactFunction, contract::BodyRole},
    verify::{ClosureEntry, VerifiedCompactProgram},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::SlotType,
    ids::FunctionRef,
    jit::{
        CallSite, CallTarget, ClosureDispatch, ConstructorKind, Home, JitBody, JitInstruction,
        JitSlot, LeafExport, ScalarTerminator,
    },
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet};

const DISPATCH_LIMIT: usize = 8;

type Signature<'a> = (&'a [Ty], &'a Ty);

// Lexicographic priority, best first. Value carriers say nothing about
// mutability of the objects they reference or the need for Host checks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    opaque: bool,
    has_cell: bool,
    target: u32,
}

impl Candidate {
    fn new(target: usize, entry: &ClosureEntry, opaque: bool) -> Self {
        Self {
            opaque,
            has_cell: entry
                .captures()
                .iter()
                .any(|slot| matches!(slot, SlotType::Cell(_))),
            target: target as u32,
        }
    }
}

// Keep one overflow witness for demand and indirect exports. An SSA path
// can improve an earlier opaque prediction of the same body.
fn offer(group: &mut Vec<Candidate>, candidate: Candidate) -> bool {
    if let Some(i) = group.iter().position(|c| c.target == candidate.target) {
        if group[i] <= candidate {
            return false;
        }
        group.remove(i);
    }
    let at = group.partition_point(|c| *c < candidate);
    if at > DISPATCH_LIMIT {
        return false;
    }
    if group.len() > DISPATCH_LIMIT {
        group.pop();
    }
    group.insert(at, candidate);
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Origin {
    Value(u32),
    // Join all returns once per body, independent of caller count.
    Result,
    // Preserve incoming predictions for opaque local loads where
    // the original SSA input is no longer known.
    Opaque,
}

type Definition<'a> = (usize, Signature<'a>, Origin);
type Incoming<'a> = HashMap<Definition<'a>, Vec<Candidate>>;

fn signature(ty: &Ty) -> Option<Signature<'_>> {
    let TyKind::Function { params, result } = ty.kind() else {
        return None;
    };
    Some((params.as_slice(), result.as_ref()))
}

#[derive(Default)]
struct Predictions<'a> {
    targets: Incoming<'a>,
    work: Vec<(Definition<'a>, Candidate)>,
}

impl<'a> Predictions<'a> {
    fn enqueue(&mut self, at: Definition<'a>, candidate: Candidate) {
        if offer(self.targets.entry(at).or_default(), candidate) {
            self.work.push((at, candidate));
        }
    }

    fn propagate(
        &mut self,
        image: &[Option<JitBody>],
        edges: &HashMap<Definition<'a>, Vec<Definition<'a>>>,
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        while let Some((src, candidate)) = self.work.pop() {
            check(cancel)?;
            let (index, key, value) = src;
            if let Origin::Value(input) = value {
                let body = image[index].as_ref().expect("projected use");
                if (input as usize) < body.param_count + body.ref_count {
                    self.enqueue(
                        (index, key, Origin::Opaque),
                        Candidate {
                            opaque: true,
                            ..candidate
                        },
                    );
                }
            }
            if let Some(consumers) = edges.get(&src) {
                for &to in consumers {
                    check(cancel)?;
                    self.enqueue(to, candidate);
                }
            }
        }
        Ok(())
    }
}

fn incoming_targets<'a>(
    program: &'a VerifiedCompactProgram,
    image: &[Option<JitBody>],
    requested: &HashSet<Signature<'_>>,
    cancel: &CancellationToken,
) -> Result<Incoming<'a>, ProjectionError> {
    let functions = &program.program().functions;
    let mut seeds = HashMap::<usize, Vec<Definition>>::new();
    let mut edges = HashMap::<Definition, Vec<Definition>>::new();
    let mut sources = HashSet::new();
    let mut uses = Vec::new();
    for (index, entry) in image.iter().enumerate() {
        check(cancel)?;
        let Some(body) = entry else { continue };
        let function = program
            .function(FunctionRef::new(index))
            .expect("projected caller");
        let inputs = body.param_count + body.ref_count;
        sources.clear();
        let relevant = |id: u32| {
            let slot = match body.ssa.homes[id as usize] {
                Home::Root(slot) | Home::RootWindow(slot) => slot,
                Home::Scalar(_) | Home::Value(_) | Home::Local(_) => return None,
            };
            signature(function.refs[usize::from(slot)].semantic_type())
                .filter(|key| requested.contains(key))
        };
        for join in &body.ssa.joins {
            check(cancel)?;
            for (dst, inputs) in join.columns() {
                check(cancel)?;
                if let Some(key) = relevant(dst) {
                    sources.insert(dst);
                    for &src in inputs {
                        check(cancel)?;
                        uses.push((src, (index, key, Origin::Value(dst))));
                    }
                }
            }
        }
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check(cancel)?;
            match op {
                JitInstruction::Construct(site) => {
                    let ConstructorKind::Closure(id) = site.kind else {
                        continue;
                    };
                    let ty = &functions[id.index()].signature;
                    let key = (ty.params.as_slice(), &ty.result);
                    if requested.contains(&key) {
                        sources.insert(site.dst);
                        seeds.entry(id.index()).or_default().push((
                            index,
                            key,
                            Origin::Value(site.dst),
                        ));
                    }
                }
                JitInstruction::CopyRoot { dst, src } => {
                    if let Some(key) = relevant(*dst) {
                        sources.insert(*dst);
                        uses.push((*src, (index, key, Origin::Value(*dst))));
                    }
                }
                JitInstruction::Direct(site) => {
                    let Some(Some(child)) = image.get(site.target) else {
                        continue;
                    };
                    if let JitSlot::Root(dst) = site.result
                        && let Some(key) = relevant(dst)
                    {
                        sources.insert(dst);
                        edges
                            .entry((site.target, key, Origin::Result))
                            .or_default()
                            .push((index, key, Origin::Value(dst)));
                    }
                    for (input, arg) in site.forwarded_roots(body, child) {
                        check(cancel)?;
                        let slot = input as usize - child.param_count;
                        let ty = program
                            .function(FunctionRef::new(site.target))
                            .expect("projected target")
                            .refs[slot]
                            .semantic_type();
                        if let Some(key) = signature(ty).filter(|key| requested.contains(key)) {
                            uses.push((arg, (site.target, key, Origin::Value(input))));
                        }
                    }
                }
                _ => {}
            }
        }
        for block in &body.blocks {
            check(cancel)?;
            if let ScalarTerminator::Return {
                value: JitSlot::Root(src),
                ..
            } = block.terminator
                && let Some(key) = relevant(src)
            {
                uses.push((src, (index, key, Origin::Result)));
            }
        }
        // A heap load has no SSA edge to the earlier store. Keep the
        // signature's incoming predictions on that operand, even when
        // another arm of the same join has a known constructor. Resolve
        // after scanning all definitions so block order cannot matter.
        for (src, to) in uses.drain(..) {
            check(cancel)?;
            let tracked = (src as usize) < inputs || sources.contains(&src);
            let origin = if tracked {
                Origin::Value(src)
            } else {
                Origin::Opaque
            };
            edges.entry((index, to.1, origin)).or_default().push(to);
        }
    }
    // Index construction sites, not a list of all candidates per signature.
    // Drain each wire before the next: within each (provenance, carrier)
    // class later IDs cannot displace earlier ones, even on cyclic graphs.
    let mut predictions = Predictions::default();
    for wire in 0..functions.len() {
        check(cancel)?;
        let Some(sites) = seeds.remove(&wire) else {
            continue;
        };
        let entry = program
            .closure_entry(FunctionRef::new(wire))
            .expect("generated constructor");
        let candidate = Candidate::new(wire, entry, false);
        for site in sites {
            check(cancel)?;
            predictions.enqueue(site, candidate);
        }
        predictions.propagate(image, &edges, cancel)?;
    }
    Ok(predictions.targets)
}

fn receiver<'a>(
    op: &JitInstruction,
    homes: &[Home],
    function: &'a CompactFunction,
) -> Option<(CallSite, u32, Signature<'a>)> {
    let JitInstruction::Call(call) = op else {
        return None;
    };
    let CallTarget::Closure(receiver) = call.target else {
        return None;
    };
    let Home::Root(slot) = homes[receiver as usize] else {
        return None;
    };
    let ty = function.refs[usize::from(slot)].semantic_type();
    Some((*call, receiver, signature(ty)?))
}

// All closure calls use the managed signature. Match the verified
// explicit bank lengths as well, independently of the hidden prefix.
// IDs belong to this projection, never to the persistent signature or
// the set of (possibly truncated) predictions.
type Exports<'a> = HashMap<(Signature<'a>, usize, usize), u32>;

fn request<'a>(exports: &mut Exports<'a>, key: Signature<'a>, call: CallSite) -> Option<u32> {
    if matches!(call.result, JitSlot::Group(..)) {
        return None;
    }
    let next = u32::try_from(exports.len()).ok()?.checked_add(1)?;
    let shape = (
        key,
        usize::from(call.args.roots),
        usize::from(call.args.scalars.count),
    );
    Some(*exports.entry(shape).or_insert(next))
}

fn mark_exports(
    program: &VerifiedCompactProgram,
    image: &mut [Option<JitBody>],
    exports: Exports<'_>,
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    if exports.is_empty() {
        return Ok(());
    }
    // Iterate every generated declaration, including those beyond the
    // overflow witness. Selection by a lease tag must never be truncated
    // to a prefix of declaration order.
    for (wire, (function, body)) in program.program().functions.iter().zip(image).enumerate() {
        check(cancel)?;
        let Some(body) = body else { continue };
        let Some(entry) = program.closure_entry(FunctionRef::new(wire)) else {
            continue;
        };
        if body.group_result.is_some() || body.scalar_receiver {
            continue;
        }
        let (refs, scalars) = entry.capture_counts();
        let key = (
            function.signature.params.as_slice(),
            &function.signature.result,
        );
        let shape = (key, body.ref_count - refs, body.param_count - scalars);
        if let Some(&signature) = exports.get(&shape)
            && let (Ok(refs), Ok(scalars)) = (refs.try_into(), scalars.try_into())
        {
            body.export_leaf = Some(LeafExport::Closure {
                signature,
                tag: 0,
                refs,
                scalars,
            });
        }
    }
    Ok(())
}

type Targets<'a> = HashMap<Signature<'a>, Vec<Candidate>>;
type Selection<'a> = Vec<(u32, &'a [Candidate])>;

// Reserve a receiver's predictions once, never its live call window. Prefer
// narrower SSA sets before spending the whole caller budget on a wide one.
fn select<'a>(
    index: usize,
    body: &JitBody,
    function: &'a CompactFunction,
    targets: &'a Targets<'_>,
    incoming: &'a Incoming<'_>,
    cancel: &CancellationToken,
) -> Result<Selection<'a>, ProjectionError> {
    let mut selected = Vec::new();
    let rank = |&(value, ids): &(u32, &[Candidate])| (ids[0].opaque, ids.len(), ids[0], value);
    for op in body.blocks.iter().flat_map(|b| &b.instructions) {
        check(cancel)?;
        let Some((_, value, key)) = receiver(op, &body.ssa.homes, function) else {
            continue;
        };
        let Some(fallback) = targets.get(&key) else {
            continue;
        };
        if selected.iter().any(|&(v, _)| v == value) {
            continue;
        }
        let formal = (value as usize) < body.param_count + body.ref_count;
        let ids = match incoming.get(&(index, key, Origin::Value(value))) {
            Some(ids) => ids,
            None if !formal => incoming
                .get(&(index, key, Origin::Opaque))
                .unwrap_or(fallback),
            None => fallback,
        };
        let choice = (value, ids.as_slice());
        let at = selected.partition_point(|item| rank(item) < rank(&choice));
        if at < DISPATCH_LIMIT {
            selected.insert(at, choice);
            selected.truncate(DISPATCH_LIMIT);
        }
    }
    let mut remaining = DISPATCH_LIMIT;
    selected.retain(|(_, ids)| {
        let cost = ids.len().min(DISPATCH_LIMIT);
        if cost > remaining {
            return false;
        }
        remaining -= cost;
        true
    });
    Ok(selected)
}

pub(super) fn specialize(
    program: &VerifiedCompactProgram,
    image: &mut [Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    let mut targets = Targets::new();
    for (wire, body) in program.program().functions.iter().enumerate() {
        check(cancel)?;
        if body.role != BodyRole::Resume
            && let Some(entry) = program.closure_entry(FunctionRef::new(wire))
        {
            let key = (body.signature.params.as_slice(), &body.signature.result);
            offer(
                targets.entry(key).or_default(),
                Candidate::new(wire, entry, true),
            );
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let function = |index| {
        program
            .function(FunctionRef::new(index))
            .expect("projected caller")
    };
    let mut requested = HashSet::new();
    let mut callers = Vec::new();
    let mut singletons = Vec::new();
    for (index, entry) in image.iter().enumerate() {
        check(cancel)?;
        let Some(body) = entry else { continue };
        singletons.clear();
        let mut demand = 0;
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check(cancel)?;
            if let Some((_, _, key)) = receiver(op, &body.ssa.homes, function(index))
                && let Some(ids) = targets.get(&key)
            {
                if demand <= DISPATCH_LIMIT {
                    demand += ids.len();
                }
                if ids.len() > 1 || demand > DISPATCH_LIMIT {
                    requested.insert(key);
                } else {
                    singletons.push(key);
                }
            }
        }
        // Singleton provenance only matters when receivers compete for arms.
        if demand > DISPATCH_LIMIT {
            requested.extend(singletons.iter().copied());
        }
        if demand > 0 {
            callers.push((index, demand > DISPATCH_LIMIT));
        }
    }
    let incoming = if requested.is_empty() {
        Incoming::new()
    } else {
        incoming_targets(program, image, &requested, cancel)?
    };
    let mut exports = Exports::new();
    for (index, pressure) in callers {
        check(cancel)?;
        let body = image[index].as_mut().expect("projected closure caller");
        let function = function(index);
        let locals = [body.refs.len(), body.slots.len()];
        let selected = select(index, body, function, &targets, &incoming, cancel)?;
        for op in body.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            check(cancel)?;
            let Some((call, value, key)) = receiver(op, &body.ssa.homes, function) else {
                continue;
            };
            let Some(fallback) = targets.get(&key) else {
                continue;
            };
            let ids = selected
                .iter()
                .find(|(v, _)| *v == value)
                .map_or(&[][..], |(_, ids)| *ids);
            // Below budget keep full signature coverage after the incoming
            // predictions. Above it always export narrowed or truncated sets.
            let extra = fallback
                .iter()
                .filter(|c| !pressure && !ids.iter().any(|id| id.target == c.target));
            let group: Vec<_> = ids
                .iter()
                .chain(extra)
                .take(DISPATCH_LIMIT)
                .filter_map(|c| direct_call(program, locals, call, Some(c.target)))
                .collect();
            let signature = if group.len() < fallback.len() {
                request(&mut exports, key, call)
            } else {
                None
            };
            if !group.is_empty() || signature.is_some() {
                *op = JitInstruction::Dispatch(Box::new(ClosureDispatch {
                    call,
                    signature,
                    arms: group.into_boxed_slice(),
                }));
            }
        }
    }
    mark_exports(program, image, exports, cancel)
}
