//! Connect parameter, result and operation nodes before assigning banks.

use super::{
    Components, EXTERNAL, EntryDemand, Frame, Signature, Site, captures::Captures, flat_product,
    windows::Snapshot,
};
use crate::{
    program::{CompactProgram, CompactTarget, contract::BodyRole},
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
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::native::BufferMethod,
    heap::ArrayKind,
    ids::FunctionRef,
    layout::{
        logical::Kind,
        transport::{GroupLayout, ScalarGroup},
    },
};
use kagari_types::ty::Ty;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Dynamic script suppliers keep their argument ABI and can expose a
/// grouped result. Named handles and Native callbacks require managed
/// transport regardless of the demands of other callers.
#[derive(Default)]
struct Ingress {
    external: HashSet<FunctionRef>,
    methods: HashSet<FunctionRef>,
}

impl Ingress {
    fn collect(program: &CompactProgram, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut ingress = Self::default();
        ingress.external.extend(program.entry);
        for module in &program.modules {
            cancel.check()?;
            // Exported calls enter through ordinary verified admission.
            // Only a concrete named handle or callback fixes a managed ABI.
            for table in module.vtables.iter().filter_map(|table| table.definition()) {
                for target in &table.targets {
                    cancel.check()?;
                    if let CompactTarget::Function(id) = target {
                        ingress.methods.insert(*id);
                    }
                }
            }
            for import in &module.native_imports {
                for target in &import.callbacks {
                    cancel.check()?;
                    if let CompactTarget::Function(id) = target {
                        ingress.external.insert(*id);
                    }
                }
            }
        }
        Ok(ingress)
    }

    fn entry(&self, id: FunctionRef, role: BodyRole) -> Option<EntryDemand> {
        if role != BodyRole::Ordinary || self.external.contains(&id) {
            return None;
        }
        if self.methods.contains(&id) {
            return Some(EntryDemand::Interface);
        }
        Some(EntryDemand::DirectOnly)
    }
}

