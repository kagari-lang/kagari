//! Connect parameter, result and operation nodes before assigning banks.

use super::{
    Components, EXTERNAL, Frame, Signature, Site, captures::Captures, parking, windows::Snapshot,
};
use crate::{
    program::{CompactProgram, CompactTarget},
    verify::{
        VerifiedCompactProgram,
        flow::VerifiedFlow,
        layout::{ModuleLayout, StoredField},
        lifetimes,
        operands::{Outgoing, Slot},
        roots,
    },
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{callable::CallableImplementation, native::BufferMethod},
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, named::NamedContract},
    ids::FunctionRef,
    layout::transport::{GroupLayout, WideEnum},
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{BTreeMap, HashMap, HashSet};

fn key(ty: &Ty) -> Option<(&DefinitionId, &[Ty])> {
    let TyKind::Enum(nominal) = ty.kind() else {
        return None;
    };
    nominal
        .associated_types
        .is_empty()
        .then_some((&nominal.declaration, nominal.arguments.as_slice()))
}

/// Only direct script sites can request grouped transport. A method with
/// reflection or DTO ingress also needs a managed entry. Interface and
/// callback tables keep their declared primary entry.
#[derive(Default)]
struct Ingress<'a> {
    exports: HashSet<&'a DefinitionId>,
    trait_impls: HashSet<&'a DefinitionId>,
    methods: HashSet<FunctionRef>,
    callbacks: HashSet<&'a ConcreteFunctionIdentity>,
}

impl<'a> Ingress<'a> {
    fn collect(program: &'a CompactProgram, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut ingress = Self::default();
        ingress.exports.extend(&program.exports.entry);
        for ns in program.exports.namespaces.values() {
            cancel.check()?;
            for target in ns.functions.values() {
                cancel.check()?;
                ingress.exports.insert(target);
            }
        }
        for module in &program.modules {
            cancel.check()?;
            for record in &module.contract.named_declarations {
                cancel.check()?;
                if let NamedContract::Implementation(header) = &record.contract
                    && header.trait_type.is_some()
                {
                    ingress.trait_impls.insert(&record.declaration);
                }
            }
            // Retained boxes and Native calls resolve through the current
            // publication's tables and admitted imports. Exclude only the
            // exact instances they select, including ancestor suppliers.
            for table in &module.vtables {
                cancel.check()?;
                for target in &table.targets {
                    cancel.check()?;
                    if let CompactTarget::Function(wire) = target {
                        ingress.methods.insert(*wire);
                    }
                }
            }
            for import in &module.native_imports {
                cancel.check()?;
                for callback in &import.callables {
                    cancel.check()?;
                    if callback.implementation == CallableImplementation::Script {
                        ingress.callbacks.insert(&callback.instance);
                    }
                }
            }
        }
        Ok(ingress)
    }

    fn direct(&self, id: FunctionRef, identity: &ConcreteFunctionIdentity) -> bool {
        let key = &identity.declaration;
        if identity.generated.is_some()
            || self.exports.contains(key)
            || self.methods.contains(&id)
            || self.callbacks.contains(identity)
        {
            return false;
        }
        matches!(
            key.kind(),
            Some(DefinitionKind::Function | DefinitionKind::Method)
        )
    }

    fn managed_entry(&self, key: &DefinitionId) -> bool {
        key.kind() == Some(DefinitionKind::Method)
            && !key.parent().is_some_and(|p| self.trait_impls.contains(p))
    }
}

