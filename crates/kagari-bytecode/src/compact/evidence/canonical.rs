//! Portable instruction identity: local slots and instruction ordinals, never wire indices.

use crate::compact::{
    catalog::{graph::Graph, require},
    evidence::update_error,
    program::{CompactFunction, CompactModule, SlotType, TypedConstant},
    verify::VerifyError,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use bincode::{DefaultOptions, Options};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{GeneratedEntry, named::NamedContract},
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand,
        limits::{Budget, MAX_NESTED},
    },
};
use std::collections::{HashMap, HashSet};

const FORMAT: u32 = 0x4b424302;
const HEADER: u32 = 0x100;
const REF_VALUE: u32 = 0x101;
const REF_CELL: u32 = 0x102;
const SCALAR_VALUE: u32 = 0x103;
const SCALAR_CELL: u32 = 0x104;
const SWITCH_CASE: u32 = 0x105;

type Operand = CanonicalOperand;

pub(super) struct Context<'a, 'g> {
    graph: &'g Graph<'a>,
    constructed: HashSet<usize>,
}

impl<'a, 'g> Context<'a, 'g> {
    pub(super) fn new(graph: &'g Graph<'a>) -> Self {
        Self {
            graph,
            constructed: HashSet::new(),
        }
    }

    // The compact role requires an exact surviving construction site even without
    // a source manifest. A retained dead site counts, as in MIR's dead-site
    // contract: this records body ownership, not proof of a reachable call.
    pub(super) fn require_constructions(&self, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
        for (index, function) in self.graph.program.functions.iter().enumerate() {
            budget.visit().map_err(update_error)?;
            require(
                !function.is_async || self.constructed.contains(&index),
                "compact async resume has no MakeFuture construction",
            )?;
        }
        Ok(())
    }

    pub(super) fn extract(
        &mut self,
        function: &CompactFunction,
        decoded: &[DecodedInstruction],
        classification: BodyClassification,
        budget: &mut Budget<'_>,
    ) -> Result<BodyRecord, VerifyError> {
        let owner = self.graph.owner(function.identity.module())?;
        let module = &self.graph.program.modules[owner];
        let mut starts = HashMap::new();
        let mut next = 0;
        for (ordinal, instruction) in decoded.iter().enumerate() {
            budget.visit().map_err(update_error)?;
            require(
                instruction.start_pc == next
                    && instruction.next_pc > next
                    && instruction.next_pc <= function.words.len(),
                "compact evidence instruction boundary",
            )?;
            starts.insert(
                next,
                u32::try_from(ordinal)
                    .map_err(|_| VerifyError::Limit("compact instruction ordinal"))?,
            );
            next = instruction.next_pc;
        }
        require(
            next > 0 && next == function.words.len(),
            "compact evidence word coverage",
        )?;
        let mut instructions = Vec::new();
        let mut calls = Vec::new();
        let mut seen_calls = HashSet::new();
        emit(
            &mut instructions,
            HEADER,
            vec![
                length(function.refs.len())?,
                length(function.scalars.len())?,
                unsigned(function.max_out_refs),
                unsigned(function.max_out_scalars),
            ],
            budget,
        )?;
        for (slots, value, cell) in [
            (&function.refs, REF_VALUE, REF_CELL),
            (&function.scalars, SCALAR_VALUE, SCALAR_CELL),
        ] {
            for slot in slots {
                let opcode = match slot {
                    SlotType::Value(_) => value,
                    SlotType::Cell(_) => cell,
                };
                emit(
                    &mut instructions,
                    opcode,
                    vec![Operand::Type(slot.semantic_type().clone())],
                    budget,
                )?;
            }
        }
        let block = Body {
            function,
            module,
            owner,
            starts,
        };
        for instruction in decoded {
            self.instruction(
                &block,
                instruction,
                &mut instructions,
                &mut calls,
                &mut seen_calls,
                budget,
            )?;
        }
        let captures = if matches!(classification, BodyClassification::Resume(_)) {
            // Local verification proves the staged captures have these exact types.
            budget
                .records(function.signature.params.len())
                .map_err(update_error)?;
            function.signature.params.clone()
        } else {
            Vec::new()
        };
        Ok(BodyRecord {
            requirement: BodyRequirement {
                origin: function.identity.clone(),
                calls,
            },
            classification,
            signature: function.signature.clone(),
            captures,
            format: FORMAT,
            instructions: Vec::new(),
            actual_format: FORMAT,
            actual_instructions: instructions,
        })
    }

