//! REMOVE IN RE04: map verified SSA edge arguments onto legacy temporary slots.
use crate::bytecode::BytecodeLoweringError;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    module::{BytecodeDebugMetadata, SafeDebugPointKind},
    verifier::BytecodeVerificationError,
};
use kagari_exec::ids::DebugPointId;
use kagari_mir::{
    analysis::FunctionAnalysis,
    function::{BasicBlock, MirCarrier, MirFunction, MirTemp},
    ids::{BlockId, TempId},
    instruction::{Instruction, MirValue, Terminator},
    verify::analyze_legacy_bridge,
};
use kagari_types::ty::Ty;
use std::collections::{BTreeMap, HashMap, VecDeque};

type ScratchSlots = HashMap<(Ty, Option<MirCarrier>), MirValue>;

pub(super) struct LegacyFunction {
    pub(super) function: MirFunction,
    pub(super) analysis: FunctionAnalysis,
}

impl LegacyFunction {
    pub(super) fn prepare(
        original: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, BytecodeLoweringError> {
        if !original
            .blocks
            .iter()
            .any(|block| block.edge_arguments.iter().any(|args| !args.is_empty()))
        {
            return Ok(None);
        }
        let mut function = original.clone();
        let mut scratches = HashMap::new();
        // The clone is emitter-local. Only the sealed original contributes module evidence.
        for (index, block) in original.blocks.iter().enumerate() {
            cancel.check().map_err(|_| {
                BytecodeLoweringError::Verification(BytecodeVerificationError::Cancelled)
            })?;
            function.blocks[index].parameters.clear();
            function.blocks[index].edge_arguments = Default::default();
            let terminator = block.terminator.as_ref().expect("verified terminator");
            for (ordinal, target) in terminator.successors().into_iter().enumerate() {
                let arguments = &block.edge_arguments[ordinal];
                if arguments.is_empty() {
                    continue;
                }
                let parameters = &original.blocks[target.index()].parameters;
                let copies = parallel_copies(&mut function, &mut scratches, parameters, arguments);
                if !copies.is_empty() {
                    insert_copies(&mut function, index, ordinal, target, copies);
                }
            }
        }
        let analysis = analyze_legacy_bridge(&function, cancel)
            .map_err(BytecodeLoweringError::LegacyBridgeAnalysis)?;
        Ok(Some(Self { function, analysis }))
    }

    pub(super) fn retain_source_debug_points(
        &self,
        original: &MirFunction,
        debug: &mut BytecodeDebugMetadata,
    ) {
        // Transport instructions have origins and lexical scopes but aren't source steps.
        let mut transport = self
            .function
            .emission_order()
            .filter_map(|(index, block)| {
                let start = self
                    .analysis
                    .block(BlockId::new(index))
                    .expect("analyzed legacy block")
                    .start_offset();
                let (from, to) = if let Some(source) = original.blocks.get(index) {
                    (source.instructions.len(), block.instructions.len())
                } else {
                    (0, block.instructions.len() + 1)
                };
                (from < to).then_some(start + from..start + to)
            })
            .peekable();
        debug.safe_debug_points.retain(|point| {
            let pc = point.instruction_offset;
            while transport.peek().is_some_and(|range| range.end <= pc) {
                transport.next();
            }
            point.kind == SafeDebugPointKind::FunctionEntry
                || !transport.peek().is_some_and(|range| range.contains(&pc))
        });
        for (index, point) in debug.safe_debug_points.iter_mut().enumerate() {
            point.id = DebugPointId::new(index);
        }
    }
}

fn insert_copies(
    function: &mut MirFunction,
    index: usize,
    ordinal: usize,
    target: BlockId,
    copies: Vec<Instruction>,
) {
    let shim = BlockId::new(function.blocks.len());
    let block = &mut function.blocks[index];
    let span = block.terminator_span;
    let scope = block.terminator_scope.expect("verified terminator scope");
    let count = copies.len();
    match block.terminator.as_mut().expect("verified terminator") {
        Terminator::Jump(_) => {
            block.instructions.extend(copies);
            block
                .instruction_spans
                .extend(vec![span.unwrap_or_default(); count]);
            block.instruction_scopes.extend(vec![scope; count]);
        }
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } => {
            *[then_block, else_block][ordinal] = shim;
            function.blocks.push(BasicBlock {
                parameters: Vec::new(),
                edge_arguments: Default::default(),
                instructions: copies,
                instruction_spans: vec![span.unwrap_or_default(); count],
                instruction_scopes: vec![scope; count],
                terminator: Some(Terminator::Jump(target)),
                terminator_span: span,
                terminator_scope: Some(scope),
            });
        }
        Terminator::Return(_) | Terminator::Unreachable => unreachable!("verified successor"),
    }
}

