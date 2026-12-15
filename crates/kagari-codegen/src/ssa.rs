//! Transient native values for scalar arguments. Each surviving snapshot
//! captures a local at its original move. Only a physical adapter or
//! recovery decides whether these inputs need contiguous storage.
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{CallArgs, JitBody, JitInstruction, ScalarTerminator},
};
use std::{collections::BTreeMap, ops::Range};

/// Definition in one compilation unit, independent of either bank.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Value(pub usize);

/// Moves and calls are keyed by original word PC. A transfer supplies
/// a successor parameter at the end of the named predecessor block.
#[derive(Default)]
pub struct NativeSsa {
    pub types: Vec<ValueType>,
    pub definitions: BTreeMap<usize, Value>,
    pub arguments: BTreeMap<usize, Range<usize>>,
    pub operands: Vec<Value>,
    pub transfers: BTreeMap<usize, Vec<(Value, Value)>>,
}

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    outgoing: BTreeMap<u32, Value>,
}

enum Input {
    Defined(Value),
    Incoming(usize, u32),
}

fn check(cancel: &CancellationToken) -> Result<(), &'static str> {
    cancel
        .check()
        .map_err(|_| "native SSA construction cancelled")
}

impl NativeSsa {
    /// Resolve scalar inputs after projection and binding. A staged
    /// value cannot be used after a consuming operation. Only a value
    /// actually read by a later call needs a block parameter.
    pub fn build(body: &JitBody, cancel: &CancellationToken) -> Result<Self, &'static str> {
        let mut graph = Self::default();
        if body.outgoing_scalars == 0 || body.local_refs != 0 || body.outgoing_refs != 0 {
            return Ok(graph);
        }
        // The projection may have replaced every use with an expansion.
        // Keep only nonempty exits until a call needs a predecessor.
        let mut exits = Vec::new();
        let mut inputs = Vec::new();
        for (index, block) in body.blocks.iter().enumerate() {
            check(cancel)?;
            let mut outgoing = BTreeMap::new();
            let mut consumed = false;
            for op in &block.instructions {
                check(cancel)?;
                let use_site = match op {
                    JitInstruction::Stage {
                        pc,
                        outgoing: dst,
                        src,
                    } => {
                        if *dst as usize >= body.outgoing_scalars {
                            return Err("invalid scalar argument position");
                        }
                        let ty = *body
                            .slots
                            .get(*src as usize)
                            .ok_or("unknown scalar source")?;
                        let def = graph.define(ty);
                        graph.definitions.insert(*pc, def);
                        outgoing.insert(*dst, def);
                        continue;
                    }
                    JitInstruction::Call(site) => match site.args {
                        CallArgs::Snapshot { base, count, .. } => Some((site.pc, base, count)),
                        CallArgs::Banks { .. } => None,
                    },
                    JitInstruction::Direct(site) => site
                        .snapshot
                        .filter(|_| site.sources.is_empty())
                        .map(|base| (site.pc, base, u32::from(site.params[1]))),
                    JitInstruction::Inline(_) | JitInstruction::Dispatch(_) => None,
                    _ => continue,
                };
                if let Some((pc, base, count)) = use_site
                    && count != 0
                {
                    let start = inputs.len();
                    for i in 0..count {
                        check(cancel)?;
                        let key = base
                            .checked_add(i)
                            .ok_or("scalar argument position overflow")?;
                        inputs.push(match outgoing.get(&key) {
                            Some(&value) => Input::Defined(value),
                            None if !consumed => Input::Incoming(index, key),
                            None => return Err("missing scalar argument after call"),
                        });
                    }
                    graph.arguments.insert(pc, start..inputs.len());
                }
                outgoing.clear();
                consumed = true;
            }
            if !outgoing.is_empty() {
                exits.push((index, outgoing));
            }
        }
        let mut blocks = Vec::new();
        graph.operands.reserve(inputs.len());
        for input in inputs {
            check(cancel)?;
            let value = match input {
                Input::Defined(value) => value,
                Input::Incoming(block, slot) => {
                    if blocks.is_empty() {
                        connect(body, &mut blocks, cancel)?;
                        for (index, values) in exits.drain(..) {
                            check(cancel)?;
                            blocks[index].outgoing = values;
                        }
                    }
                    graph.incoming(&mut blocks, block, slot, cancel)?
                }
            };
            graph.operands.push(value);
        }
        Ok(graph)
    }

    fn define(&mut self, ty: ValueType) -> Value {
        let value = Value(self.types.len());
        self.types.push(ty);
        value
    }

    /// Follow pass-through blocks iteratively. Verification requires
    /// clean backedges, so a demanded window definition cannot be cyclic.
    /// The verifier rules out a use through a prior consume on every
    /// path, even on one that contributes no explicit definition.
    /// Cache only pass-through exits. The use block can redefine this
    /// position after the call, independently of the incoming parameter.
    fn incoming(
        &mut self,
        blocks: &mut [Block],
        start: usize,
        slot: u32,
        cancel: &CancellationToken,
    ) -> Result<Value, &'static str> {
        let mut path = vec![(start, 0)];
        loop {
            check(cancel)?;
            let (block, next) = path.last_mut().expect("entry query");
            let preds = &blocks[*block].predecessors;
            if let Some(&pred) = preds.get(*next) {
                *next += 1;
                if !blocks[pred].outgoing.contains_key(&slot) {
                    if path.len() >= blocks.len() {
                        return Err("missing incoming argument");
                    }
                    path.push((pred, 0));
                }
                continue;
            }
            let first = *preds.first().ok_or("missing scalar argument at entry")?;
            let source = |pred: usize| blocks[pred].outgoing[&slot];
            let first = source(first);
            let mut value = first;
            for &pred in &preds[1..] {
                check(cancel)?;
                if source(pred) != first {
                    value = self.define(self.types[first.0]);
                    for &pred in preds {
                        check(cancel)?;
                        self.transfers
                            .entry(pred)
                            .or_default()
                            .push((source(pred), value));
                    }
                    break;
                }
            }
            if *block == start {
                return Ok(value);
            }
            blocks[*block].outgoing.insert(slot, value);
            path.pop();
        }
    }
}

/// Construct predecessors only for nonlocal inputs. A table can name
/// one successor many times, with the same incoming values on each edge.
fn connect(
    body: &JitBody,
    blocks: &mut Vec<Block>,
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    blocks.resize_with(body.blocks.len(), Block::default);
    for (index, block) in body.blocks.iter().enumerate() {
        check(cancel)?;
        let mut edge = |target: usize| -> Result<(), &'static str> {
            check(cancel)?;
            let to = blocks.get_mut(target).ok_or("unknown snapshot successor")?;
            if to.predecessors.last() != Some(&index) {
                to.predecessors.push(index);
            }
            Ok(())
        };
        match &block.terminator {
            ScalarTerminator::Jump { target, poll: None } => edge(*target)?,
            ScalarTerminator::Branch { yes, no, .. } => {
                edge(*yes)?;
                edge(*no)?;
            }
            ScalarTerminator::Switch { cases, default, .. } => {
                edge(*default)?;
                for &(_, target) in cases {
                    edge(target)?;
                }
            }
            ScalarTerminator::Select(select) => {
                edge(select.default)?;
                edge(select.target)?;
            }
            ScalarTerminator::Jump { poll: Some(_), .. }
            | ScalarTerminator::ForLoop { .. }
            | ScalarTerminator::Return { .. }
            | ScalarTerminator::Trap { .. } => {}
        }
    }
    Ok(())
}
