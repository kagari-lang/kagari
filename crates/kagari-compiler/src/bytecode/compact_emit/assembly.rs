#[cfg(debug_assertions)]
use crate::bytecode::compact_emit::slots::Edges;
use crate::bytecode::compact_emit::{EmitError, check_cancel, check_limit, function_error};
use kagari_base::{cancellation::CancellationToken, span::Span};
#[cfg(debug_assertions)]
use kagari_bytecode::word::decode_at;
use kagari_bytecode::{
    program::ConstantOperand,
    program::{Origin, PcOrigin, SwitchCase, SwitchTable, TypedConstant},
    word::{
        CompactOp, EncodedInstruction, Opcode, Operands, check_function_word_count, encode,
        is_back_edge_offset, needs_long_jump, needs_wide_register, read::InstructionWords,
    },
};
use kagari_exec::decode_limits::MAX_TABLE_RECORDS;
use kagari_mir::function::MirFunction;
use kagari_types::scalar::BuiltinType;
#[cfg(debug_assertions)]
use std::{
    env,
    io::{self, Write},
};

#[derive(Clone, Copy)]
pub(super) struct Label(usize);

enum Instruction {
    Fixed(EncodedInstruction),
    Relative {
        form: Relative,
        target: Label,
        words: usize,
    },
    Switch {
        words: EncodedInstruction,
        cases: Vec<(i32, Label)>,
        default: Label,
    },
    Transfer {
        target: Label,
        condition: Option<(u32, bool)>,
        words: usize,
        long: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Relative {
    Compare {
        opcode: Opcode,
        invert: bool,
        lhs: u32,
        rhs: u32,
    },
    CompareImm {
        invert: bool,
        lhs: u32,
        imm: i8,
    },
    Loop {
        opcode: Opcode,
        index: u32,
        limit: u32,
        step: i8,
        back_edge: Span,
    },
}

impl Relative {
    fn form(self, offset: i64) -> (Opcode, Operands) {
        match self {
            Self::Compare {
                opcode,
                invert,
                lhs,
                rhs,
            } => (
                opcode,
                Operands::CompareBranch {
                    lhs,
                    rhs,
                    invert,
                    offset,
                },
            ),
            Self::CompareImm { invert, lhs, imm } => (
                Opcode::JumpIfLtI32Imm,
                Operands::CompareBranchImm {
                    lhs,
                    imm: i32::from(imm),
                    invert,
                    offset,
                },
            ),
            Self::Loop {
                opcode,
                index,
                limit,
                step,
                ..
            } => (
                opcode,
                Operands::ForLoop {
                    index,
                    limit,
                    step: i32::from(step),
                    offset,
                },
            ),
        }
    }
}

struct Point {
    instruction: Instruction,
    span: Span,
}

pub(super) struct Assembly<'a> {
    function: &'a MirFunction,
    points: Vec<Point>,
    labels: Vec<Option<usize>>,
    switch_count: usize,
    switch_cases: usize,
}

pub(super) struct Assembled {
    pub(super) words: Vec<CompactOp>,
    pub(super) origins: Vec<PcOrigin>,
    pub(super) switches: Vec<SwitchTable>,
    /// Word PC for each instruction boundary, followed by the end PC.
    pub(super) pcs: Vec<usize>,
}

#[cfg(debug_assertions)]
impl Assembled {
    pub(super) fn trace(
        &self,
        name: &str,
        locals: [usize; 2],
        outgoing: [u32; 2],
        edges: &[Edges],
    ) {
        if name.is_empty() || env::var("KAGARI_DEV_MIR").as_deref() != Ok(name) {
            return;
        }
        let edge_moves: usize = edges.iter().flatten().map(Vec::len).sum();
        let mut moves = 0usize;
        let mut arguments = 0usize;
        let mut immediates = 0usize;
        let mut branches = 0usize;
        for &pc in &self.pcs[..self.pcs.len() - 1] {
            let instruction = decode_at(&self.words, pc).expect("assembled instruction");
            let op = instruction.opcode;
            match op {
                Opcode::MoveRef | Opcode::MoveScalar => moves += 1,
                Opcode::MoveToOutRef | Opcode::MoveToOutScalar => arguments += 1,
                Opcode::LoadImmI
                | Opcode::NumericBinaryImm
                | Opcode::AddI32Imm
                | Opcode::SubI32Imm
                | Opcode::MulI32Imm
                | Opcode::RemI32Imm
                | Opcode::AddI64Imm
                | Opcode::SubI64Imm
                | Opcode::JumpIfLtI32Imm => immediates += 1,
                _ => {}
            }
            branches +=
                usize::from(instruction.branch_offset_base().is_some() || op == Opcode::Switch);
        }
        let _ = writeln!(
            io::stderr().lock(),
            "[compact] {name} instructions={} words={} branches={branches} immediates={immediates} value_moves={} edge_moves={edge_moves} argument_moves={arguments} refs={} scalars={} out_refs={} out_scalars={}",
            self.pcs.len() - 1,
            self.words.len(),
            moves - edge_moves,
            locals[0],
            locals[1],
            outgoing[0],
            outgoing[1]
        );
    }
}

impl<'a> Assembly<'a> {
    pub(super) fn new(function: &'a MirFunction) -> Self {
        Self {
            function,
            points: vec![],
            labels: vec![],
            switch_count: 0,
            switch_cases: 0,
        }
    }