fn parallel_copies(
    function: &mut MirFunction,
    scratches: &mut ScratchSlots,
    parameters: &[MirValue],
    arguments: &[MirValue],
) -> Vec<Instruction> {
    let mut pending = parameters
        .iter()
        .copied()
        .zip(arguments.iter().copied())
        .filter(|(dst, src)| dst != src)
        .map(|(dst, src)| (dst.temp.index(), (dst, src)))
        .collect::<BTreeMap<_, _>>();
    let mut readers = HashMap::<_, usize>::new();
    for (_, src) in pending.values() {
        *readers.entry(src.temp).or_default() += 1;
    }
    let mut ready = pending
        .values()
        .filter_map(|(dst, _)| (!readers.contains_key(&dst.temp)).then_some(dst.temp.index()))
        .collect::<VecDeque<_>>();
    let mut copies = Vec::with_capacity(pending.len());
    while let Some(index) = ready.pop_front() {
        let (dst, src) = pending.remove(&index).expect("ready edge copy");
        copies.push(Instruction::Move { dst, src });
        let uses = readers.get_mut(&src.temp).expect("pending edge read");
        *uses -= 1;
        if *uses == 0 && pending.contains_key(&src.temp.index()) {
            ready.push_back(src.temp.index());
        }
    }

    // Every remaining destination has a reader, so the remaining copies are
    // disjoint cycles. Save one old value and follow the sources to close each cycle.
    while let Some((_, &(first, _))) = pending.first_key_value() {
        let scratch = scratch_for(function, scratches, first);
        copies.push(Instruction::Move {
            dst: scratch,
            src: first,
        });
        let mut next = first.temp;
        loop {
            let (dst, src) = pending.remove(&next.index()).expect("edge copy cycle");
            if src == first {
                copies.push(Instruction::Move { dst, src: scratch });
                break;
            }
            copies.push(Instruction::Move { dst, src });
            next = src.temp;
        }
    }
    copies
}

fn scratch_for(
    function: &mut MirFunction,
    scratches: &mut ScratchSlots,
    value: MirValue,
) -> MirValue {
    let ty = function.semantic.registers[&value.temp.index()].clone();
    let carrier = function
        .carriers
        .registers
        .get(&value.temp.index())
        .copied();
    *scratches.entry((ty.clone(), carrier)).or_insert_with(|| {
        // Use a fresh temp, never a named local or a slot of a merely representation-equal type.
        let temp = TempId::new(function.temps.len());
        function.temps.push(MirTemp { ty: value.ty });
        function.semantic.registers.insert(temp.index(), ty);
        if let Some(carrier) = carrier {
            function.carriers.registers.insert(temp.index(), carrier);
        }
        MirValue { temp, ty: value.ty }
    })
}