    fn instruction(
        &mut self,
        body: &Body<'_>,
        instruction: &DecodedInstruction,
        out: &mut Vec<CanonicalInstruction>,
        calls: &mut Vec<CallRequirement>,
        seen_calls: &mut HashSet<u32>,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        budget.visit().map_err(update_error)?;
        let mut opcode = instruction.opcode;
        let branch = |offset| body.branch(instruction.start_pc, offset);
        let operands = match instruction.operands {
            Operands::None => Vec::new(),
            Operands::A { a } => vec![Operand::Local(a)],
            Operands::Ab { a, b } => vec![Operand::Local(a), Operand::Local(b)],
            Operands::Abc { a, b, c } => {
                vec![Operand::Local(a), Operand::Local(b), Operand::Local(c)]
            }
            Operands::Imm { dst, imm } => {
                vec![Operand::Local(dst), Operand::Signed(i64::from(imm))]
            }
            Operands::AluImm { dst, lhs, imm }
                if matches!(
                    opcode,
                    Opcode::AddI32Imm | Opcode::SubI32Imm | Opcode::MulI32Imm
                ) =>
            {
                vec![
                    Operand::Local(dst),
                    Operand::Local(lhs),
                    Operand::Signed(i64::from(imm)),
                ]
            }
            Operands::Index { reg, index } if opcode == Opcode::Switch => {
                let table = body
                    .function
                    .switches
                    .get(index as usize)
                    .ok_or(VerifyError::InvalidProduct("compact evidence switch index"))?;
                emit(
                    out,
                    opcode as u32,
                    vec![
                        Operand::Local(reg),
                        branch(i64::from(table.default))?,
                        length(table.cases.len())?,
                    ],
                    budget,
                )?;
                for case in &table.cases {
                    emit(
                        out,
                        SWITCH_CASE,
                        vec![
                            constant(&case.choice, budget)?,
                            branch(i64::from(case.offset))?,
                        ],
                        budget,
                    )?;
                }
                return Ok(());
            }
            Operands::Index { reg, index }
                if matches!(opcode, Opcode::LoadConst | Opcode::LoadConstWide) =>
            {
                opcode = Opcode::LoadConst;
                let value = body.module.constants.get(index as usize).ok_or(
                    VerifyError::InvalidProduct("compact evidence constant index"),
                )?;
                vec![Operand::Local(reg), constant(value, budget)?]
            }
            Operands::Jump { offset } => {
                opcode = match opcode {
                    Opcode::JumpLong => Opcode::Jump,
                    Opcode::JumpBackLong => Opcode::JumpBack,
                    other => other,
                };
                vec![branch(offset)?]
            }
            Operands::Branch { condition, offset } => {
                opcode = match opcode {
                    Opcode::JumpIfTrueLong => Opcode::JumpIfTrue,
                    Opcode::JumpIfFalseLong => Opcode::JumpIfFalse,
                    other => other,
                };
                vec![Operand::Local(condition), branch(offset)?]
            }
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result,
                target,
            } => {
                let callee = self.callee(body, target)?;
                if seen_calls.insert(target) {
                    budget.records(1).map_err(update_error)?;
                    calls.push(CallRequirement::Direct(callee.identity.clone()));
                }
                let mut operands = vec![Operand::Local(ref_base), Operand::Local(scalar_base)];
                result_operands(&mut operands, result);
                operands.push(Operand::Application(callee.identity.clone()));
                operands
            }
            Operands::MakeFuture {
                ref_base,
                scalar_base,
                dst,
                target,
            } => {
                let resume = self.resume(body, target)?;
                if seen_calls.insert(target) {
                    budget.records(1).map_err(update_error)?;
                    calls.push(CallRequirement::RetainedBody(resume.identity.clone()));
                }
                vec![
                    Operand::Local(ref_base),
                    Operand::Local(scalar_base),
                    Operand::Local(dst),
                    Operand::Application(resume.identity.clone()),
                ]
            }
            Operands::Await { future, result } => {
                let mut operands = vec![Operand::Local(future)];
                result_operands(&mut operands, result);
                operands
            }
            Operands::Field {
                receiver,
                value,
                field,
            } => {
                let reference = body
                    .module
                    .host_fields
                    .get(field as usize)
                    .ok_or(VerifyError::InvalidProduct("compact Host field index"))?;
                vec![
                    Operand::Local(receiver),
                    Operand::Local(value),
                    Operand::Declaration(reference.field().clone()),
                ]
            }
            Operands::Index { .. }
            | Operands::CompareBranch { .. }
            | Operands::CompareBranchImm { .. }
            | Operands::ForLoop { .. }
            | Operands::AluImm { .. } => {
                return Err(VerifyError::InvalidProduct(
                    "unsupported compact evidence opcode",
                ));
            }
        };
        emit(out, opcode as u32, operands, budget)
    }

    fn resume(&mut self, body: &Body<'_>, target: u32) -> Result<&'a CompactFunction, VerifyError> {
        let resume = self.graph.program.functions.get(target as usize).ok_or(
            VerifyError::InvalidProduct("compact MakeFuture target index"),
        )?;
        require(
            matches!(
                resume.identity.generated.as_deref(),
                Some(GeneratedEntry::AsyncResume { .. })
            ) && resume
                .identity
                .matches_creation(Some(&body.function.identity), true),
            "compact MakeFuture target owner or role",
        )?;
        self.constructed.insert(target as usize);
        Ok(resume)
    }

    fn callee(&self, body: &Body<'_>, target: u32) -> Result<&'a CompactFunction, VerifyError> {
        let target = self.graph.program.functions.get(target as usize).ok_or(
            VerifyError::InvalidProduct("compact direct call target index"),
        )?;
        let id = &target.identity.declaration;
        let owner = self.graph.owner(id.module())?;
        let record = self.graph.named(id).ok_or(VerifyError::InvalidProduct(
            "compact direct call target declaration",
        ))?;
        require(
            self.graph.scope(body.owner).contains(&owner)
                && record.visibility.allows(id.module(), &body.module.identity)
                && target.identity.generated.is_none()
                && !target.is_async
                && id.depth() == 1
                && id.occurrence() == Some(0)
                && target.identity.named_declaration().is_some()
                && matches!(&record.contract, NamedContract::Function(function) if function.implementation == CallableImplementation::Script),
            "compact direct call target access or role",
        )?;
        Ok(target)
    }
}

struct Body<'a> {
    function: &'a CompactFunction,
    module: &'a CompactModule,
    owner: usize,
    starts: HashMap<usize, u32>,
}

