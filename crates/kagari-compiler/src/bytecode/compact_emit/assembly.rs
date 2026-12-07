use crate::bytecode::compact_emit::{EmitError, check_cancel, function_error};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::compact::{
    program::{Origin, PcOrigin},
    word::{CompactOp, EncodedInstruction, Opcode, Operands, check_function_word_count, encode},
};
use kagari_mir::function::MirFunction;

#[derive(Clone, Copy)]
pub(super) struct Label(usize);

enum Instruction {
    Fixed(EncodedInstruction),
    Transfer {
        target: Label,
        condition: Option<u32>,
        words: usize,
        long: bool,
    },
}

struct Point {
    instruction: Instruction,
    span: Span,
}

pub(super) struct Assembly<'a> {
    function: &'a MirFunction,
    points: Vec<Point>,
    labels: Vec<Option<usize>>,
}

impl<'a> Assembly<'a> {
    pub(super) fn new(function: &'a MirFunction) -> Self {
        Self {
            function,
            points: vec![],
            labels: vec![],
        }
    }

    pub(super) fn label(&mut self) -> Label {
        let label = Label(self.labels.len());
        self.labels.push(None);
        label
    }

    pub(super) fn bind(&mut self, label: Label) {
        self.labels[label.0] = Some(self.points.len());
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

    pub(super) fn transfer(&mut self, target: Label, condition: Option<u32>, span: Span) {
        self.points.push(Point {
            instruction: Instruction::Transfer {
                target,
                condition,
                words: 1 + usize::from(condition.is_some_and(|slot| slot > u8::MAX.into())),
                long: false,
            },
            span,
        });
    }

    pub(super) fn finish(
        mut self,
        origin: impl Fn(Span) -> Result<Origin, EmitError>,
        cancel: &CancellationToken,
    ) -> Result<(Vec<CompactOp>, Vec<PcOrigin>), EmitError> {
        let pcs = self.relax(cancel)?;
        let mut words = Vec::with_capacity(*pcs.last().expect("layout end PC"));
        let mut origins = Vec::with_capacity(self.points.len());
        for (i, point) in self.points.into_iter().enumerate() {
            check_cancel(cancel)?;
            let pc = pcs[i];
            let encoded = match point.instruction {
                Instruction::Fixed(words) => words,
                Instruction::Transfer {
                    target,
                    condition,
                    long,
                    ..
                } => {
                    let offset =
                        pcs[self.labels[target.0].expect("bound label")] as i64 - pc as i64;
                    let (opcode, operands) = transfer_form(condition, offset, long);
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
        }
        Ok((words, origins))
    }

    fn relax(&mut self, cancel: &CancellationToken) -> Result<Vec<usize>, EmitError> {
        let mut pcs = vec![0; self.points.len() + 1];
        // Widening never reduces a transfer's absolute distance. Keep the
        // extension once added, and lay out all prefix PCs again after growth.
        loop {
            for (i, point) in self.points.iter().enumerate() {
                check_cancel(cancel)?;
                let len = match &point.instruction {
                    Instruction::Fixed(words) => words.as_words().len(),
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
                    if !*long && i16::try_from(offset).is_err() {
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

fn transfer_form(condition: Option<u32>, offset: i64, long: bool) -> (Opcode, Operands) {
    if let Some(condition) = condition {
        let opcode = if long {
            Opcode::JumpIfFalseLong
        } else {
            Opcode::JumpIfFalse
        };
        return (opcode, Operands::Branch { condition, offset });
    }
    let opcode = match (offset <= 0, long) {
        (true, true) => Opcode::JumpBackLong,
        (true, false) => Opcode::JumpBack,
        (false, true) => Opcode::JumpLong,
        (false, false) => Opcode::Jump,
    };
    (opcode, Operands::Jump { offset })
}
