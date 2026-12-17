//! One instantiation of a projected body. Inlining the same function twice
//! needs distinct blocks, definitions and incoming arguments.
use super::{BodyLowering, Ingress, abi};
use crate::{internal_error, jit::compact::check_cancel};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{BlockParams, DirectCall, GroupResult, Home, JitBody, JitSlot, Join},
    layout::{storage::PackedEnum, transport::ScalarGroup},
};
use std::collections::BTreeMap;

/// Scalar definitions live in CLIF. A reference definition identifies
/// the current collector-maintained root, never a saved object address.
#[derive(Clone, Copy)]
enum Binding {
    // An expanded region reads the exact snapshot at its call. Only a
    // new SSA definition can overwrite the same physical home.
    Input {
        ty: ValueType,
        value: ir::Value,
        home: u16,
    },
    // Only a core which cannot publish or collect borrows this immutable
    // prefix. Cold branches pay for their own loads at the point of use.
    Capture {
        ty: ValueType,
        base: ir::Value,
        home: u16,
    },
    Scalar {
        ty: ValueType,
        var: Variable,
        home: u16,
    },
    Root {
        home: u32,
        // A typed input or stable projection chain is valid from the
        // point its outer receiver was admitted. A guarded cast is not.
        admitted: Option<ir::Block>,
        payload: Option<Variable>,
    },
    // StageRoot already preserved the incoming value in the outgoing
    // window. The type witness has no address the consumer can load.
    RootWindow,
}

/// Non-root components available independently of the immediate word.
/// Always keyed by an exact SSA definition within one instantiation.
#[derive(Clone, Copy)]
pub(super) enum EnumValue {
    Constructed { tag: u16, bits: Option<ir::Value> },
    Loaded { layout: PackedEnum, code: ir::Value },
    // One binding per instantiation. A cloned recovery loop can enter
    // the same join again with a different set of block arguments.
    Joined { layout: PackedEnum, code: Variable },
}

pub(super) struct Flow<'a> {
    pub(super) blocks: Vec<ir::Block>,
    pub(super) body: &'a JitBody,
    values: Vec<Binding>,
    pub(super) enums: BTreeMap<u32, EnumValue>,
    // The current continuation handles the matched arm. Consume the
    // other edge at the immediate terminator, even if the test lives on.
    pub(super) pending_branch: Option<(u32, ir::Block)>,
}

