//! Lexical labels hold absolute control heights. Each branch computes its
//! relative depth after opening any edge-specific conditionals.
use crate::{abi::word, function::Lower, invalid, structure::Node};
use kagari_codegen::{
    compact::{
        check_cancel,
        graph::Poll,
        physical::{Emit, call, numeric},
    },
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::{
    abi::representation::ValueType,
    jit::{
        BlockParams, JitSlot, JitTrap, ScalarCondition, ScalarOperand, ScalarTerminator as Term,
        Selection,
    },
    operations::LoopPredicate,
};
use std::collections::BTreeMap;
use wasm_encoder::{BlockType, Instruction as I};

enum Task<'a> {
    Visit(usize),
    Group(&'a [usize]),
    Arm(usize),
    Leave,
    Restore(usize, Option<(u32, Option<i32>)>),
}

impl Lower<'_> {
    pub fn flow(&mut self, nodes: &[Node]) -> Result<(), Error> {
        self.copy(BlockParams::ENTRY, 0)?;
        let mut work = vec![];
        let all;
        if nodes.is_empty() {
            // The initial state local is zero, the implicit entry.
            all = (0..self.body.blocks.len()).collect::<Vec<_>>();
            work.push(Task::Group(&all));
            self.open(I::Block(BlockType::Empty))?;
        } else {
            work.push(Task::Visit(0));
        }
        while let Some(task) = work.pop() {
            self.check_budget()?;
            match task {
                Task::Leave => self.end(),
                Task::Restore(id, old) => {
                    self.end();
                    self.targets[id] = old;
                }
                Task::Group(group) => {
                    self.end();
                    if group.len() == 1 && !nodes.is_empty() {
                        work.push(Task::Visit(group[0]));
                        continue;
                    }
                    // Only siblings in this cycle use the state loop.
                    // Exits still see every enclosing merge and header.
                    self.open(I::Loop(BlockType::Empty))?;
                    work.push(Task::Leave);
                    let header = self.depth;
                    for (i, &id) in group.iter().enumerate().rev() {
                        self.targets[id] = Some((header, Some(i as i32)));
                        self.open(I::Block(BlockType::Empty))?;
                        work.push(Task::Arm(id));
                    }
                    self.op(I::LocalGet(self.state));
                    self.op(I::BrTable(
                        (0..group.len() as u32).collect::<Vec<_>>().into(),
                        0,
                    ));
                }
                Task::Arm(id) => {
                    self.end();
                    work.push(Task::Visit(id));
                }
                Task::Visit(id) => {
                    if let Some(node) = nodes.get(id) {
                        if node.header {
                            self.open(I::Loop(BlockType::Empty))?;
                            work.push(Task::Restore(id, self.targets[id]));
                            self.targets[id] = Some((self.depth, None));
                        }
                        // Fall through to a sole dominated successor. There
                        // is no sibling subtree that needs a merge label.
                        let term = &self.body.blocks[id].terminator;
                        if let Term::Jump { target, .. } = *term
                            && let [group] = node.children.as_slice()
                            && group.as_slice() == [target]
                        {
                            self.instructions(id)?;
                            self.poll(Poll::edge(term))?;
                            self.copy(id as u32, target)?;
                            work.push(Task::Visit(target));
                            continue;
                        }
                        for group in node.children.iter().rev() {
                            self.open(I::Block(BlockType::Empty))?;
                            for (i, &child) in group.iter().enumerate() {
                                let state = (group.len() > 1).then_some(i as i32);
                                self.targets[child] = Some((self.depth, state));
                            }
                            work.push(Task::Group(group));
                        }
                    }
                    self.instructions(id)?;
                    self.terminate(id, &self.body.blocks[id].terminator)?;
                }
            }
        }
        Ok(())
    }

    fn copy(&mut self, from: u32, to: usize) -> Result<(), Error> {
        self.check_budget()?;
        let body = self.body;
        let join = body.blocks[to]
            .parameters
            .lookup(&body.ssa.joins)
            .ok_or_else(|| invalid("invalid join"))?;
        if let Some(join) = join {
            let row = join
                .inputs(from)
                .ok_or_else(|| invalid("missing edge arguments"))?;
            // Snapshot the entire row on the operand stack. All reads
            // precede every write, including swaps and longer cycles.
            let mut writes = Vec::with_capacity(row.len());
            for (dst, src) in row {
                check_cancel(self.cancel)?;
                if self.banked && self.body.root_type(src).is_some() {
                    self.root_edge(src, dst)?;
                    continue;
                }
                let (ty, v) = self.scalar(src)?;
                let (expected, target) = self.scalar(dst)?;
                if ty != expected {
                    return Err(invalid("edge carrier mismatch"));
                }
                if dst != src {
                    self.op(I::LocalGet(v.id));
                    writes.push(target.id);
                }
            }
            for dst in writes.into_iter().rev() {
                self.op(I::LocalSet(dst));
            }
        }
        Ok(())
    }

    fn edge(&mut self, from: usize, to: usize) -> Result<(), Error> {
        self.copy(from as u32, to)?;
        let (label, state) =
            self.targets[to].ok_or_else(|| invalid("missing structured target"))?;
        if let Some(value) = state {
            self.ops([I::I32Const(value), I::LocalSet(self.state)]);
        }
        self.op(I::Br(
            self.depth
                .checked_sub(label)
                .ok_or_else(|| invalid("closed target"))?,
        ));
        Ok(())
    }

    fn branch(
        &mut self,
        id: usize,
        yes: usize,
        no: usize,
        poll: Option<Poll>,
    ) -> Result<(), Error> {
        self.open(I::If(BlockType::Empty))?;
        self.poll(poll)?;
        self.edge(id, yes)?;
        self.end();
        self.edge(id, no)
    }

    fn terminate(&mut self, id: usize, term: &Term) -> Result<(), Error> {
        match *term {
            Term::Trap { pc } => self.fault(pc, JitTrap::Trap),
            Term::Return { pc, value } => self.finish(pc, value),
            Term::Jump { target, .. } => {
                self.poll(Poll::edge(term))?;
                self.edge(id, target)
            }
            Term::Branch { condition, yes, no } => {
                match condition {
                    ScalarCondition::Truthy(slot) => self.op(I::LocalGet(slot + 2)),
                    ScalarCondition::EqualI32 { lhs, rhs } => {
                        self.ops([I::LocalGet(lhs + 2), I::LocalGet(rhs + 2), I::I32Eq])
                    }
                    ScalarCondition::LessI32 { lhs, rhs } => {
                        let right = match rhs {
                            ScalarOperand::Slot(slot) => I::LocalGet(slot + 2),
                            ScalarOperand::Immediate(n) => I::I32Const(n),
                        };
                        self.ops([I::LocalGet(lhs + 2), right, I::I32LtS]);
                    }
                }
                self.branch(id, yes, no, None)
            }
            Term::ForLoop {
                pc,
                predicate,
                index,
                next,
                limit,
                step,
                back,
                exit,
            } => {
                let bits = numeric::step(self, pc as usize, index, next, step)?;
                let cmp = match (predicate, bits == 64) {
                    (LoopPredicate::Less, true) => I::I64LtS,
                    (LoopPredicate::Less, false) => I::I32LtS,
                    (LoopPredicate::NotEqual, true) => I::I64Ne,
                    (LoopPredicate::NotEqual, false) => I::I32Ne,
                };
                self.ops([I::LocalGet(next + 2), I::LocalGet(limit + 2), cmp]);
                self.branch(id, back, exit, Poll::edge(term))
            }
            Term::Switch {
                slot,
                ref cases,
                default,
            } => self.switch(id, slot, cases, default),
            Term::Select(ref table) => self.selection(id, table),
            Term::NativeFailure { .. } => Err(Error::unsupported("Runtime failure transfer")),
        }
    }

    fn switch(
        &mut self,
        from: usize,
        slot: u32,
        cases: &[(u64, usize)],
        default: usize,
    ) -> Result<(), Error> {
        let (_, key) = self.scalar(slot)?;
        let mut labels = BTreeMap::new();
        for to in cases.iter().map(|&(_, to)| to).chain([default]) {
            check_cancel(self.cancel)?;
            labels.insert(to, 0);
        }
        for (i, depth) in labels.values_mut().enumerate() {
            self.open(I::Block(BlockType::Empty))?;
            *depth = i as u32;
        }
        let low = cases.first().map_or(0, |row| row.0 as i32);
        if key.bits <= 32
            && cases
                .iter()
                .enumerate()
                .all(|(i, &(k, _))| k as i32 == low.wrapping_add(i as i32))
        {
            let depths: Vec<_> = cases.iter().map(|row| labels[&row.1]).collect();
            self.ops([
                I::LocalGet(key.id),
                I::I32Const(low),
                I::I32Sub,
                I::BrTable(depths.into(), labels[&default]),
            ]);
        } else {
            for &(k, to) in cases {
                self.check_budget()?;
                self.op(I::LocalGet(key.id));
                if key.bits == 64 {
                    self.ops([I::I64Const(k as i64), I::I64Eq]);
                } else {
                    self.ops([I::I32Const(k as i32), I::I32Eq]);
                }
                self.op(I::BrIf(labels[&to]));
            }
            self.op(I::Br(labels[&default]));
        }
        for to in labels.into_keys() {
            self.end();
            self.edge(from, to)?;
        }
        Ok(())
    }

    fn selection(&mut self, from: usize, table: &Selection) -> Result<(), Error> {
        // One inner exit per value and a shared hit edge. The selector
        // is evaluated before either destination can be overwritten.
        self.open(I::Block(BlockType::Empty))?;
        self.open(I::Block(BlockType::Empty))?;
        for _ in &table.values {
            self.open(I::Block(BlockType::Empty))?;
        }
        let len = table.values.len() as u32;
        self.ops([
            I::LocalGet(table.slot + 2),
            I::I32Const(table.low),
            I::I32Sub,
            I::BrTable((0..len).collect::<Vec<_>>().into(), len),
        ]);
        for (i, &value) in table.values.iter().enumerate() {
            self.end();
            self.ops([
                I::I32Const(value),
                I::LocalTee(table.dst[0] + 2),
                I::LocalSet(table.dst[1] + 2),
            ]);
            for id in table.dst {
                self.mirror(id)?;
            }
            self.op(I::Br(len - i as u32));
        }
        self.end();
        self.edge(from, table.default)?;
        self.end();
        self.edge(from, table.target)
    }

    pub fn pack(&mut self, id: u32) -> Result<(), Error> {
        let (ty, reg) = self.scalar(id)?;
        self.op(I::LocalGet(reg.id));
        if reg.bits < 64 {
            self.op(if ty == ValueType::I32 {
                I::I64ExtendI32S
            } else {
                I::I64ExtendI32U
            });
        }
        Ok(())
    }

    fn finish(&mut self, pc: usize, value: JitSlot) -> Result<(), Error> {
        if pc >= JitTrap::PC_LIMIT {
            return Err(invalid("return PC"));
        }
        match (value, self.body.group_result) {
            (JitSlot::Root(_), None) if self.banked => self.op(I::I64Const(0)),
            (JitSlot::Empty, None) => self.op(I::I64Const(0)),
            (JitSlot::Scalar(id), None) => self.pack(id)?,
            (JitSlot::Group(ids, None), Some(group))
                if !group.root && ids.width() == group.words.width() =>
            {
                for (i, &id) in ids.as_slice().iter().enumerate() {
                    if self.body.value_type(id) != Some(group.words.as_slice()[i]) {
                        return Err(invalid("group result type"));
                    }
                    self.op(I::LocalGet(1));
                    self.pack(id)?;
                    self.op(I::I64Store(word(i as u64 * 8)));
                }
                self.op(I::I64Const(0));
            }
            _ => return Err(Error::unsupported("non-scalar result")),
        }
        self.exit(call::success(pc, None));
        Ok(())
    }
}