    pub(super) fn position(&self) -> usize {
        self.points.len()
    }

    pub(super) fn label(&mut self) -> Label {
        let label = Label(self.labels.len());
        self.labels.push(None);
        label
    }

    pub(super) fn bind(&mut self, label: Label) {
        self.labels[label.0] = Some(self.points.len());
    }

    pub(super) fn is_bound(&self, label: Label) -> bool {
        self.labels[label.0].is_some()
    }

    pub(super) fn op(
        &mut self,
        opcode: Opcode,
        operands: Operands,
        span: Span,
    ) -> Result<(), EmitError> {
        let words = encode(opcode, operands).map_err(|e| function_error(self.function, span, e))?;
        self.points.push(Point {
            instruction: Instruction::Fixed(words),
            span,
        });
        Ok(())
    }

    pub(super) fn transfer(&mut self, target: Label, condition: Option<(u32, bool)>, span: Span) {
        self.points.push(Point {
            instruction: Instruction::Transfer {
                target,
                condition,
                words: 1 + usize::from(
                    condition.is_some_and(|(slot, _)| needs_wide_register(slot)),
                ),
                long: false,
            },
            span,
        });
    }

    pub(super) fn relative(
        &mut self,
        form: Relative,
        target: Label,
        span: Span,
    ) -> Result<(), EmitError> {
        let (opcode, operands) = form.form(0);
        let words =
            encode(opcode, operands).map_err(|error| function_error(self.function, span, error))?;
        self.points.push(Point {
            instruction: Instruction::Relative {
                form,
                target,
                words: words.as_words().len(),
            },
            span,
        });
        Ok(())
    }