pub(super) fn analyze(
    program: &VerifiedCompactProgram,
    named: &HashSet<FunctionRef>,
    has_buffer: bool,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Frame>, Cancelled> {
    let mut frames = BTreeMap::new();
    let mut shared = Captures::default();
    let shape = |ty: &Ty| program.applications.transport(ty, true, usize::MAX).ok();
    let ingress = Ingress::collect(&program.program, cancel)?;
    let mut signatures = vec![Signature::default(); program.program.functions.len()];
    for (index, body) in program.program.functions.iter().enumerate() {
        cancel.check()?;
        let id = FunctionRef::new(index);
        let mut shapes = Vec::new();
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
        if body.role != BodyRole::Resume {
            // Earlier handles survive publication. Address-taking in this
            // image additionally opens the signature during discovery.
            let entry = ingress
                .entry(id, body.role)
                .filter(|_| !named.contains(&id));
            let count = program.flow(id).inputs[0] as usize;
            let closure = program.closure_entry(id);
            // Removing capture roots must leave every user root at
            // its original index. Scalar users relocate as one suffix.
            let captures = closure.and_then(|entry| {
                let (refs, scalars) = entry.capture_counts();
                (refs == count && refs != 0).then_some(scalars as u16)
            });
            let sig = &mut signatures[index];
            // A contiguous suffix needs no shuffle of the remaining roots.
            // Its members either all keep their own root or all drop it.
            // Dynamic calls always stage the declared user arguments.
            if (entry == Some(EntryDemand::DirectOnly) || captures.is_some())
                && let Some(params) = shapes.get(..count)
                && let Some(prefix) = params.iter().position(Option::is_some)
                && let Some(first) = params[prefix]
                && params[prefix..]
                    .iter()
                    .all(|s| s.is_some_and(|shape| shape.has_root() == first.has_root()))
            {
                sig.prefix = prefix as u16;
                sig.capture_at = captures;
                sig.params = graph.node();
            }
            // A generated entry keeps the declared explicit argument banks,
            // even when its return can use the private product handoff.
            let generated = body.role == BodyRole::Captured
                && closure.is_some_and(|entry| entry.captures().is_empty())
                && !ingress.external.contains(&id)
                && !named.contains(&id);
            if (entry.is_some() || generated)
                && let Some(layout) = shape(&body.signature.result)
                && (!generated || matches!(layout, GroupLayout::Product(_)))
            {
                sig.result = graph.node();
                sig.shape = Some(layout);
            }
        }
        if !shapes.is_empty() || signatures[index].result != EXTERNAL {
            frames.insert(
                index,
                Frame {
                    signature: signatures[index],
                    shapes,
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
    let iteration = program.iteration(id);
    let code = &program.decoded[id.index()];
    let body = &program.program.functions[id.index()];
    let module = program.layout(program.owners[id.index()]);
    // P3 references follow the supplied bodies. Their verified call windows
    // use the declared ABI, with no private placement in this binding pass.
    let signature = |target: u32| signatures.get(target as usize).copied().unwrap_or_default();
    let mut managed_return = false;
    let mut temporaries = Vec::new();
    // The sealed Buffer helper invokes the recursive storage codec.
    let buffer_element = |ty: &Ty| {
        matches!(
            program.storage_layouts().array(ty).physical(),
            ArrayKind::Wide | ArrayKind::Product
        )
    };
    let array = |receiver: u32, opcode: Opcode| {
        let ty = body.refs[receiver as usize]
            .array_element()
            .expect("verified array");
        match program.storage_layouts().array(ty).physical() {
            ArrayKind::Wide => true,
            ArrayKind::Product if opcode == Opcode::ArrayRepeatRef => {
                // Repeat checks declared fields, not the byte recipe shared by
                // a transparent wrapper. Only eligible elements reach this arm.
                program.applications.get(ty).is_some_and(|value| {
                    let fields = &value.cases[0].fields;
                    fields.len() == value.demand.scalars
                        && fields.iter().all(|f| matches!(f.kind, Kind::Scalar(_)))
                })
            }
            ArrayKind::Product => flat_product(program, ty).is_some(),
            _ => false,
        }
    };
    for block in 0..flow.len() {
        cancel.check()?;
        let range = flow.operations(block);
        // A constructor can retire its reference bank locally only when
        // every staged root has been replaced in this block.
        let mut staged = (flow.staged_entry(block) == 0).then_some(0usize);
        for i in range.clone() {
            cancel.check()?;
            // The private plan retired complete clean windows. Never infer
            // another producer from a displaced constructor or protocol call.
            if iteration.is_some_and(|plan| plan.action(i).is_some()) {
                continue;
            }
            let op = &flow.operands.operations[i];
            match code[i].operands {
                // A managed observer may still require a box at return. Do
                // not defer it across any intervening effect or incoming edge.
                Operands::A { a }
                    if code[i].opcode == Opcode::ReturnRef
                        && frame.signature.result != EXTERNAL
                        && (body.role == BodyRole::Captured
                            || matches!(
                                frame.signature.shape,
                                Some(GroupLayout::ProductEnum { .. })
                            ))
                        && !immediate_result(&code[range.start..i], a, frame.signature.shape) =>
                {
                    graph.join(frame.signature.result, EXTERNAL);
                }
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
                    dst,
                    layout,
                    variant: None,
                    ..
                } if !frame.shapes.is_empty() => {
                    let tail = &module.structures[layout as usize];
                    if tail.storage.is_none() && frame.eligible(dst) && staged == Some(0) {
                        frame.sites.entry(i).or_default().value = graph.node();
                    } else if let Some(storage) = &tail.storage
                        && tail
                            .counts
                            .iter()
                            .all(|&count| u16::try_from(count).is_ok())
                        && let Outgoing::Consume { id, .. } = op.outgoing
                        && staged == Some(usize::from(flow.operands.window(id).0.counts[0]))
                    {
                        let node = graph.node();
                        frame.stage(
                            flow,
                            range.start..i,
                            node,
                            Snapshot::Struct(storage),
                            cancel,
                        )?;
                        // Fields consumes only the rewritten snapshot. An unsupported
                        // use or a failed budget must restore its original moves too.
                        if frame.eligible(dst)
                            && let Some(site) = frame.sites.get_mut(&i)
                        {
                            site.value = node;
                        }
                    }
                }
                Operands::AggregateRead {
                    receiver,
                    member: AggregateMember::Field(field),
                    dst,
                    ..
                } if frame.eligible(receiver) => {
                    let ty = body.refs[receiver as usize].semantic_type();
                    let component = program
                        .applications
                        .get(ty)
                        .and_then(|v| v.project(0, field as usize));
                    let width = if code[i].opcode == Opcode::GetStructFieldScalar {
                        Some(1)
                    } else {
                        frame.shapes[dst as usize].map(GroupLayout::width)
                    };
                    if let Some(component) = component
                        && width == Some(component.demand.scalars)
                    {
                        frame.sites.insert(
                            i,
                            Site {
                                value: graph.node(),
                                offset: component.first.scalars,
                                ..Default::default()
                            },
                        );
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
                    if tail
                        .counts
                        .iter()
                        .all(|&count| u16::try_from(count).is_ok())
                        && let Some(storage) = &tail.storage
                        && let StoredField::Inline { offset, layout } =
                            storage.fields[field as usize]
                        && frame.shapes[local as usize]
                            .is_some_and(|s| !s.has_root() && s.width() == layout.words())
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
                        && array(dst, code[i].opcode) =>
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
                            frame.stage(flow, range.start..i, node, Snapshot::Suffix(0), cancel)?;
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
                    if frame.eligible(element) && array(a, code[i].opcode) {
                        frame.sites.entry(i).or_default().value = graph.node();
                    }
                }
                Operands::CallNative { import, result, .. } if !frame.shapes.is_empty() => {
                    // Only a verified sealed import can fix the element bank.
                    // Installation still checks the selected provider before
                    // publishing any prepared body.
                    let module = &program.program.modules[program.owners[id.index()].index()];
                    let native = &module.native_imports[import as usize];
                    let buffer = has_buffer
                        .then(|| BufferMethod::for_id(&native.instance.declaration))
                        .flatten();
                    match (buffer, result) {
                        (Some(BufferMethod::Read), ResultSlot::Ref(dst)) => {
                            if frame.eligible(dst) && buffer_element(&native.signature.result) {
                                frame.sites.entry(i).or_default().value = graph.node();
                            }
                        }
                        (
                            Some(BufferMethod::Write | BufferMethod::ShiftRight),
                            ResultSlot::Unit,
                        ) if staged == Some(2) => {
                            let item = native.signature.params.last().expect("verified element");
                            if buffer_element(item) {
                                frame.stage(
                                    flow,
                                    range.start..i,
                                    graph.node(),
                                    Snapshot::Suffix(1),
                                    cancel,
                                )?;
                            }
                        }
                        // Ordinary providers retain their original arguments. The
                        // general return path can unpack these complete results.
                        (None, ResultSlot::Ref(dst))
                            if matches!(
                                frame.shapes[dst as usize],
                                Some(
                                    GroupLayout::Tuple(ScalarGroup::Two(_)) | GroupLayout::Enum(_)
                                )
                            ) =>
                        {
                            frame.sites.entry(i).or_default().value = graph.node();
                        }
                        _ => {}
                    }
                    if buffer.is_some()
                        && let Some(site) = frame.sites.get_mut(&i)
                    {
                        site.buffer = true;
                    }
                }
                Operands::MakeClosure { target, .. } if signature(target).capture_at.is_some() => {
                    let sig = signature(target);
                    // All creators must supply the same physical prefix.
                    // The generated body cannot select a different view
                    // when the closure is invoked later.
                    frame.stage(
                        flow,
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
                    let sig = signature(target);
                    graph.join(sig.params, EXTERNAL);
                    // Taking a named address fixes its managed result ABI. A
                    // generated closure retains its own checked entry instead.
                    if code[i].opcode == Opcode::MakeFuture
                        || program
                            .closure_entry(FunctionRef::new(target as usize))
                            .is_none()
                    {
                        graph.join(sig.result, EXTERNAL);
                    }
                }
                Operands::CallClosure {
                    result: ResultSlot::Ref(dst),
                    ..
                } if matches!(op.outgoing, Outgoing::Consume { .. })
                    && matches!(
                        frame.shapes.get(dst as usize),
                        Some(Some(GroupLayout::Product(_)))
                    ) =>
                {
                    frame.sites.entry(i).or_default().value = graph.node();
                }
                Operands::CallInterface {
                    result: ResultSlot::Ref(dst),
                    ..
                } if matches!(op.outgoing, Outgoing::Consume { .. }) && frame.eligible(dst) => {
                    // The verified contract fixes the local shape. A dynamic
                    // target chooses its return ABI at dispatch. A managed
                    // target cannot constrain another target or call site.
                    frame.sites.entry(i).or_default().value = graph.node();
                }
                Operands::CallDirect { target, result, .. }
                    if matches!(op.outgoing, Outgoing::Consume { .. }) =>
                {
                    let sig = signature(target);
                    if sig.params != EXTERNAL {
                        let params = graph.node();
                        frame.stage(
                            flow,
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
                Operands::AggregateRead {
                    receiver,
                    member: AggregateMember::Payload { variant, field },
                    dst,
                    ..
                } if code[i].opcode == Opcode::GetEnumPayloadRef
                    && !frame.mixed(receiver as usize) =>
                {
                    // Structural verification fixes the exact field type. Only
                    // retire its root for a complete, matching child group.
                    if field == 0
                        && let Some(child) = frame.payload_group(receiver, variant)
                        && frame.shapes[dst as usize] == Some(child)
                    {
                        frame.sites.entry(i).or_default().value = graph.node();
                    }
                }
                Operands::Construct {
                    dst,
                    variant: Some(tag),
                    ..
                } if staged == Some(1) && frame.payload_group(dst, tag).is_some() => {
                    let node = graph.node();
                    frame.stage(flow, range.start..i, node, Snapshot::Suffix(0), cancel)?;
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
            if let Some(Slot::Root(dst)) = op.write
                && frame.temporary(&code[i..range.end], dst)
                && let Some(site) = frame.sites.get(&i)
                && site.value != EXTERNAL
            {
                temporaries.push(site.value);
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
        frame.keep_local(code, temporaries, graph, cancel)?;
    }
    Ok(())
}

// A returned nominal payload needs both objects at a managed boundary.
// Require its child construction, staging and wrapper to be one suffix.
fn immediate_result(block: &[DecodedInstruction], slot: u32, shape: Option<GroupLayout>) -> bool {
    let Some((last, prior)) = block.split_last() else {
        return false;
    };
    let Operands::Construct { dst, variant, .. } = last.operands else {
        return false;
    };
    if dst != slot {
        return false;
    }
    let (Some(tag), Some(GroupLayout::ProductEnum { product_tag, .. })) = (variant, shape) else {
        return variant.is_none();
    };
    if tag != u32::from(product_tag) {
        return true;
    }
    matches!(prior, [.., child, stage]
        if stage.opcode == Opcode::MoveToOutRef && matches!((child.operands, stage.operands),
            (Operands::Construct { dst, variant: None, .. }, Operands::Ab { b, .. }) if dst == b))
}

impl Frame {
    fn temporary(&self, suffix: &[DecodedInstruction], dst: u16) -> bool {
        let opcode = suffix[0].opcode;
        if opcode == Opcode::CallClosure {
            return true;
        }
        let Some(Some(GroupLayout::ProductEnum { product_tag, .. })) =
            self.shapes.get(usize::from(dst))
        else {
            return false;
        };
        match suffix[0].operands {
            Operands::CallDirect { .. } | Operands::CallInterface { .. } => true,
            // An immediate return is already guarded by immediate_result.
            Operands::Construct {
                variant: Some(tag), ..
            } if tag == u32::from(*product_tag) => !suffix.get(1).is_some_and(|next| {
                next.opcode == Opcode::ReturnRef
                    && matches!(next.operands, Operands::A { a } if a == u32::from(dst))
            }),
            _ => false,
        }
    }

    // A managed observer can require a box at an outer return. Elide a
    // temporary only if its lifetime (including projections and moves) stays
    // local. A direct call may forward an argument into its own result; tie
    // those two caller placements, never the callee or its other callers.
    fn keep_local(
        &self,
        code: &[DecodedInstruction],
        mut pending: Vec<usize>,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if pending.is_empty() {
            return Ok(());
        }
        let mut forwards = HashMap::<usize, Vec<usize>>::new();
        for (&i, site) in &self.sites {
            cancel.check()?;
            if site.target[0] != EXTERNAL
                && matches!(
                    code[i].operands,
                    Operands::CallDirect {
                        result: ResultSlot::Ref(_),
                        ..
                    }
                )
                && let arguments = graph.root(site.arguments)
                && arguments != EXTERNAL
            {
                forwards
                    .entry(arguments)
                    .or_default()
                    .push(graph.root(site.value));
            }
        }
        // Use pre-join representatives throughout the walk. Remove each
        // outgoing list once, including across loop-carried assignments.
        let returned = graph.root(self.signature.result);
        for value in &mut pending {
            cancel.check()?;
            *value = graph.root(*value);
        }
        while let Some(value) = pending.pop() {
            cancel.check()?;
            if value == returned {
                graph.join(value, EXTERNAL);
            }
            if let Some(results) = forwards.remove(&value) {
                for result in results {
                    cancel.check()?;
                    graph.join(value, result);
                    pending.push(result);
                }
            }
        }
        Ok(())
    }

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

    fn payload_group(&self, slot: u32, tag: u32) -> Option<GroupLayout> {
        self.shapes.get(slot as usize)?.as_ref()?.payload_group(tag)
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
        let moves = &flow.operands.operations[i - inputs.len()..i];
        moves
            .iter()
            .all(|op| matches!(op.outgoing, Outgoing::Move(_)))
            && moves
                .iter()
                .any(|op| matches!(op.outgoing, Outgoing::Move(Slot::Root(_))))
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