impl<'a> Flow<'a> {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        body: &'a JitBody,
        packed: &BTreeMap<u32, PackedEnum>,
        ingress: Ingress,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut values = Vec::with_capacity(body.ssa.homes.len());
        if let Ingress::Core {
            block,
            environment: Some(env),
            ..
        } = ingress
        {
            let base = builder.block_params(block)[2];
            for (index, &ty) in body.slots[..env.scalars].iter().enumerate() {
                check_cancel(cancel)?;
                let Some(&Home::Scalar(home)) = body.ssa.homes.get(index) else {
                    return Err(internal_error("missing scalar capture"));
                };
                if usize::from(home) != index {
                    return Err(internal_error("incorrect scalar capture home"));
                }
                values.push(Binding::Capture { ty, base, home });
            }
        }
        Self::declare(builder, body, packed, values, cancel)
    }

    pub(super) fn expanded(
        lower: &mut BodyLowering<'a>,
        body: &'a JitBody,
        site: &DirectCall,
        captures: &[ir::Value],
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut values = Vec::with_capacity(body.ssa.homes.len());
        lower.bind_scalars(site, body, 0, captures, |ty, value| {
            let index = values.len();
            let Some(&Home::Scalar(home)) = body.ssa.homes.get(index) else {
                return Err(internal_error("missing expanded scalar input"));
            };
            if usize::from(home) != index {
                return Err(internal_error("incorrect expanded scalar home"));
            }
            values.push(Binding::Input { ty, value, home });
            Ok(())
        })?;
        let packed = &lower.compilation.plans[site.target].summary.packed_joins;
        Self::declare(&mut lower.builder, body, packed, values, cancel)
    }

    fn declare(
        builder: &mut FunctionBuilder<'_>,
        body: &'a JitBody,
        packed: &BTreeMap<u32, PackedEnum>,
        mut values: Vec<Binding>,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let inputs = body.param_count..body.param_count + body.ref_count;
        for &home in &body.ssa.homes[values.len()..] {
            check_cancel(cancel)?;
            let binding = match home {
                Home::Scalar(home) => {
                    let ty = *body
                        .slots
                        .get(usize::from(home))
                        .ok_or_else(|| internal_error("unknown scalar home"))?;
                    Binding::Scalar {
                        ty,
                        var: builder.declare_var(abi::scalar_type(ty)?),
                        home,
                    }
                }
                Home::Root(home) if usize::from(home) < body.refs.len() => Binding::Root {
                    home: home.into(),
                    payload: None,
                    admitted: if inputs.contains(&values.len()) {
                        builder.current_block()
                    } else {
                        None
                    },
                },
                Home::RootWindow(ty) if usize::from(ty) < body.refs.len() => Binding::RootWindow,
                Home::Root(_) | Home::RootWindow(_) => {
                    return Err(internal_error("unknown root declaration"));
                }
            };
            values.push(binding);
        }
        let mut enums = BTreeMap::new();
        for (&id, &layout) in packed {
            check_cancel(cancel)?;
            let code = builder.declare_var(types::I64);
            enums.insert(id, EnumValue::Joined { layout, code });
        }
        let mut flow = Self {
            blocks: Vec::with_capacity(body.blocks.len()),
            body,
            values,
            enums,
            pending_branch: None,
        };
        for index in 0..body.blocks.len() {
            check_cancel(cancel)?;
            let block = flow.create_block(builder, index, cancel)?;
            flow.blocks.push(block);
        }
        Ok(flow)
    }

    fn join(&self, index: usize) -> Option<&'a Join> {
        self.body.blocks[index].parameters.get(&self.body.ssa.joins)
    }

    pub(super) fn create_block(
        &self,
        builder: &mut FunctionBuilder<'_>,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<ir::Block, BackendCompileError> {
        let block = builder.create_block();
        if let Some(join) = self.join(index) {
            for id in join.parameters() {
                check_cancel(cancel)?;
                if let Binding::Scalar { ty, .. } = self.binding(id)? {
                    builder.append_block_param(block, abi::scalar_type(ty)?);
                } else if matches!(self.enums.get(&id), Some(EnumValue::Joined { .. })) {
                    builder.append_block_param(block, types::I64);
                }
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
        if let Some(join) = self.join(index) {
            let mut i = 0;
            for id in join.parameters() {
                check_cancel(cancel)?;
                if let Binding::Scalar { var, .. } = self.binding(id)? {
                    builder.def_var(var, builder.block_params(block)[i]);
                    i += 1;
                } else if let Some(&EnumValue::Joined { code, .. }) = self.enums.get(&id) {
                    builder.def_var(code, builder.block_params(block)[i]);
                    i += 1;
                }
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

    fn binding(&self, id: u32) -> Result<Binding, BackendCompileError> {
        self.values
            .get(id as usize)
            .copied()
            .ok_or_else(|| internal_error("missing native definition"))
    }

    pub(super) fn read(
        &self,
        builder: &mut FunctionBuilder<'_>,
        id: u32,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        match self.binding(id)? {
            Binding::Capture { ty, base, home } => Ok((
                ty,
                abi::load_parameter(
                    builder,
                    base,
                    usize::from(home),
                    ty,
                    MemFlagsData::trusted().with_readonly().with_can_move(),
                )?,
            )),
            Binding::Input { ty, value, .. } => Ok((ty, value)),
            Binding::Scalar { ty, var, .. } => Ok((ty, builder.use_var(var))),
            _ => Err(internal_error("expected scalar operand")),
        }
    }

    pub(super) fn value(&self, id: u32) -> Result<(ValueType, Variable), BackendCompileError> {
        match self.binding(id)? {
            Binding::Scalar { ty, var, .. } => Ok((ty, var)),
            _ => Err(internal_error("expected writable scalar definition")),
        }
    }

    // A join can give each component a fresh SSA name. Runtime reconstructs
    // the group from adjacent physical homes, whose types Flow::new checked.
    pub(super) fn group_types(
        &self,
        ids: ScalarGroup<u32>,
    ) -> Result<&[ValueType], BackendCompileError> {
        let first = self.scalar_home(ids.as_slice()[0])?;
        for (index, &id) in ids.as_slice().iter().enumerate().skip(1) {
            if first.checked_add(index as u16) != Some(self.scalar_home(id)?) {
                return Err(internal_error("noncontiguous scalar group"));
            }
        }
        let start = usize::from(first);
        Ok(&self.body.slots[start..start + ids.width()])
    }

    pub(super) fn check_group(
        &self,
        slot: JitSlot,
        expected: Option<GroupResult>,
    ) -> Result<(), BackendCompileError> {
        match (slot, expected) {
            (JitSlot::Group(ids, root), Some(shape))
                if root.is_some() == shape.root
                    && self.group_types(ids)? == shape.words.as_slice() =>
            {
                if let Some(id) = root {
                    self.root(id)?;
                }
                Ok(())
            }
            (JitSlot::Group(..), _) | (_, Some(_)) => {
                Err(internal_error("inconsistent scalar group result"))
            }
            _ => Ok(()),
        }
    }

    pub(super) fn scalar_home(&self, id: u32) -> Result<u16, BackendCompileError> {
        match self.binding(id)? {
            Binding::Input { home, .. }
            | Binding::Capture { home, .. }
            | Binding::Scalar { home, .. } => Ok(home),
            Binding::Root { .. } | Binding::RootWindow => {
                Err(internal_error("missing scalar home"))
            }
        }
    }

    pub(super) fn bind_payload(&mut self, dst: u32, value: Variable) {
        let Binding::Root { payload, .. } = &mut self.values[dst as usize] else {
            unreachable!()
        };
        *payload = Some(value);
    }

    pub(super) fn payload(&self, id: u32) -> Option<Variable> {
        match self.values[id as usize] {
            Binding::Root { payload, .. } => payload,
            _ => None,
        }
    }

    pub(super) fn admission(&self, id: u32) -> Option<ir::Block> {
        match self.values[id as usize] {
            Binding::Root { admitted, .. } => admitted,
            _ => None,
        }
    }

    pub(super) fn inherit_admission(&mut self, dst: u32, src: u32) {
        self.set_admission(dst, self.admission(src));
    }

    pub(super) fn set_admission(&mut self, dst: u32, source: Option<ir::Block>) {
        if let Binding::Root { admitted, .. } = &mut self.values[dst as usize] {
            *admitted = source;
        }
    }

    pub(super) fn root(&self, id: u32) -> Result<u32, BackendCompileError> {
        match self.binding(id)? {
            Binding::Root { home, .. } => Ok(home),
            _ => Err(internal_error("expected local root definition")),
        }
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
        self.edge(BlockParams::ENTRY as usize, 0)?
            .jump(&mut self.builder);
        Ok(())
    }

    pub(super) fn edge(&mut self, from: usize, to: usize) -> Result<Edge, BackendCompileError> {
        let mut edge = Edge::plain(self.flow.block(to)?);
        if let Some(join) = self.flow.join(to) {
            let inputs = join
                .inputs(from as u32)
                .ok_or_else(|| internal_error("missing native edge inputs"))?;
            // Local roots use the same home on each path. Window inputs
            // may come from different homes, already staged at the use
            // position. Neither may pass raw addresses across a transfer.
            for (parameter, value) in inputs {
                check_cancel(self.cancel)?;
                if let Binding::Scalar { .. } = self.flow.binding(parameter)? {
                    edge.args.push(self.read(value)?.1.into());
                } else if let Some(&EnumValue::Joined { layout, .. }) =
                    self.flow.enums.get(&parameter)
                {
                    // Only the scalar ordinal crosses this edge. If the
                    // definition appears later in emission order, derive
                    // the same code from its live managed word.
                    edge.args.push(self.pack_enum(layout, value)?.into());
                }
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
