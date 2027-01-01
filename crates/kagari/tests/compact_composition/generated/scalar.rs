//! Chapter 6 words and a wider arithmetic model independent of Compact dispatch.
use super::{CancellationToken, Rng, Scenario, load, package, save};
use crate::{producer::producer, stripped::engines};
use kagari::engine::core_engine;
use kagari_bytecode::{
    edit::rewrite,
    word::{CompactOp, Opcode, Operands},
};
use kagari_runtime::error::RuntimeErrorKind;
use kagari_types::arithmetic::OverflowPolicy;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Branch {
    threshold: i16,
    yes: Arithmetic,
    no: Arithmetic,
}

#[derive(Debug, Deserialize, Serialize)]
enum Arithmetic {
    Add(i8),
    Sub(i8),
    Mul(i8),
}

impl Arithmetic {
    fn generate(rng: &mut Rng) -> Self {
        let n = rng.i8(..);
        match rng.u8(0..4) {
            0 => Self::Add(n),
            1 => Self::Sub(n),
            _ => Self::Mul(n),
        }
    }

    fn word(&self) -> [u8; 4] {
        match *self {
            Self::Add(n) => [0x22, 0, 0, n as u8],
            Self::Sub(n) => [0x23, 0, 0, n as u8],
            Self::Mul(n) => [0x24, 0, 0, n as u8],
        }
    }

    fn apply(&self, x: i32) -> i64 {
        let x = i64::from(x);
        match *self {
            Self::Add(n) => x + i64::from(n),
            Self::Sub(n) => x - i64::from(n),
            Self::Mul(n) => x * i64::from(n),
        }
    }
}

pub(super) fn generate(rng: &mut Rng, mode: u64) -> Scenario {
    let length = if mode == 0 {
        rng.u8(1..=4)
    } else {
        rng.u8(8..=16)
    };
    Scenario::Scalar {
        initial: rng.i16(..),
        wrapping: mode == 1,
        steps: (0..length)
            .map(|_| Branch {
                threshold: rng.i16(..),
                yes: Arithmetic::generate(rng),
                no: Arithmetic::generate(rng),
            })
            .collect(),
    }
}

// Err is the first failing word. Relocation adds one word before each true arm.
fn expected(mut x: i32, wrapping: bool, steps: &[Branch], moved: bool) -> Result<i32, usize> {
    for (i, step) in steps.iter().enumerate() {
        let yes = x < i32::from(step.threshold);
        let y = if yes {
            step.yes.apply(x)
        } else {
            step.no.apply(x)
        };
        if !wrapping && i32::try_from(y).is_err() {
            let pc = 1 + 6 * i + if yes { 3 } else { 5 };
            return Err(if moved { pc + i + 1 } else { pc });
        }
        x = y as i32;
    }
    Ok(x)
}

pub(super) fn check(initial: i16, wrapping: bool, steps: &[Branch], cancel: &CancellationToken) {
    assert!(steps.len() <= 16);
    let mut input = producer();
    input.functions.truncate(1);
    input.overflow = if wrapping {
        OverflowPolicy::Wrapping
    } else {
        OverflowPolicy::Checked
    };
    let [lo, hi] = initial.to_le_bytes();
    let mut words = vec![[1, 0, lo, hi]];
    for step in steps {
        let [lo, hi] = step.threshold.to_le_bytes();
        words.extend([
            [1, 1, lo, hi],
            [0x0e, 2, 0, 1],
            [0x12, 2, 3, 0],
            step.yes.word(),
            [0x0f, 0, 2, 0],
            step.no.word(),
        ]);
    }
    words.push([0x1b, 0, 0, 0]);
    input.functions[0].words = words.into_iter().map(CompactOp::from_le_bytes).collect();
    let original = package(input, false, cancel);
    save("original.kbc", &original);
    let mut changed = load(&original, cancel).program().clone();
    rewrite(&mut changed.functions[0], cancel, |op| {
        let mut replacement = vec![];
        if op.start_pc % 6 == 4 {
            replacement.push((Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 }));
        }
        replacement.push((op.opcode, op.operands));
        replacement
    })
    .unwrap();
    let relocated_words = &changed.functions[0].words;
    assert_eq!(relocated_words.len(), 2 + 7 * steps.len());
    let (blocks, tail) = relocated_words[1..].as_chunks::<7>();
    assert_eq!(tail, [CompactOp::from_le_bytes([0x1b, 0, 0, 0])]);
    for block in blocks {
        assert_eq!(block[2].to_le_bytes(), [0x12, 2, 4, 0]);
        assert_eq!(block[3].to_le_bytes(), [0x05, 0, 0, 0]);
        assert_eq!(block[5].to_le_bytes(), [0x0f, 0, 2, 0]);
    }
    let relocated = package(changed, true, cancel);
    save("relocated.kapp", &relocated);
    for (engine, jit) in engines(|| core_engine(cancel).unwrap()) {
        for (bytes, moved) in [(&original, false), (&relocated, true)] {
            let wanted = expected(i32::from(initial), wrapping, steps, moved);
            eprintln!("KAGARI-CHECK scalar jit={jit} moved={moved} expected={wanted:?}");
            let program = engine.link(load(bytes, cancel), cancel).unwrap();
            let mut actor = program.runtime(Default::default());
            let result = actor.run_entry_with_cancel(cancel);
            let native = actor.jit_entries() > 0;
            eprintln!(
                "native={native} result={:?}",
                result.as_ref().map(|v| v.scalar::<i32>())
            );
            assert_eq!(native, jit);
            let actual = match result {
                Ok(value) => Ok(value.scalar::<i32>().unwrap()),
                Err(error) => {
                    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                    assert_eq!(error.to_string(), "integer overflow");
                    Err(error.location().unwrap().word_pc())
                }
            };
            assert_eq!(actual, wanted);
        }
    }
}