    pub(super) fn switch(
        &mut self,
        selector: u32,
        cases: Vec<(i32, Label)>,
        default: Label,
        span: Span,
    ) -> Result<(), EmitError> {
        check_limit(
            self.switch_count + 1,
            u16::MAX as usize,
            "compact switch tables",
        )
        .and_then(|()| {
            check_limit(
                self.switch_cases + cases.len(),
                MAX_TABLE_RECORDS,
                "compact switch cases",
            )
        })
        .map_err(|error| function_error(self.function, span, error))?;
        let words = encode(
            Opcode::Switch,
            Operands::Index {
                reg: selector,
                index: self.switch_count as u32,
            },
        )
        .map_err(|error| function_error(self.function, span, error))?;
        self.switch_count += 1;
        self.switch_cases += cases.len();
        self.points.push(Point {
            instruction: Instruction::Switch {
                words,
                cases,
                default,
            },
            span,
        });
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        origin: impl Fn(Span) -> Result<Origin, EmitError>,
        cancel: &CancellationToken,
    ) -> Result<Assembled, EmitError> {
        let pcs = self.relax(cancel)?;
        let mut words = Vec::with_capacity(*pcs.last().expect("layout end PC"));
        let mut origins = Vec::with_capacity(self.points.len());
        let mut switches = Vec::with_capacity(self.switch_count);
        for (i, point) in self.points.into_iter().enumerate() {
            check_cancel(cancel)?;
            let pc = pcs[i];
            let offset =
                |target: Label| pcs[self.labels[target.0].expect("bound label")] as i64 - pc as i64;
            let back_edge = match &point.instruction {
                Instruction::Relative {
                    form: Relative::Loop { back_edge, .. },
                    ..
                } => Some(*back_edge),
                _ => None,
            };
            let encoded = match point.instruction {
                Instruction::Fixed(words) => words,
                Instruction::Relative { form, target, .. } => {
                    let (opcode, operands) = form.form(offset(target));
                    encode(opcode, operands)
                        .map_err(|error| function_error(self.function, point.span, error))?
                }
                Instruction::Switch {
                    words,
                    cases,
                    default,
                } => {
                    // All PCs are bounded by the function word limit before layout completes.
                    let mut resolved = Vec::with_capacity(cases.len());
                    for (value, target) in cases {
                        check_cancel(cancel)?;
                        resolved.push(SwitchCase {
                            choice: TypedConstant {
                                ty: BuiltinType::I32,
                                value: ConstantOperand::I32(value),
                            },
                            offset: offset(target) as i32,
                        });
                    }
                    switches.push(SwitchTable {
                        cases: resolved,
                        default: offset(default) as i32,
                    });
                    words
                }
                Instruction::Transfer {
                    target,
                    condition,
                    long,
                    ..
                } => {
                    let (opcode, operands) = transfer_form(condition, offset(target), long);
                    encode(opcode, operands)
                        .map_err(|e| function_error(self.function, point.span, e))?
                }
            };
            debug_assert_eq!(encoded.as_words().len(), pcs[i + 1] - pc);
            words.extend_from_slice(encoded.as_words());
            origins.push(PcOrigin {
                pc: pc as u32,
                origin: origin(point.span)?,
            });
            if let Some(span) = back_edge {
                let back_edge_pc = InstructionWords::at(&words, pc)
                    .expect("encoded loop")
                    .for_loop_back_edge_origin_pc()
                    .expect("loop poll origin");
                origins.push(PcOrigin {
                    pc: back_edge_pc as u32,
                    origin: origin(span)?,
                });
            }
        }
        Ok(Assembled {
            words,
            origins,
            switches,
            pcs,
        })
    }

    fn relax(&mut self, cancel: &CancellationToken) -> Result<Vec<usize>, EmitError> {
        let mut pcs = vec![0; self.points.len() + 1];
        // Widening never reduces a transfer's absolute distance. Keep the
        // extension once added, and lay out all prefix PCs again after growth.
        loop {
            for (i, point) in self.points.iter().enumerate() {
                check_cancel(cancel)?;
                let len = match &point.instruction {
                    Instruction::Fixed(words) | Instruction::Switch { words, .. } => {
                        words.as_words().len()
                    }
                    Instruction::Relative { words, .. } => *words,
                    Instruction::Transfer { words, long, .. } => words + usize::from(*long),
                };
                pcs[i + 1] = pcs[i] + len;
                check_function_word_count(pcs[i + 1])
                    .map_err(|e| function_error(self.function, point.span, e))?;
            }
            let mut changed = false;
            for (point, &pc) in self.points.iter_mut().zip(&pcs) {
                check_cancel(cancel)?;
                if let Instruction::Transfer { target, long, .. } = &mut point.instruction {
                    let offset =
                        pcs[self.labels[target.0].expect("bound label")] as i64 - pc as i64;
                    if !*long && needs_long_jump(offset) {
                        *long = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                return Ok(pcs);
            }
        }
    }
}

fn transfer_form(condition: Option<(u32, bool)>, offset: i64, long: bool) -> (Opcode, Operands) {
    if let Some((condition, when)) = condition {
        let opcode = match (when, long) {
            (true, true) => Opcode::JumpIfTrueLong,
            (true, false) => Opcode::JumpIfTrue,
            (false, true) => Opcode::JumpIfFalseLong,
            (false, false) => Opcode::JumpIfFalse,
        };
        return (opcode, Operands::Branch { condition, offset });
    }
    let opcode = match (is_back_edge_offset(offset), long) {
        (true, true) => Opcode::JumpBackLong,
        (true, false) => Opcode::JumpBack,
        (false, true) => Opcode::JumpLong,
        (false, false) => Opcode::Jump,
    };
    (opcode, Operands::Jump { offset })
}
