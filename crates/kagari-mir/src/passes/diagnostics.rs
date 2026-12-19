//! Opt-in compiler diagnostics for passes on selected function bodies.

use super::{PassOptions, PassStatistics, Work};
use crate::{
    analysis::{FunctionAnalysis, SlotSet},
    function::MirFunction,
    ids::InstanceId,
    instruction::{Instruction, Terminator},
    verify::VerifiedMirModule,
};
use std::{
    collections::HashMap,
    env, fmt,
    io::{self, Write},
    mem::size_of_val,
    time::Duration,
};

impl Work<'_> {
    pub(super) fn decision(&self, function: &MirFunction, detail: fmt::Arguments<'_>) {
        let Some(trace) = &self.trace else {
            return;
        };
        if trace.selects(function.id) {
            let _ = writeln!(
                io::stderr().lock(),
                "[mir] function={:?} mir_id={} {detail} function_work={} function_limit={}",
                function.name,
                function.id.index(),
                self.used,
                self.limit
            );
        }
    }
}

pub(super) struct Trace {
    // Passes preserve function IDs. Compare Display text, not just counts:
    // rewriting a single operand can leave all instruction counts unchanged.
    selected: HashMap<InstanceId, String>,
    work: usize,
    total: usize,
}

impl Trace {
    pub(super) fn begin(module: &VerifiedMirModule, options: &PassOptions) -> Option<Self> {
        let name = env::var("KAGARI_DEV_MIR").ok()?;
        if name.trim().is_empty() {
            return None;
        }
        let selected: HashMap<_, _> = module
            .functions
            .iter()
            .filter(|function| function.name == name)
            .map(|function| (function.id, function.to_string()))
            .collect();
        if selected.is_empty() {
            return None;
        }
        let trace = Self {
            selected,
            work: 0,
            total: 0,
        };
        let mut out = io::stderr().lock();
        writeln!(
            out,
            "[mir] source={:?} level={:?} function_work_limit={}",
            module.source_name, options.level, options.max_work
        )
        .ok()?;
        trace.dump(&mut out, "before", module).ok()?;
        Some(trace)
    }

    pub(super) fn selects(&self, id: InstanceId) -> bool {
        self.selected.contains_key(&id)
    }

    pub(super) fn begin_function(&mut self) {
        self.work = 0;
    }

    pub(super) fn pass(
        &mut self,
        name: &str,
        elapsed: Duration,
        work: usize,
        success: bool,
        function: &MirFunction,
    ) {
        let cost = work - self.work;
        self.work = work;
        self.total = self.total.saturating_add(cost);
        let mut changed = false;
        if success {
            let previous = self.selected.get_mut(&function.id).expect("traced body");
            let current = function.to_string();
            changed = *previous != current;
            *previous = current;
        }
        let _ = writeln!(
            io::stderr().lock(),
            "[mir] pass={name} mir_id={} function_work={cost} function_time_ns={} ok={success} changed={changed}",
            function.id.index(),
            elapsed.as_nanos()
        );
    }

    pub(super) fn finish(
        self,
        module: &VerifiedMirModule,
        verification: Duration,
        statistics: &PassStatistics,
    ) {
        let mut out = io::stderr().lock();
        let _ = writeln!(
            out,
            "[mir] selected_work_total={} reverify_ns={} module_stats={statistics:?}",
            self.total,
            verification.as_nanos()
        );
        let _ = self.dump(&mut out, "after", module);
    }

    fn dump(
        &self,
        out: &mut impl Write,
        phase: &str,
        module: &VerifiedMirModule,
    ) -> io::Result<()> {
        for function in &module.functions {
            if let Some(body) = self.selected.get(&function.id) {
                let analysis = module
                    .analysis(function.id)
                    .expect("verified function analysis");
                write!(out, "[mir] {phase} {body}")?;
                write_cfg(out, function)?;
                write_analysis(out, analysis)?;
            }
        }
        Ok(())
    }
}

fn write_cfg(out: &mut impl Write, function: &MirFunction) -> io::Result<()> {
    let mut edges = 0;
    let mut branches = 0;
    let mut edge_args = 0;
    let mut moves = 0;
    let mut loads = 0;
    let mut stores = 0;
    let mut call_args = 0;
    let mut max_call_args = 0;
    for (index, block) in function.blocks.iter().enumerate() {
        let term = block.terminator.as_ref().expect("verified terminator");
        branches += usize::from(matches!(term, Terminator::Branch { .. }));
        for (arm, target) in term.successors().iter().enumerate() {
            let args = block.edge_arguments[arm].len();
            edges += 1;
            edge_args += args;
            writeln!(
                out,
                "  cfg bb{index}[{arm}] -> bb{} args={args}",
                target.index()
            )?;
        }
        for instruction in &block.instructions {
            match instruction {
                Instruction::Move { .. } => moves += 1,
                Instruction::LoadLocal { .. } => loads += 1,
                Instruction::StoreLocal { .. } => stores += 1,
                Instruction::Call { args, .. } => {
                    call_args += args.len();
                    max_call_args = max_call_args.max(args.len());
                }
                _ => {}
            }
        }
    }
    // MIR operands are not physical copies: coalescing and staging happen later.
    writeln!(
        out,
        "  blocks={} edges={edges} branches={branches} locals={} temps={} moves={moves} \
         local_loads={loads} local_stores={stores} edge_args={edge_args} \
         call_args={call_args} max_call_args={max_call_args}",
        function.blocks.len(),
        function.locals.len(),
        function.temps.len()
    )
}

fn population(set: &SlotSet) -> u32 {
    (set.temps().count() + set.locals().count()) as u32
}

fn write_analysis(out: &mut impl Write, analysis: &FunctionAnalysis) -> io::Result<()> {
    let mut reachable = 0;
    let mut points = 0;
    let mut peak_live = 0;
    let mut peak_roots = 0;
    let mut point_bitset_bytes = 0;
    for block in &analysis.blocks {
        reachable += usize::from(block.reachable());
        points += block.points.len();
        for point in &block.points {
            // Retained word payload only, including unreachable points. This is
            // not verifier peak memory (headers, allocation and scratch excluded).
            for set in [point.live(), point.roots(), point.debug_available()] {
                point_bitset_bytes += size_of_val(set.retained_words());
            }
            if block.reachable() {
                peak_live = peak_live.max(population(point.live()));
                peak_roots = peak_roots.max(population(point.roots()));
            }
        }
    }
    writeln!(
        out,
        "  reachable_blocks={reachable} points={points} peak_live={peak_live} \
         peak_roots={peak_roots} point_bitset_bytes={point_bitset_bytes}"
    )
}
