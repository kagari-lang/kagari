//! Allocate native homes. Canonical Compact inputs remain unchanged.

use super::{Action, Components, EXTERNAL, Frame, Groups};
use crate::{
    verify::{
        NativeInput, VerifiedCompactProgram,
        operands::{Operation, Outgoing, Slot},
        roots,
    },
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{ids::FunctionRef, jit::ComponentHome, layout::transport::GroupLayout};

pub(super) fn slots(op: &Operation) -> impl Iterator<Item = usize> {
    roots::reads(op).chain(roots::writes(op))
}

impl Frame {
    pub(super) fn assign(
        mut self,
        program: &mut VerifiedCompactProgram,
        id: FunctionRef,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<Option<Groups>, Cancelled> {
        let index = id.index();
        let body = program.function(id).expect("verified body");
        let scalars = body.scalars.len();
        let mut plan = Groups {
            outgoing: body.max_out_scalars,
            ..Default::default()
        };
        let mut homes = vec![None; self.shapes.len()];
        let ordinary = self
            .signature
            .capture_at
            .map_or(program.flow(id).inputs[1], u32::from);
        let mut incoming = 0;
        if graph.root(self.signature.params) != EXTERNAL {
            let count = program.flow(id).inputs[0] as usize;
            incoming = count;
            for (slot, home) in homes[..count]
                .iter_mut()
                .enumerate()
                .skip(usize::from(self.signature.prefix))
            {
                cancel.check()?;
                let shape = self.shapes[slot].expect("grouped argument");
                *home = Some(ordinary + u32::from(plan.param_words));
                plan.param_words += shape.width() as u16;
                plan.params.push(shape);
            }
        }
        if graph.root(self.signature.result) != EXTERNAL {
            plan.result = self.signature.shape;
        }
        let params = u32::from(plan.param_words);
        let first =
            scalars + params as usize + program.iteration(id).map_or(0, |p| p.locals().len());
        let mut input = NativeInput {
            flow: program.flow[index].clone(),
            decoded: program.decoded[index].clone(),
            iteration: program.iterations.get(&id).cloned(),
        };
        let flow = &mut input.flow;
        for (&i, site) in &mut self.sites {
            cancel.check()?;
            site.value = graph.root(site.value);
            site.arguments = graph.root(site.arguments);
            if site.arguments != EXTERNAL {
                plan.outgoing = plan.outgoing.max(site.offset as u16);
            }
            if site.value != EXTERNAL {
                for slot in slots(&flow.operands.operations[i]) {
                    if self.shapes[slot].is_some() {
                        homes[slot].get_or_insert(0);
                    }
                }
            }
        }
        // Compact local runs are in declaration order. Preserve adjacency
        // independently of the order in which their definitions appeared.
        for (slot, home) in homes.iter_mut().enumerate().skip(incoming) {
            cancel.check()?;
            if home.is_some() {
                *home = Some((first + plan.locals.len()) as u32);
                let layout = self.shapes[slot].expect("grouped local");
                plan.locals.extend_from_slice(layout.types().as_slice());
            }
        }
        for (logical, &home) in homes.iter().enumerate() {
            cancel.check()?;
            if let Some(first) = home {
                plan.homes.push(ComponentHome {
                    logical: u16::try_from(logical).expect("verified reference bank"),
                    first: u16::try_from(first).expect("budgeted component home"),
                    layout: self.shapes[logical].expect("assigned aggregate"),
                });
            }
        }
        let code = &mut input.decoded;
        if params != 0 {
            if !plan.params[0].has_root() {
                flow.inputs[0] = u32::from(self.signature.prefix);
            }
            flow.inputs[1] += params;
            if let Some(at) = self.signature.capture_at {
                let entry = program.closures[index].as_mut().expect("generated closure");
                entry.refs = flow.inputs[0] as usize;
                entry.scalars += params as usize;
                plan.capture_at = Some(at);
            }
            flow.operands
                .insert_params(ordinary as u16, params as u16, cancel)?;
            for inst in &mut *code {
                cancel.check()?;
                inst.shift_scalar_suffix(ordinary, scalars as u32, params);
            }
            if let Some(iteration) = input.iteration.as_mut() {
                iteration.insert_params(ordinary, params, cancel)?;
            }
        }
        let locals = (first + plan.locals.len()) as u16;
        flow.operands
            .shift_scalars(params as u16 + plan.locals.len() as u16, cancel)?;
        let home = |slot: u32| homes[slot as usize].expect("group home");
        for (&i, site) in &self.sites {
            cancel.check()?;
            let grouped = site.value != EXTERNAL;
            if !grouped && site.arguments == EXTERNAL {
                continue;
            }
            if site.arguments != EXTERNAL
                && let Outgoing::Move(slot) = &mut flow.operands.operations[i].outgoing
            {
                let (Slot::Root(offset) | Slot::Scalar(offset)) = slot;
                *offset = site.window_start as u16;
                continue;
            }
            let base = if site.arguments != EXTERNAL {
                let Outgoing::Consume { id, .. } = flow.operands.operations[i].outgoing else {
                    unreachable!()
                };
                Some(flow.operands.group_window(
                    id,
                    site.window_start as u16..site.offset as u16,
                    site.retained_roots,
                    locals,
                ))
            } else {
                None
            };
            let op = &mut flow.operands.operations[i];
            let action = match code[i].operands {
                Operands::Ab { b, .. }
                    if matches!(
                        code[i].opcode,
                        Opcode::MakeCellRef | Opcode::ReadCellRef | Opcode::WriteCellRef
                    ) =>
                {
                    match code[i].opcode {
                        Opcode::MakeCellRef => op.reads[0] = None,
                        Opcode::ReadCellRef => op.write = None,
                        Opcode::WriteCellRef => op.reads[1] = None,
                        _ => unreachable!(),
                    }
                    Action::Cell {
                        home: home(b),
                        layout: self.shapes[b as usize].expect("verified cell payload"),
                    }
                }
                Operands::AggregateRead {
                    member: AggregateMember::Field(_),
                    dst: local,
                    ..
                }
                | Operands::StructFieldWrite { src: local, .. }
                    if code[i].opcode != Opcode::GetStructFieldScalar =>
                {
                    if code[i].opcode == Opcode::SetStructFieldRef {
                        op.reads[1] = None;
                    } else {
                        op.write = None;
                    }
                    Action::FieldGroup {
                        home: home(local),
                        layout: self.shapes[local as usize].expect("grouped field"),
                        offset: u16::try_from(site.offset).expect("selected field extent"),
                    }
                }
                Operands::MakeArray {
                    base: start, count, ..
                } => {
                    let (base, local_words) = if let Some(base) = base {
                        (base, None)
                    } else {
                        let width = self.shapes[start as usize]
                            .expect("grouped literal")
                            .width() as u32;
                        let base = home(start);
                        debug_assert_eq!(home(start + count - 1), base + (count - 1) * width);
                        op.outgoing = Outgoing::Clean;
                        (
                            base as u16,
                            Some(u16::try_from(count * width).expect("budgeted literal")),
                        )
                    };
                    Action::ArrayLiteral { base, local_words }
                }
                Operands::Abc { b, c, .. } => {
                    let element = match code[i].opcode {
                        Opcode::ArrayGetRef => {
                            op.write = None;
                            c
                        }
                        Opcode::ArraySetRef => {
                            op.reads[2] = None;
                            c
                        }
                        Opcode::ArrayRepeatRef => {
                            op.reads[0] = None;
                            b
                        }
                        _ => unreachable!("grouped array access"),
                    };
                    Action::ArrayGroup {
                        home: home(element),
                        layout: self.shapes[element as usize].expect("grouped element"),
                    }
                }
                Operands::MakeClosure { .. } | Operands::Construct { variant: None, .. }
                    if base.is_some() =>
                {
                    Action::Window {
                        base: base.expect("physical constructor window"),
                        keep_refs: site.retained_roots != 0,
                    }
                }
                Operands::CallNative { result, .. } => {
                    let result = match result {
                        ResultSlot::Ref(slot) => {
                            op.write = None;
                            Some(ComponentHome {
                                logical: slot as u16,
                                first: home(slot) as u16,
                                layout: self.shapes[slot as usize].expect("grouped Buffer read"),
                            })
                        }
                        ResultSlot::Unit => None,
                        ResultSlot::Scalar(_) => unreachable!("verified Buffer transfer"),
                    };
                    Action::BufferGroup { base, result }
                }
                Operands::CallDirect { result, .. } | Operands::CallInterface { result, .. } => {
                    let result = if grouped {
                        let ResultSlot::Ref(slot) = result else {
                            unreachable!()
                        };
                        let layout = self.shapes[slot as usize].expect("call result");
                        if !layout.has_root() {
                            op.write = None;
                        }
                        Some(ComponentHome {
                            logical: slot as u16,
                            first: home(slot) as u16,
                            layout,
                        })
                    } else {
                        None
                    };
                    Action::Call { base, result }
                }
                Operands::A { a } if self.signature.result == EXTERNAL => {
                    // The managed result is defined at this PC, even when
                    // its source slot previously held an unrelated value.
                    op.reads[0] = None;
                    op.write = Some(Slot::Root(a as u16));
                    Action::ReturnEmpty {
                        tag: site.offset as u16,
                    }
                }
                _ => {
                    // Mixed carriers keep the original GC home, including
                    // its lifetime across a call or a suspended operation.
                    if !slots(op).any(|s| self.shapes[s].is_some_and(GroupLayout::has_root)) {
                        op.reads = [None; 3];
                        op.write = None;
                        if !matches!(
                            code[i].opcode,
                            Opcode::MakeEnum | Opcode::MakeTuple | Opcode::MakeStruct
                        ) {
                            op.outgoing = Outgoing::Unchanged;
                        }
                    }
                    self.local_action(code[i], site.offset as u16, home)
                }
            };
            plan.actions.insert(i, action);
        }
        if params != 0 || plan.result.is_some() || !plan.actions.is_empty() {
            program.native_inputs.insert(id, input);
            Ok(Some(plan))
        } else {
            Ok(None)
        }
    }

    fn local_action(
        &self,
        inst: DecodedInstruction,
        offset: u16,
        home: impl Fn(u32) -> u32,
    ) -> Action {
        let layout = |slot: u32| self.shapes[slot as usize].expect("grouped local");
        match inst.operands {
            Operands::MakeTuple { dst, .. }
            | Operands::Construct {
                dst, variant: None, ..
            } => Action::Fields {
                mixed: layout(dst).has_root(),
                dst: home(dst),
                width: layout(dst).width() as u16,
            },
            Operands::TupleField {
                receiver,
                field,
                dst,
            } => match layout(receiver) {
                GroupLayout::RootTuple { root_field, .. } if field == u32::from(root_field) => {
                    Action::RootField { src: receiver, dst }
                }
                GroupLayout::RootTuple { .. } => Action::Field {
                    src: home(receiver),
                    dst,
                },
                _ => Action::Field {
                    src: home(receiver) + field,
                    dst,
                },
            },
            Operands::Ab { a, b } if inst.opcode == Opcode::MoveRef => Action::Copy {
                mixed: layout(b).has_root(),
                dst: home(a),
                src: home(b),
                width: layout(b).width() as u16,
            },
            Operands::Ab { b, .. } => Action::Stage {
                mixed: layout(b).has_root(),
                offset,
                src: home(b),
                width: layout(b).width() as u16,
            },
            Operands::Construct {
                dst,
                variant: Some(tag),
                ..
            } => {
                let tag = tag as u16;
                let payload = match layout(dst) {
                    GroupLayout::RootEnum { root_tag, .. } => u16::from(tag != root_tag),
                    GroupLayout::Enum(shape) => u16::from(shape.has_payload(tag)),
                    GroupLayout::Nested { outer, .. } => outer
                        .nested_width(u64::from(tag))
                        .expect("verified inhabited constructor"),
                    _ => unreachable!("verified enum constructor"),
                };
                Action::Make {
                    mixed: layout(dst).has_root(),
                    dst: home(dst),
                    tag,
                    payload,
                    width: layout(dst).width() as u16,
                }
            }
            Operands::AggregateRead {
                receiver,
                dst,
                member,
                ..
            } => {
                let src = home(receiver);
                match member {
                    AggregateMember::Field(field) => Action::Field {
                        src: src + field,
                        dst,
                    },
                    AggregateMember::Tag => Action::Tag {
                        binary: layout(receiver).binary_enum(),
                        src,
                        dst,
                        expected: None,
                    },
                    AggregateMember::Variant(tag) => Action::Tag {
                        binary: layout(receiver).binary_enum(),
                        src,
                        dst,
                        expected: Some(tag as u16),
                    },
                    AggregateMember::Payload { variant, .. }
                        if inst.opcode == Opcode::GetEnumPayloadRef
                            && layout(receiver).has_root() =>
                    {
                        Action::RootPayload {
                            src,
                            root: receiver,
                            dst,
                            tag: variant as u16,
                        }
                    }
                    AggregateMember::Payload { variant, .. } => {
                        let total = layout(receiver).width() as u16;
                        let width = if inst.opcode == Opcode::GetEnumPayloadRef {
                            2
                        } else {
                            1
                        };
                        Action::Payload {
                            src,
                            offset: total - width,
                            dst: if inst.opcode == Opcode::GetEnumPayloadRef {
                                home(dst)
                            } else {
                                dst
                            },
                            tag: variant as u16,
                            width,
                        }
                    }
                }
            }
            Operands::A { a } => Action::Return {
                src: home(a),
                root: layout(a).has_root().then_some(a),
            },
            _ => unreachable!("verified scalar group"),
        }
    }
}
