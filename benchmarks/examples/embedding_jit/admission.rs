//! Identical positive loops with different materialized call chains on zero.

use super::{Kernel, N, measure, setup};
use kagari::{
    Engine, Executable, Program, Result, Runtime, RuntimeErrorKind, RuntimeLimits, TypedFunc,
};

const NESTED: &str = include_str!("admission.kgr");
const EXPECTED: i32 = N * (N + 1) / 2;
type Sum = TypedFunc<(i32,), i32>;

fn limited(program: &Program) -> Runtime {
    program.actor_with_limits(RuntimeLimits {
        // Two 24-byte frame records and eight scalar words cover
        // mixed → offset or mixed → helper, but not all three.
        max_stack_bytes: 2 * 24 + size_of::<[u64; 8]>(),
        ..RuntimeLimits::default()
    })
}

fn denied_pc(actor: &mut Runtime, call: Sum) -> usize {
    // Force the full chain in both engines. An eliminated call consumes
    // no additional Scratch and can succeed in this same actor.
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let denied = actor.call(call, (0,));
    let counts = actor.take_backend_observation().unwrap();
    actor.set_public_jit_entries(false);
    let error = denied.unwrap_err();
    assert_eq!(counts.jit + counts.interpreted, 2);
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("offset"));
    at.word_pc()
}

fn positive(actor: &mut Runtime, shape: &str, phase: &str, call: Sum, check: bool) {
    let kernel = Kernel {
        name: "loop",
        n: N,
        frames: N as u64 + 1,
        expected: EXPECTED,
    };
    measure(actor, shape, phase, kernel, check, |actor| {
        actor.call(call, (N,)).unwrap()
    });
}

pub(super) fn run(engine: &Engine, check: bool, reverse: bool) -> Result<()> {
    let flat = NESTED.replace("return offset(count);", "return helper(count) + 1;");
    assert_ne!(NESTED, flat);
    let mut cases = [("flat", flat.as_str(), false), ("nested", NESTED, true)];
    if reverse {
        cases.reverse();
    }
    for (name, source, nested) in cases {
        let bytes = setup(name, "export", || engine.export_bytes(source))?;
        let program = setup(name, "load_jit", || engine.load_bytes(&bytes))?;
        assert!(program.overflow_checks());
        let call = program.bind::<(i32,), i32>("mixed")?;

        // A real call can grow Scratch. Keep both activation histories separate.
        let mut actor = program.actor();
        positive(&mut actor, name, "untaken", call, check);
        assert_eq!(actor.call(call, (0,))?, 2);
        positive(&mut actor, name, "after_cold", call, check);
        let mut tight = limited(&program);
        positive(&mut tight, name, "tight", call, check);
        assert_eq!(tight.call(call, (0,))?, 2);
        if check && nested {
            let pc = denied_pc(&mut tight, call);
            let reference = Engine::builder().build()?.load_bytes(&bytes)?;
            let plain = reference.bind::<(i32,), i32>("mixed")?;
            assert_eq!(pc, denied_pc(&mut limited(&reference), plain));
        }
        assert_eq!(tight.call(call, (N,))?, EXPECTED);

        if !check {
            for _ in 0..3 {
                engine.load_bytes(&bytes)?;
            }
            for _ in 0..11 {
                setup(name, "warm_load", || engine.load_bytes(&bytes))?;
            }
        }
    }
    Ok(())
}