#[cfg(test)]
mod tests {
    use crate::bytecode::lower_to_bytecode;
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
        span::Span,
    };
    use kagari_bytecode::instruction::{BytecodeInstruction as I, JumpTarget};
    use kagari_exec::{
        abi::representation::ValueType, effects::EffectSet, exec_types::ConcreteFunctionIdentity,
        slots::SemanticSlots,
    };
    use kagari_mir::{
        debug::{MirFunctionDebugMetadata, MirLexicalScope},
        function::{BasicBlock, MirFunction, MirModule, MirTemp},
        ids::{BlockId, InstanceId, TempId},
        instruction::{Constant, Instruction, MirValue, Terminator},
        verify::verify_mir,
    };
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    #[test]
    fn same_target_branch_transports_each_edge_independently() {
        let identity = ModuleIdentity::single_file("transport");
        let declaration = DefinitionId::root(identity.clone())
            .unwrap()
            .child(DefinitionKind::Function, "loop_transport", 0)
            .unwrap();
        let tuple = Ty::tuple(vec![Ty::builtin(BuiltinType::I32)]);
        let representations = [ValueType::Bool, ValueType::I32, ValueType::I32]
            .into_iter()
            .chain([ValueType::HeapObject; 5])
            .collect::<Vec<_>>();
        let value = |index| MirValue {
            temp: TempId::new(index),
            ty: representations[index],
        };
        let join = BlockId::new(1);
        let [left, right, extra] = [value(5), value(6), value(7)];
        let span = Span::new(4, 8);
        let entry = vec![
            Instruction::LoadConst {
                dst: value(0),
                constant: Constant::Bool(true),
            },
            Instruction::LoadConst {
                dst: value(1),
                constant: Constant::I32(1),
            },
            Instruction::LoadConst {
                dst: value(2),
                constant: Constant::I32(2),
            },
            Instruction::MakeTuple {
                dst: value(3),
                elements: [value(1)].into_iter().collect(),
            },
            Instruction::MakeTuple {
                dst: value(4),
                elements: [value(2)].into_iter().collect(),
            },
        ];
        let function = MirFunction {
            carriers: Default::default(),
            semantic: SemanticSlots {
                result: Some(Ty::builtin(BuiltinType::Unit)),
                registers: [
                    Ty::builtin(BuiltinType::Bool),
                    Ty::builtin(BuiltinType::I32),
                    Ty::builtin(BuiltinType::I32),
                ]
                .into_iter()
                .chain([(); 5].map(|()| tuple.clone()))
                .enumerate()
                .collect(),
                ..Default::default()
            },
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                declaration,
                arguments: Vec::new(),
                generated: None,
            },
            name: "loop_transport".to_owned(),
            params: Vec::new(),
            return_type: ValueType::Unit,
            locals: Vec::new(),
            temps: representations.iter().map(|&ty| MirTemp { ty }).collect(),
            blocks: vec![
                BasicBlock {
                    parameters: Vec::new(),
                    edge_arguments: [vec![value(3), value(4), value(3)], Vec::new()],
                    instruction_spans: vec![Span::default(); entry.len()],
                    instruction_scopes: vec![0; entry.len()],
                    instructions: entry,
                    terminator: Some(Terminator::Jump(join)),
                    terminator_span: Some(Span::default()),
                    terminator_scope: Some(0),
                },
                BasicBlock {
                    parameters: vec![left, right, extra],
                    edge_arguments: [vec![right, left, left], vec![left, left, right]],
                    instructions: Vec::new(),
                    instruction_spans: Vec::new(),
                    instruction_scopes: Vec::new(),
                    terminator: Some(Terminator::Branch {
                        cond: value(0),
                        then_block: join,
                        else_block: join,
                    }),
                    terminator_span: Some(span),
                    terminator_scope: Some(0),
                },
            ],
            entry: BlockId::new(0),
            effects: EffectSet::allocation(),
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    local: None,
                    parent: None,
                }],
                ..Default::default()
            },
        };
        let raw = MirModule {
            native_targets: Vec::new(),
            interface_instances: Vec::new(),
            external_types: Vec::new(),
            dependencies: Vec::new(),
            structures: Vec::new(),
            enumerations: Vec::new(),
            source_name: "transport".to_owned(),
            identity,
            module_slots: Vec::new(),
            abi: Default::default(),
            functions: vec![function],
        };
        let verified = verify_mir(raw, &CancellationToken::default()).unwrap();
        let code = lower_to_bytecode(&verified).unwrap();
        let function = &code.functions[0];
        let (branch_pc, then_target, else_target) = function
            .instructions
            .iter()
            .enumerate()
            .find_map(|(pc, op)| match op {
                I::Branch {
                    then_target,
                    else_target,
                    ..
                } => Some((pc, then_target.index(), else_target.index())),
                _ => None,
            })
            .expect("legacy branch");
        assert_ne!(then_target, else_target);

        // Label the two tuple references, then replay only the executable moves on each route.
        let mut initial = vec![None; function.slot_count as usize];
        for op in &function.instructions[..branch_pc] {
            match *op {
                I::MakeTuple { dst, .. } => initial[dst.index()] = Some(dst.index()),
                I::Move { dst, src } => initial[dst.index()] = initial[src.index()],
                _ => {}
            }
        }
        assert_eq!(initial[5..8], [Some(3), Some(4), Some(3)]);
        for (start, expected) in [(then_target, [4, 3, 3]), (else_target, [3, 3, 4])] {
            let mut slots = initial.clone();
            let mut pc = start;
            while let I::Move { dst, src } = function.instructions[pc] {
                assert!(function.metadata.roots.slots.contains(&dst));
                assert_eq!(
                    function.metadata.semantic.slots.get(&dst.index()),
                    Some(&tuple)
                );
                slots[dst.index()] = slots[src.index()];
                pc += 1;
            }
            assert_eq!(slots[5..8], expected.map(Some));
            assert_eq!(
                function.instructions[pc],
                I::Jump {
                    target: JumpTarget::new(branch_pc)
                }
            );
            assert!(
                function
                    .metadata
                    .origins
                    .iter()
                    .filter(|origin| (start..=pc).contains(&origin.instruction))
                    .all(|origin| origin.span == span)
            );
            assert!(
                !function
                    .metadata
                    .debug
                    .safe_debug_points
                    .iter()
                    .any(|point| (start..=pc).contains(&point.instruction_offset))
            );
        }
    }
}
