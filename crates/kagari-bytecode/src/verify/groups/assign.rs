//! Allocate homes and publish one instruction plan to both engines.

use super::{Action, Components, EXTERNAL, Frame, Groups};
use crate::{
    verify::{
        VerifiedCompactProgram,
        operands::{Operation, Outgoing},
        roots,
    },
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::ids::FunctionRef;
use kagari_types::scalar::BuiltinType;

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
        let ordinary = program.flow(id).inputs[1];
        if graph.root(self.signature.params) != EXTERNAL {
            let count = program.flow(id).inputs[0] as usize;
            for (slot, home) in homes[..count].iter_mut().enumerate() {
                cancel.check()?;
                *home = Some(ordinary + 2 * slot as u32);
                plan.params
                    .push(self.shapes[slot].expect("admitted pair argument"));
            }
        }
        if graph.root(self.signature.result) != EXTERNAL {
            plan.result = self.signature.shape;
        }
        let params = (2 * plan.params.len()) as u32;
        let first =
            scalars + params as usize + program.iteration(id).map_or(0, |p| p.locals().len());
        let flow = &mut program.flow[index];
        for (&i, site) in &mut self.sites {
            cancel.check()?;
            site.value = graph.root(site.value);
            site.arguments = graph.root(site.arguments);
            if site.arguments != EXTERNAL {
                plan.outgoing = plan.outgoing.max(site.offset as u16);
            }
            if site.value != EXTERNAL {
                for slot in slots(&flow.operands.operations[i]) {
                    if homes[slot].is_none() {
                        let shape = self.shapes[slot].expect("closed scalar group");
                        homes[slot] = Some((first + plan.locals.len()) as u32);
                        plan.locals.extend([BuiltinType::U64, shape.integer()]);
                    }
                }
            }
        }
        for (&slot, &node) in &self.watches {
            cancel.check()?;
            if graph.root(node) != EXTERNAL
                && let Some(home) = homes[slot]
            {
                plan.watches.insert(
                    slot as u16,
                    (home as u16, self.shapes[slot].expect("watched pair")),
                );
            }
        }
        if params != 0 || plan.result.is_some() {
            program.inline_targets[index] = None;
        }
        let code = &mut program.decoded[index];
        if params != 0 {
            flow.inputs = [0, ordinary + params];
            flow.operands
                .insert_params(ordinary as u16, params as u16, cancel)?;
            for inst in &mut *code {
                cancel.check()?;
                inst.shift_scalar_suffix(ordinary, scalars as u32, params);
            }
            if let Some(iteration) = program.iterations.get_mut(&id) {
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
            let split_inputs = site.arguments == EXTERNAL && graph.root(site.target[0]) != EXTERNAL;
            if !grouped && site.arguments == EXTERNAL && !split_inputs && site.managed.is_none() {
                continue;
            }
            let base = if site.arguments != EXTERNAL {
                let Outgoing::Consume { id, .. } = flow.operands.operations[i].outgoing else {
                    unreachable!()
                };
                Some(
                    flow.operands
                        .group_call(id, site.offset as u16, locals, cancel)?,
                )
            } else {
                None
            };
            let op = &mut flow.operands.operations[i];
            let action = match code[i].operands {
                Operands::CallDirect { result, .. } => {
                    let result = if grouped {
                        let ResultSlot::Ref(slot) = result else {
                            unreachable!()
                        };
                        op.write = None;
                        Some(home(slot))
                    } else {
                        None
                    };
                    Action::Call {
                        managed: site.managed,
                        split_inputs,
                        base,
                        result,
                    }
                }
                _ => {
                    op.reads = [None; 3];
                    op.write = None;
                    if code[i].opcode != Opcode::MakeEnum {
                        op.outgoing = Outgoing::Unchanged;
                    }
                    self.local_action(code[i], site.offset as u16, home)
                }
            };
            plan.actions.insert(i, action);
        }
        Ok((params != 0 || plan.result.is_some() || !plan.actions.is_empty()).then_some(plan))
    }

    fn local_action(
        &self,
        inst: DecodedInstruction,
        offset: u16,
        home: impl Fn(u32) -> u32,
    ) -> Action {
        match inst.operands {
            Operands::Ab { a, b } if inst.opcode == Opcode::MoveRef => Action::Copy {
                dst: home(a),
                src: home(b),
            },
            Operands::Ab { b, .. } => Action::Stage {
                offset,
                src: home(b),
            },
            Operands::Construct {
                dst,
                variant: Some(tag),
                ..
            } => {
                let tag = tag as u16;
                let active = self.shapes[dst as usize]
                    .expect("pair constructor")
                    .has_payload(tag);
                Action::Make {
                    dst: home(dst),
                    tag,
                    active,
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
                    AggregateMember::Tag => Action::Tag {
                        src,
                        dst,
                        expected: None,
                    },
                    AggregateMember::Variant(tag) => Action::Tag {
                        src,
                        dst,
                        expected: Some(tag as u16),
                    },
                    AggregateMember::Payload { variant, .. } => Action::Payload {
                        src,
                        dst,
                        tag: variant as u16,
                    },
                    _ => unreachable!(),
                }
            }
            Operands::A { a } => Action::Return { src: home(a) },
            _ => unreachable!("verified scalar group"),
        }
    }
}