impl Body<'_> {
    fn branch(&self, base: usize, offset: i64) -> Result<Operand, VerifyError> {
        let pc = i64::try_from(base)
            .ok()
            .and_then(|base| base.checked_add(offset))
            .and_then(|pc| usize::try_from(pc).ok());
        pc.and_then(|pc| self.starts.get(&pc))
            .copied()
            .map(Operand::Block)
            .ok_or(VerifyError::InvalidProduct(
                "compact evidence branch boundary",
            ))
    }
}

fn result_operands(operands: &mut Vec<Operand>, slot: ResultSlot) {
    match slot {
        ResultSlot::Unit => operands.push(Operand::Unsigned(0)),
        ResultSlot::Scalar(index) => operands.extend([Operand::Unsigned(1), Operand::Local(index)]),
        ResultSlot::Ref(index) => operands.extend([Operand::Unsigned(2), Operand::Local(index)]),
    }
}

fn length(value: usize) -> Result<Operand, VerifyError> {
    Ok(unsigned(u32::try_from(value).map_err(|_| {
        VerifyError::Limit("compact canonical record length")
    })?))
}

fn unsigned(value: impl Into<u64>) -> Operand {
    Operand::Unsigned(value.into())
}

fn constant(value: &TypedConstant, budget: &mut Budget<'_>) -> Result<Operand, VerifyError> {
    require(
        value.is_canonical(),
        "noncanonical compact constant in evidence",
    )?;
    let codec = DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian();
    let size = codec
        .serialized_size(value)
        .ok()
        .and_then(|size| usize::try_from(size).ok())
        .ok_or(VerifyError::Limit("compact constant evidence bytes"))?;
    if size > MAX_NESTED {
        return Err(VerifyError::Limit("bytes in a canonical compact literal"));
    }
    budget.bytes(size).map_err(update_error)?;
    codec
        .serialize(value)
        .map(Operand::Bytes)
        .map_err(|_| VerifyError::InvalidProduct("compact constant evidence payload"))
}

fn emit(
    output: &mut Vec<CanonicalInstruction>,
    opcode: u32,
    operands: Vec<Operand>,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    budget.records(1 + operands.len()).map_err(update_error)?;
    output.push(CanonicalInstruction { opcode, operands });
    Ok(())
}
