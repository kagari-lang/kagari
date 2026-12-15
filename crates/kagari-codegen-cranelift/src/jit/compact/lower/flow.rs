//! One instantiation of a projected body. Inlining the same function twice
//! needs distinct blocks, definitions and incoming arguments.
use super::{BodyLowering, scalar_type};
use crate::{internal_error, jit::compact::check_cancel};
use cranelift_codegen::ir::{self, InstBuilder};
use cranelift_frontend::{FunctionBuilder, Variable};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{EdgeArgument, JitBody},
};
use std::collections::BTreeMap;

pub(super) struct Flow<'a> {
    pub(super) blocks: Vec<ir::Block>,
    pub(super) body: &'a JitBody,
    values: Vec<(ValueType, Variable)>,
    // Borrow the first incoming edge's ordered parameter list at each join.
    parameters: BTreeMap<usize, &'a [EdgeArgument]>,
}

impl<'a> Flow<'a> {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        body: &'a JitBody,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut values = Vec::with_capacity(body.scalars.homes.len());
        for &home in &body.scalars.homes {
            check_cancel(cancel)?;
            let ty = *body
                .slots
                .get(usize::from(home))
                .ok_or_else(|| internal_error("unknown scalar home"))?;
            values.push((ty, builder.declare_var(scalar_type(ty)?)));
        }
        let mut parameters = BTreeMap::new();
        for edge in body
            .scalars
            .transfers
            .chunk_by(|a, b| a.from == b.from && a.to == b.to)
        {
            check_cancel(cancel)?;
            let to = edge[0].to as usize;
            if to >= body.blocks.len() {
                return Err(internal_error("unknown parameter block"));
            }
            parameters.entry(to).or_insert(edge);
        }
        let mut flow = Self {
            blocks: Vec::with_capacity(body.blocks.len()),
            body,
            values,
            parameters,
        };
        for index in 0..body.blocks.len() {
            check_cancel(cancel)?;
            let block = flow.create_block(builder, index, cancel)?;
            flow.blocks.push(block);
        }
        Ok(flow)
    }

    pub(super) fn create_block(
        &self,
        builder: &mut FunctionBuilder<'_>,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<ir::Block, BackendCompileError> {
        let block = builder.create_block();
        if let Some(&inputs) = self.parameters.get(&index) {
            for input in inputs {
                check_cancel(cancel)?;
                let (ty, _) = self.value(input.parameter)?;
                builder.append_block_param(block, scalar_type(ty)?);
            }
        }
        Ok(block)
    }

    // The same definition can be lowered in a successful inline loop
    // and its slow clone. Each entry binds the simultaneous arguments
    // before either copy reads any definition.
    pub(super) fn enter(
        &self,
        builder: &mut FunctionBuilder<'_>,
        index: usize,
        block: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        builder.switch_to_block(block);
        if let Some(&inputs) = self.parameters.get(&index) {
            for (i, input) in inputs.iter().enumerate() {
                check_cancel(cancel)?;
                let (_, var) = self.value(input.parameter)?;
                builder.def_var(var, builder.block_params(block)[i]);
            }
        }
        Ok(())
    }

    pub(super) fn block(&self, index: usize) -> Result<ir::Block, BackendCompileError> {
        self.blocks
            .get(index)
            .copied()
            .ok_or_else(|| internal_error("unknown Compact JIT block target"))
    }

    pub(super) fn value(&self, id: u32) -> Result<(ValueType, Variable), BackendCompileError> {
        self.values
            .get(id as usize)
            .copied()
            .ok_or_else(|| internal_error("missing scalar definition"))
    }

    pub(super) fn home(&self, id: u32) -> Result<u16, BackendCompileError> {
        self.body
            .scalars
            .homes
            .get(id as usize)
            .copied()
            .ok_or_else(|| internal_error("missing scalar home"))
    }
}

pub(super) struct Edge {
    pub(super) block: ir::Block,
    pub(super) args: Vec<ir::BlockArg>,
}

impl Edge {
    pub(super) fn plain(block: ir::Block) -> Self {
        Self {
            block,
            args: Vec::new(),
        }
    }

    pub(super) fn jump(&self, builder: &mut FunctionBuilder<'_>) {
        builder.ins().jump(self.block, &self.args);
    }

    pub(super) fn branch(
        builder: &mut FunctionBuilder<'_>,
        condition: ir::Value,
        yes: &Self,
        no: &Self,
    ) {
        builder
            .ins()
            .brif(condition, yes.block, &yes.args, no.block, &no.args);
    }
}

impl BodyLowering<'_> {
    pub(super) fn entry(&mut self) -> Result<(), BackendCompileError> {
        self.edge(EdgeArgument::ENTRY as usize, 0)?
            .jump(&mut self.builder);
        Ok(())
    }

    pub(super) fn edge(&mut self, from: usize, to: usize) -> Result<Edge, BackendCompileError> {
        let mut edge = Edge::plain(self.flow.block(to)?);
        let key = (from as u32, to as u32);
        let inputs = &self.flow.body.scalars.transfers;
        let start = inputs.partition_point(|input| (input.from, input.to) < key);
        for input in &inputs[start..] {
            if (input.from, input.to) != key {
                break;
            }
            check_cancel(self.cancel)?;
            edge.args.push(self.read(input.value)?.1.into());
        }
        Ok(edge)
    }
}

/// Cranelift's switch accepts bare blocks. Only a target with arguments
/// needs a forwarding jump. Repeated keys share that jump.
#[derive(Default)]
pub(super) struct SwitchEdges(BTreeMap<usize, (ir::Block, Edge)>);

impl SwitchEdges {
    pub(super) fn target(
        &mut self,
        lower: &mut BodyLowering<'_>,
        from: usize,
        to: usize,
    ) -> Result<ir::Block, BackendCompileError> {
        if let Some(&(block, _)) = self.0.get(&to) {
            return Ok(block);
        }
        let edge = lower.edge(from, to)?;
        if edge.args.is_empty() {
            return Ok(edge.block);
        }
        let block = lower.builder.create_block();
        self.0.insert(to, (block, edge));
        Ok(block)
    }

    pub(super) fn finish(self, lower: &mut BodyLowering<'_>) -> Result<(), BackendCompileError> {
        for (block, edge) in self.0.into_values() {
            check_cancel(lower.cancel)?;
            lower.builder.switch_to_block(block);
            edge.jump(&mut lower.builder);
        }
        Ok(())
    }
}
