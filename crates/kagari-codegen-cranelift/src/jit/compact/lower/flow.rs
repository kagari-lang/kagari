//! One instantiation of a projected body. Inlining the same function twice
//! needs distinct blocks, definitions and incoming arguments.
use super::{BodyLowering, scalar_type};
use crate::{internal_error, jit::compact::check_cancel};
use cranelift_codegen::ir::{self, InstBuilder};
use cranelift_frontend::FunctionBuilder;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{JitBody, ScalarArguments, ScalarValue},
};
use std::collections::{BTreeMap, btree_map::Entry};

pub(super) struct Flow<'a> {
    pub(super) blocks: Vec<ir::Block>,
    pub(super) arguments: Option<&'a ScalarArguments>,
    values: BTreeMap<usize, ir::Value>,
}

impl<'a> Flow<'a> {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        body: &'a JitBody,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut blocks = Vec::with_capacity(body.blocks.len());
        for _ in &body.blocks {
            check_cancel(cancel)?;
            blocks.push(builder.create_block());
        }
        let arguments = body.arguments.as_deref();
        let mut values = BTreeMap::new();
        // Declare explicit parameters while the blocks are pristine.
        // Every incoming edge names the same parameters in the same order.
        if let Some(ssa) = arguments {
            for input in &ssa.transfers {
                check_cancel(cancel)?;
                let id = input.parameter as usize;
                if let Entry::Vacant(entry) = values.entry(id) {
                    let ty = capture_type(ssa, id)?;
                    let block = *blocks
                        .get(input.to as usize)
                        .ok_or_else(|| internal_error("unknown parameter block"))?;
                    entry.insert(builder.append_block_param(block, scalar_type(ty)?));
                }
            }
        }
        Ok(Self {
            blocks,
            arguments,
            values,
        })
    }

    pub(super) fn block(&self, index: usize) -> Result<ir::Block, BackendCompileError> {
        self.blocks
            .get(index)
            .copied()
            .ok_or_else(|| internal_error("unknown Compact JIT block target"))
    }

    pub(super) fn value(&self, id: usize) -> Result<ir::Value, BackendCompileError> {
        self.values
            .get(&id)
            .copied()
            .ok_or_else(|| internal_error("missing scalar definition"))
    }
}

fn capture_type(ssa: &ScalarArguments, id: usize) -> Result<ValueType, BackendCompileError> {
    let Some(&ScalarValue::Captured(ty)) = ssa.values.get(id) else {
        return Err(internal_error("unknown captured scalar"));
    };
    Ok(ty)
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
    pub(super) fn capture_argument(
        &mut self,
        id: usize,
        src: u32,
    ) -> Result<(), BackendCompileError> {
        let ssa = self
            .flow
            .arguments
            .ok_or_else(|| internal_error("missing scalar arguments"))?;
        let ty = capture_type(ssa, id)?;
        let value = self.read_as(src, ty)?;
        self.flow.values.insert(id, value);
        Ok(())
    }

    pub(super) fn edge(&self, from: usize, to: usize) -> Result<Edge, BackendCompileError> {
        let mut edge = Edge::plain(self.flow.block(to)?);
        if let Some(ssa) = self.flow.arguments {
            let key = (from as u32, to as u32);
            let start = ssa
                .transfers
                .partition_point(|input| (input.from, input.to) < key);
            for input in &ssa.transfers[start..] {
                if (input.from, input.to) != key {
                    break;
                }
                check_cancel(self.cancel)?;
                edge.args
                    .push(self.flow.value(input.value as usize)?.into());
            }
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
