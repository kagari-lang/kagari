//! Closure creation and invocation must agree on one immutable capture
//! prefix, including when a managed view creates the same closure.
//! A mutable cell has one physical payload for its lifetime. Its root
//! still flows through the ordinary capture bank. Join payload uses
//! across copies and generated entries before selecting any scalar homes.

use super::{Components, EXTERNAL, Frame, VerifiedCompactProgram};
use crate::{
    verify::{lifetimes, operands::Outgoing},
    word::{Opcode, Operands},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::ids::FunctionRef;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Captures {
    payloads: Vec<usize>,
    slots: HashMap<usize, BTreeMap<usize, usize>>,
}

impl Captures {
    pub(super) fn immutable(&mut self, node: usize) {
        self.payloads.push(node);
    }

    pub(super) fn cell(&mut self, body: usize, slot: usize, graph: &mut Components) {
        self.slots
            .entry(body)
            .or_default()
            .insert(slot, graph.node());
    }

    pub(super) fn constrain(
        self,
        program: &VerifiedCompactProgram,
        frames: &BTreeMap<usize, Frame>,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut payloads = self.payloads;
        for (&index, slots) in &self.slots {
            cancel.check()?;
            let flow = program.flow(FunctionRef::new(index));
            let code = &program.decoded[index];
            let mut relevant = vec![false; program.program.functions[index].refs.len()];
            for &slot in slots.keys() {
                cancel.check()?;
                relevant[slot] = true;
            }
            let mut nodes = vec![EXTERNAL; code.len()];
            for block in 0..flow.len() {
                cancel.check()?;
                let mut staged = HashMap::new();
                for i in flow.operations(block) {
                    cancel.check()?;
                    let inst = code[i];
                    match inst.operands {
                        Operands::Ab { a, .. }
                            if matches!(
                                inst.opcode,
                                Opcode::MakeCellRef | Opcode::ReadCellRef | Opcode::WriteCellRef
                            ) && relevant[a as usize] =>
                        {
                            if let Some(site) = frames.get(&index).and_then(|f| f.sites.get(&i)) {
                                nodes[i] = site.value;
                                payloads.push(site.value);
                            }
                        }
                        Operands::Ab { a, .. }
                            if inst.opcode == Opcode::MoveRef && relevant[a as usize] =>
                        {
                            nodes[i] = graph.node();
                        }
                        Operands::Ab { a, b }
                            if inst.opcode == Opcode::MoveToOutRef && relevant[b as usize] =>
                        {
                            staged.insert(a, i);
                        }
                        Operands::MakeClosure {
                            target, ref_base, ..
                        }
                        | Operands::MakeFuture {
                            target, ref_base, ..
                        } => {
                            // Only a unique reaching stage in this block
                            // can connect to the child's exact capture.
                            // Unknown sources and consumers stay managed.
                            if let Some(child) = self.slots.get(&(target as usize)) {
                                let Outgoing::Consume { id, .. } =
                                    flow.operands.operations[i].outgoing
                                else {
                                    unreachable!("verified capture window")
                                };
                                let (window, _) = flow.operands.window(id);
                                for (&slot, &entry) in child.range(..usize::from(window.counts[0]))
                                {
                                    cancel.check()?;
                                    if let Some(&source) = staged.get(&(ref_base + slot as u32)) {
                                        nodes[source] = entry;
                                    } else {
                                        graph.join(entry, EXTERNAL);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    if matches!(
                        flow.operands.operations[i].outgoing,
                        Outgoing::Consume { .. } | Outgoing::Clean
                    ) {
                        staged.clear();
                    }
                }
            }
            lifetimes::connect(
                flow,
                graph,
                &relevant,
                |i| nodes[i],
                |slot| slots[&slot],
                cancel,
            )?;
        }

        // Managed views can change a port's local representation. They
        // cannot change the capture layout seen by the same generated child.
        if payloads.is_empty() {
            return Ok(());
        }
        let mut shared = HashSet::new();
        for node in payloads {
            cancel.check()?;
            shared.insert(graph.root(node));
        }
        for frame in frames.values() {
            cancel.check()?;
            let sig = frame.signature;
            if sig.managed_entry || sig.params != EXTERNAL && sig.result != EXTERNAL {
                for port in [sig.params, sig.result] {
                    if shared.contains(&graph.root(port)) {
                        graph.join(port, EXTERNAL);
                    }
                }
            }
        }
        Ok(())
    }
}