pub(super) fn analyze(
    program: &VerifiedCompactProgram,
    named: &HashSet<FunctionRef>,
    has_buffer: bool,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Frame>, Cancelled> {
    let mut layouts = HashMap::new();
    for module in &program.program.modules {
        cancel.check()?;
        for layout in &module.enumerations {
            cancel.check()?;
            if let Some(shape) = GroupLayout::mixed_enum(layout) {
                layouts.insert((&layout.declaration, layout.arguments.as_slice()), shape);
            } else if let Some(shape) = WideEnum::derive(layout, cancel)? {
                layouts.insert(
                    (&layout.declaration, layout.arguments.as_slice()),
                    GroupLayout::Enum(shape),
                );
            }
        }
    }
    // Every additional wrapper costs a word, so only a known two-word
    // leaf can be a child. A second sweep is independent of declaration
    // order, and cannot chase a cycle or an expanding substitution.
    for module in &program.program.modules {
        cancel.check()?;
        for layout in &module.enumerations {
            cancel.check()?;
            let child = |ty: &Ty| match layouts.get(&key(ty)?)? {
                GroupLayout::Enum(leaf) => Some(*leaf),
                _ => None,
            };
            if let Some(shape) = GroupLayout::nested(layout, child, cancel)? {
                layouts.insert((&layout.declaration, layout.arguments.as_slice()), shape);
            }
        }
    }
    let mut frames = BTreeMap::new();
    let mut shared = Captures::default();
    let shape = |ty: &Ty| match ty.kind() {
        TyKind::Tuple(fields) => GroupLayout::tuple(fields),
        _ => layouts.get(&key(ty)?).copied(),
    };
    let ingress = Ingress::collect(&program.program, cancel)?;
    let mut signatures = vec![Signature::default(); program.program.functions.len()];
    for (index, body) in program.program.functions.iter().enumerate() {
        cancel.check()?;
        let id = FunctionRef::new(index);
        let mut shapes = Vec::new();
        let mut uniform = BTreeMap::new();
        for (slot, ty) in body.refs.iter().enumerate() {
            cancel.check()?;
            if let SlotType::Cell(payload) = ty {
                if shape(payload).is_some_and(|shape| !shape.has_root()) {
                    shared.cell(index, slot, graph);
                }
            } else if let SlotType::Value(ty) = ty
                && let Some(layout) = shape(ty)
            {
                if shapes.is_empty() {
                    shapes.resize(body.refs.len(), None);
                }
                shapes[slot] = Some(layout);
            }
        }
        if !shapes.is_empty() {
            for watch in &body.debug.locals {
                cancel.check()?;
                let slot = watch.slot as usize;
                if watch.bank == SlotBank::Ref && shapes[slot].is_some() {
                    uniform.entry(slot).or_insert_with(|| graph.node());
                }
            }
            parking::constrain(
                &program.park_liveness[index],
                &shapes,
                &mut uniform,
                graph,
                cancel,
            )?;
        }
        // Async factories, awaited inputs and results use the existing
        // managed ABI. A resume body can still own grouped locals.
        if !body.is_async {
            // Earlier handles survive publication. Address-taking in this
            // image additionally opens the signature during discovery.
            let direct = !named.contains(&id) && ingress.direct(id, &body.identity);
            let count = program.flow(id).inputs[0] as usize;
            let captures = if matches!(
                body.identity.generated.as_deref(),
                Some(GeneratedEntry::Closure {
                    kind: ClosureKind::Sync,
                    ..
                })
            ) {
                // Removing capture roots must leave every user root at
                // its original index. Scalar users relocate as one suffix.
                program.closure_entry(id).and_then(|entry| {
                    let (refs, scalars) = entry.capture_counts();
                    (refs == count && refs != 0).then_some(scalars as u16)
                })
            } else {
                None
            };
            if direct || captures.is_some() {
                let sig = &mut signatures[index];
                sig.managed_entry = direct && ingress.managed_entry(&body.identity.declaration);
                // A contiguous suffix needs no shuffle of the remaining roots.
                // Its members either all keep their own root or all drop it.
                if let Some(params) = shapes.get(..count)
                    && let Some(prefix) = params.iter().position(Option::is_some)
                    && let Some(first) = params[prefix]
                    && params[prefix..]
                        .iter()
                        .all(|s| s.is_some_and(|shape| shape.has_root() == first.has_root()))
                {
                    sig.prefix = prefix as u16;
                    sig.capture_at = captures;
                    sig.params = graph.node();
                    if captures.is_some() {
                        shared.immutable(sig.params);
                    }
                }
                if direct && let Some(layout) = shape(&body.signature.result) {
                    sig.result = graph.node();
                    sig.shape = Some(layout);
                }
            }
        }
        if !shapes.is_empty() || signatures[index].result != EXTERNAL {
            frames.insert(
                index,
                Frame {
                    signature: signatures[index],
                    shapes,
                    uniform,
                    sites: BTreeMap::new(),
                },
            );
        }
    }
    for index in 0..program.decoded.len() {
        cancel.check()?;
        let id = FunctionRef::new(index);
        let mut fallback = Frame::default();
        let frame = frames.get_mut(&index).unwrap_or(&mut fallback);
        discover(program, id, frame, &signatures, graph, has_buffer, cancel)?;
        if !fallback.sites.is_empty() {
            frames.insert(index, fallback);
        }
    }
    shared.constrain(program, &frames, graph, cancel)?;
    Ok(frames)
}

// A caller without any group locals can still need a managed-to-group
// adapter. Address-taking affects the function's own ingress contract.
fn discover(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    frame: &mut Frame,
    signatures: &[Signature],
    graph: &mut Components,
    has_buffer: bool,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let flow = program.flow(id);
    let code = &program.decoded[id.index()];
    let body = &program.program.functions[id.index()];
    let module = program.layout(program.owners[id.index()]);
    let mut managed_return = false;
    let array = |receiver: u32| {
        let ty = body.refs[receiver as usize]
            .array_element()
            .expect("verified array");
        program.packed_enums().array(ty).wide()
    };
    for block in 0..flow.len() {
        cancel.check()?;
        let range = flow.operations(block);
        // A constructor can retire its reference bank locally only when
        // every staged root has been replaced in this block.
        let mut staged = (flow.staged_entry(block) == 0).then_some(0usize);
        for i in range.clone() {
            cancel.check()?;
            let op = &flow.operands.operations[i];
            match code[i].operands {
                Operands::A { a }
                    if code[i].opcode == Opcode::ReturnRef
                        && frame.signature.result == EXTERNAL
                        && matches!(
                            frame.shapes.get(a as usize),
                            Some(Some(GroupLayout::Enum(_)))
                        ) =>
                {
                    managed_return = true;
                }
                Operands::Ab { b, .. }
                    if matches!(
                        code[i].opcode,
                        Opcode::MakeCellRef | Opcode::ReadCellRef | Opcode::WriteCellRef
                    ) && frame.eligible(b)
                        && !frame.mixed(b as usize) =>
                {
                    frame.sites.entry(i).or_default().value = graph.node();
                }
                Operands::Construct {
                    layout,
                    variant: None,
                    ..
                } if !frame.shapes.is_empty() => {
                    let tail = &module.structures[layout as usize];
                    if let Some(storage) = &tail.storage
                        && let Outgoing::Consume { id, .. } = op.outgoing
                        && staged == Some(usize::from(flow.operands.window(id).0.counts[0]))
                    {
                        frame.stage(
                            flow,
                            code,
                            range.start..i,
                            graph.node(),
                            Snapshot::Struct(storage),
                            cancel,
                        )?;
                    }
                }
                Operands::AggregateRead {
                    layout,
                    member: AggregateMember::Field(field),
                    dst: local,
                    ..
                }
                | Operands::StructFieldWrite {
                    layout,
                    field,
                    src: local,
                    ..
                } if frame.eligible(local)
                    && matches!(
                        code[i].opcode,
                        Opcode::GetStructFieldRef | Opcode::SetStructFieldRef
                    ) =>
                {
                    let tail = &module.structures[layout as usize];
                    if let Some(storage) = &tail.storage
                        && let StoredField::Wide { offset, layout } = storage.fields[field as usize]
                        && frame.shapes[local as usize] == Some(GroupLayout::Enum(layout))
                    {
                        frame.sites.insert(
                            i,
                            Site {
                                value: graph.node(),
                                offset,
                                ..Default::default()
                            },
                        );
                    }
                }
                Operands::MakeArray { dst, count, .. }
                    if code[i].opcode == Opcode::MakeArrayRef
                        && count != 0
                        && !frame.shapes.is_empty()
                        && array(dst).is_some() =>
                {
                    match &op.outgoing {
                        Outgoing::LocalRefs(run) => {
                            // Parameter words and ordinary local words occupy
                            // distinct ranges. A run crossing that boundary has
                            // no single contiguous scalar window.
                            let boundary = flow.inputs[0];
                            if !(u32::from(run.start) < boundary && boundary < u32::from(run.end))
                                && frame.eligible(run.start.into())
                            {
                                frame.sites.entry(i).or_default().value = graph.node();
                            }
                        }
                        Outgoing::Consume { .. } if staged == Some(count as usize) => {
                            let node = graph.node();
                            frame.stage(
                                flow,
                                code,
                                range.start..i,
                                node,
                                Snapshot::Suffix(0),
                                cancel,
                            )?;
                        }
                        _ => {}
                    }
                }
                Operands::Abc { a, b, c }
                    if matches!(
                        code[i].opcode,
                        Opcode::ArrayGetRef | Opcode::ArraySetRef | Opcode::ArrayRepeatRef
                    ) =>
                {
                    // Only the element changes banks. Receiver and index stay
                    // live, including across allocation of a repeated tail.
                    let element = if code[i].opcode == Opcode::ArrayRepeatRef {
                        b
                    } else {
                        c
                    };
                    if let Some(Some(GroupLayout::Enum(layout))) =
                        frame.shapes.get(element as usize)
                        && array(a) == Some(*layout)
                    {
                        frame.sites.entry(i).or_default().value = graph.node();
                    }
                }
                Operands::CallNative { import, result, .. }
                    if has_buffer && !frame.shapes.is_empty() =>
                {
                    // Only a verified sealed import can fix the element bank.
                    // Installation still checks the selected provider before
                    // publishing any prepared body.
                    let module = &program.program.modules[program.owners[id.index()].index()];
                    let native = &module.native_imports[import as usize];
                    match (BufferMethod::for_id(&native.instance.declaration), result) {
                        (Some(BufferMethod::Read), ResultSlot::Ref(dst)) => {
                            let layout = program
                                .packed_enums()
                                .array(&native.signature.result)
                                .wide();
                            if let Some(Some(GroupLayout::Enum(shape))) =
                                frame.shapes.get(dst as usize)
                                && layout == Some(*shape)
                            {
                                frame.sites.entry(i).or_default().value = graph.node();
                            }
                        }
                        (
                            Some(BufferMethod::Write | BufferMethod::ShiftRight),
                            ResultSlot::Unit,
                        ) if staged == Some(2) => {
                            let item = native.signature.params.last().expect("verified element");
                            if let Some(layout) = program.packed_enums().array(item).wide() {
                                frame.stage(
                                    flow,
                                    code,
                                    range.start..i,
                                    graph.node(),
                                    Snapshot::Buffer(layout),
                                    cancel,
                                )?;
                            }
                        }
                        _ => {}
                    }
                }
                Operands::MakeClosure { target, .. }
                    if signatures[target as usize].capture_at.is_some() =>
                {
                    let sig = signatures[target as usize];
                    // All creators must supply the same physical prefix.
                    // The generated body cannot select a different view
                    // when the closure is invoked later.
                    frame.stage(
                        flow,
                        code,
                        range.start..i,
                        sig.params,
                        Snapshot::Suffix(sig.prefix),
                        cancel,
                    )?;
                    if frame
                        .sites
                        .get(&i)
                        .is_none_or(|site| site.arguments != sig.params)
                    {
                        graph.join(sig.params, EXTERNAL);
                    }
                }
                Operands::MakeClosure { target, .. } | Operands::MakeFuture { target, .. } => {
                    let sig = signatures[target as usize];
                    graph.join(sig.params, EXTERNAL);
                    graph.join(sig.result, EXTERNAL);
                }
                Operands::CallDirect { target, result, .. }
                    if matches!(op.outgoing, Outgoing::Consume { .. }) =>
                {
                    let sig = signatures[target as usize];
                    if sig.params != EXTERNAL {
                        let params = graph.node();
                        frame.stage(
                            flow,
                            code,
                            range.start..i,
                            params,
                            Snapshot::Suffix(sig.prefix),
                            cancel,
                        )?;
                        frame.sites.entry(i).or_default().target[0] = sig.params;
                    }
                    if sig.result != EXTERNAL
                        && let ResultSlot::Ref(dst) = result
                    {
                        let eligible = frame.eligible(dst);
                        let site = frame.sites.entry(i).or_default();
                        if eligible {
                            site.value = graph.node();
                        }
                        site.target[1] = sig.result;
                    }
                }
                Operands::Construct {
                    dst,
                    variant: Some(tag),
                    ..
                } if staged == Some(1)
                    && matches!(
                        frame.shapes.get(dst as usize),
                        Some(Some(GroupLayout::Nested { outer,.. })) if outer.nested_width(u64::from(tag)) == Some(2)
                    ) =>
                {
                    let node = graph.node();
                    frame.stage(
                        flow,
                        code,
                        range.start..i,
                        node,
                        Snapshot::Suffix(0),
                        cancel,
                    )?;
                    if let Some(site) = frame.sites.get_mut(&i) {
                        site.value = node;
                    }
                }
                _ => {
                    let can_construct = staged == Some(0)
                        || (staged == Some(1)
                            && frame.mixed_constructor(flow, &code[range.start..=i], i));
                    frame.local(flow, i, code[i].opcode, can_construct, graph);
                }
            }
            match op.outgoing {
                Outgoing::Move(Slot::Root(_)) => staged = staged.map(|n| n + 1),
                Outgoing::Consume { .. } => staged = Some(0),
                _ => {}
            }
        }
    }

    if managed_return && usize::BITS == 64 {
        frame.empty_returns(module, flow, code, graph, cancel)?;
    }
    if !frame.shapes.is_empty() && (!frame.sites.is_empty() || frame.signature.params != EXTERNAL) {
        frame.connect(flow, graph, cancel)?;
    }
    Ok(())
}

impl Frame {
    // A managed consumer can return a tested empty alternative without
    // forcing the producer to allocate on the other edge. Keep this proof
    // local to the test, its branch and a single-entry return. Neither the
    // condition nor the tested home can be overwritten in between.
    fn empty_returns(
        &mut self,
        module: &ModuleLayout,
        flow: &VerifiedFlow,
        code: &[DecodedInstruction],
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let incoming = flow.incoming(cancel)?;
        for block in 0..flow.len() {
            cancel.check()?;
            let [.., test, branch] = &code[flow.operations(block)] else {
                continue;
            };
            let taken = match branch.opcode {
                Opcode::JumpIfTrue | Opcode::JumpIfTrueLong => true,
                Opcode::JumpIfFalse | Opcode::JumpIfFalseLong => false,
                _ => continue,
            };
            let Operands::AggregateRead {
                receiver,
                layout,
                dst,
                member: AggregateMember::Variant(tested),
            } = test.operands
            else {
                continue;
            };
            if test.opcode != Opcode::TestEnumVariant
                || !matches!(branch.operands, Operands::Branch { condition, .. } if condition == dst)
                || !matches!(
                    self.shapes.get(receiver as usize),
                    Some(Some(GroupLayout::Enum(_)))
                )
            {
                continue;
            }
            let variants = &module.enums[layout as usize].variants;
            for (edge, &target) in flow.successors(block).iter().enumerate() {
                let range = flow.operations(target as usize);
                let tag = if (edge == 1) == taken {
                    tested
                } else if variants.len() == 2 {
                    1 - tested
                } else {
                    continue;
                };
                if incoming[target as usize] == 1
                    && range.len() == 1
                    && variants[tag as usize].counts == [0, 0]
                    && code[range.start].opcode == Opcode::ReturnRef
                    && matches!(code[range.start].operands, Operands::A {a} if a == receiver)
                {
                    self.sites.insert(
                        range.start,
                        Site {
                            value: graph.node(),
                            offset: tag as usize,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn connect(
        &self,
        flow: &VerifiedFlow,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        // Watches and parked masks name logical slots across merges and
        // reuse. Every definition must agree, including managed ingress.
        if !self.uniform.is_empty() {
            for (&slot, &node) in &self.uniform {
                cancel.check()?;
                if slot < flow.inputs[0] as usize {
                    graph.join(node, self.signature.params);
                }
            }
            for block in 0..flow.len() {
                for i in flow.operations(block) {
                    cancel.check()?;
                    for slot in roots::writes(&flow.operands.operations[i]) {
                        if let Some(&node) = self.uniform.get(&slot) {
                            graph
                                .join(node, self.sites.get(&i).map_or(EXTERNAL, |site| site.value));
                        }
                    }
                }
            }
        }
        let relevant = self.shapes.iter().map(Option::is_some).collect::<Vec<_>>();
        lifetimes::connect(
            flow,
            graph,
            &relevant,
            |i| self.sites.get(&i).map_or(EXTERNAL, |site| site.value),
            |slot| {
                if slot < flow.inputs[0] as usize {
                    self.signature.params
                } else {
                    EXTERNAL
                }
            },
            cancel,
        )?;
        Ok(())
    }

    fn eligible(&self, slot: u32) -> bool {
        self.shapes.get(slot as usize).is_some_and(Option::is_some)
    }

    fn mixed(&self, slot: usize) -> bool {
        self.shapes
            .get(slot)
            .copied()
            .flatten()
            .is_some_and(GroupLayout::has_root)
    }

    // A complete adjacent snapshot lets native projection consume the frozen
    // root without a physical store. No intervening transfer or overwrite can
    // invalidate its definition. The caller checked there is one staged root.
    fn mixed_constructor(
        &self,
        flow: &VerifiedFlow,
        block: &[DecodedInstruction],
        i: usize,
    ) -> bool {
        let (inst, prior) = block.split_last().expect("current operation");
        let dst = match inst.operands {
            Operands::Construct {
                dst,
                variant: Some(_),
                ..
            }
            | Operands::MakeTuple { dst, .. } => dst,
            _ => return false,
        };
        if !self.mixed(dst as usize) {
            return false;
        }
        let Outgoing::Consume { id, .. } = flow.operands.operations[i].outgoing else {
            return false;
        };
        let (window, inputs) = flow.operands.window(id);
        if window.counts[0] != 1 || prior.len() < inputs.len() {
            return false;
        }
        let moves = &prior[prior.len() - inputs.len()..];
        moves
            .iter()
            .all(|op| matches!(op.opcode, Opcode::MoveToOutRef | Opcode::MoveToOutScalar))
            && moves.iter().any(|op| op.opcode == Opcode::MoveToOutRef)
    }

    fn local(
        &mut self,
        flow: &VerifiedFlow,
        i: usize,
        opcode: Opcode,
        can_construct: bool,
        graph: &mut Components,
    ) {
        let op = &flow.operands.operations[i];
        let return_value = opcode == Opcode::ReturnRef;
        let supported = match opcode {
            Opcode::MoveRef
            | Opcode::TestEnumVariant
            | Opcode::EnumTag
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetTupleFieldScalar
            | Opcode::GetTupleFieldRef => true,
            Opcode::MakeEnum | Opcode::MakeTuple => can_construct,
            Opcode::ReturnRef => self.signature.result != EXTERNAL,
            _ => false,
        };
        if !supported {
            return;
        }
        // The ordinary struct destination of a mixed projection is
        // not itself part of the aggregate's representation component.
        let mixed_projection =
            matches!(opcode, Opcode::GetEnumPayloadRef | Opcode::GetTupleFieldRef)
                && roots::reads(op).any(|s| self.mixed(s));
        if opcode == Opcode::GetTupleFieldRef && !mixed_projection {
            return;
        }
        let mut refs = roots::reads(op)
            .chain(roots::writes(op).filter(|_| !mixed_projection))
            .peekable();
        if refs.peek().is_none() || !refs.all(|slot| self.eligible(slot as u32)) {
            if return_value {
                graph.join(self.signature.result, EXTERNAL);
            }
            return;
        }
        let value = if return_value {
            self.signature.result
        } else {
            graph.node()
        };
        self.sites.entry(i).or_default().value = value;
    }
}
