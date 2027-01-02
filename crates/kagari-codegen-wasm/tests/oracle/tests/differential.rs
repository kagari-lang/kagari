// Shared with the producer's source-independent graph tests.
#[path = "../../support/engine.rs"]
mod engine;

use engine::{Actor, Reply};
use kagari::{
    Runtime,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{project_for_target, project_image},
    word::Opcode,
};
use kagari_codegen_wasm::emit_static;
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_exec::abi::wasm as abi;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    jit::{JitTrap, JitTrapOrigin},
    layout::TargetLayout,
};
use kagari_mir::passes::{OptLevel, PassOptions};
use kagari_runtime::{
    compact::{Parameters, Program, ValueType},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;
use std::collections::BTreeMap;

struct Entry {
    wire: usize,
    symbol: String,
    returns: Vec<u32>,
}

struct Oracle {
    program: Program,
    runtime: Runtime,
    entries: BTreeMap<String, Entry>,
    actor: Actor,
    loop_poll: (JitTrap, usize),
    call_pc: usize,
    outer_pc: usize,
}

impl Oracle {
    fn new(overflow: OverflowPolicy) -> Self {
        let cancel = CancellationToken::default();
        let session = SourceSession::core(None, &cancel).unwrap();
        let checked = session
            .compile_source(SourceFile::new(
                "memory:///scalars.kgr",
                include_str!("fixtures/scalars.kgr"),
            ))
            .unwrap();
        let options = MirLoweringOptions {
            overflow,
            optimization: PassOptions {
                level: OptLevel::None,
            },
            cancel: cancel.clone(),
            ..Default::default()
        };
        let verified = prepare(&checked, &options).unwrap();
        let bytes = CompactArtifact::from_verified(verified, &cancel)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        let decode = || {
            let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
                .unwrap()
                .into_parts();
            assert!(source.is_none());
            program
        };
        let product = decode();
        let bodies = project_for_target(decode(), TargetLayout::WASM32, &cancel).unwrap();
        let image = emit_static(&bodies, &cancel).unwrap();
        assert_eq!(image.bytes, emit_static(&bodies, &cancel).unwrap().bytes);
        let actor = Actor::new(&image.bytes);
        let mut entries = BTreeMap::new();
        let root = &product.program().modules[product.program().root.index()].identity;
        let mut managed = None;
        let mut recursive = Vec::new();
        for (wire, function) in product.program().functions.iter().enumerate() {
            let decl = &function.identity.declaration;
            if decl.module() != root {
                continue;
            }
            let Some(name) = decl.name() else { continue };
            if name == "managed" {
                managed = Some(wire);
                continue;
            }
            if matches!(name, "recursive" | "needs_recursive") {
                assert!(bodies[wire].is_some() && image.entries[wire].is_none());
                recursive.push(wire);
                continue;
            }
            let Some(symbol) = &image.entries[wire] else {
                continue;
            };
            let returns = product
                .instructions(FunctionRef::new(wire))
                .unwrap()
                .iter()
                .filter(|op| op.opcode == Opcode::ReturnScalar)
                .map(|op| op.start_pc as u32)
                .collect();
            entries.insert(
                name.to_owned(),
                Entry {
                    wire,
                    symbol: symbol.clone(),
                    returns,
                },
            );
        }
        assert_eq!(recursive.len(), 2);
        let managed = managed.unwrap();
        assert!(bodies[managed].is_some() && image.entries[managed].is_none());
        // Defense in depth for an independently projected input image.
        let host = project_image(&product, &cancel).unwrap();
        assert!(host[managed].as_ref().unwrap().banked());
        assert!(emit_static(&host, &cancel).unwrap().entries[managed].is_none());
        // Read locations from the stripped word stream independently of
        // projection, SSA and generated control flow.
        let code = |name: &str| {
            product
                .instructions(FunctionRef::new(entries[name].wire))
                .unwrap()
        };
        let loop_poll = code("loop_until")
            .iter()
            .find_map(|op| match op.opcode {
                Opcode::ForLoopI32 => Some((JitTrap::CancelledBackEdge, op.start_pc)),
                Opcode::JumpBack | Opcode::JumpBackLong => Some((JitTrap::Cancelled, op.start_pc)),
                _ => None,
            })
            .unwrap();
        let direct = |name| {
            code(name)
                .iter()
                .find(|op| op.opcode == Opcode::CallDirect)
                .unwrap()
                .start_pc
        };
        let call_pc = direct("nested");
        let outer_pc = direct("outer");
        let program = core_engine(&cancel)
            .unwrap()
            .link(product, &cancel)
            .unwrap();
        let runtime = program.runtime(Default::default());
        Self {
            program,
            runtime,
            entries,
            actor,
            loop_poll,
            call_pc,
            outer_pc,
        }
    }

    fn check<A, R>(
        &mut self,
        name: &str,
        args: A,
        words: &[u64],
        pack: impl FnOnce(R) -> u64,
    ) -> Reply
    where
        A: for<'a> Parameters<Inputs<'a> = A>,
        R: ValueType,
    {
        let entry = self
            .entries
            .get(name)
            .unwrap_or_else(|| panic!("missing Wasm entry {name}"));
        let f = self.program.bind::<A, R>(name).unwrap();
        let expected = self
            .runtime
            .call_with_cancel(f, args, &CancellationToken::default());
        assert_eq!(self.runtime.jit_entries(), 0);
        let reply = self.actor.call(&entry.symbol, words, 10, false);
        match expected {
            Ok(value) => {
                assert_eq!(reply.status, 0, "{name} {words:?}");
                assert_eq!(reply.words[0], pack(value), "{name} {words:?}");
                assert!(entry.returns.contains(&reply.pc), "{name}: {reply:?}");
            }
            Err(error) => {
                assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                let trap = match error.to_string().as_str() {
                    "integer overflow" => JitTrap::Overflow,
                    "integer division by zero" => JitTrap::DivideByZero,
                    "integer remainder by zero" => JitTrap::RemainderByZero,
                    "integer shift out of range" => JitTrap::ShiftOutOfRange,
                    _ => panic!("{error:?}"),
                };
                let pc = error.location().unwrap().word_pc();
                assert_eq!(
                    JitTrap::from_status(reply.status),
                    Some((trap, pc)),
                    "{name} {words:?}"
                );
            }
        }
        reply
    }
}

#[test]
fn checked_and_wrapping_against_stripped_vm() {
    for policy in [OverflowPolicy::Checked, OverflowPolicy::Wrapping] {
        let mut vm = Oracle::new(policy);
        let signed = [
            i64::MIN,
            i64::MIN + 1,
            -4294967296,
            -3037000500,
            -1,
            0,
            1,
            2,
            3037000499,
            4294967295,
            i64::MAX,
        ];
        for x in signed {
            for y in signed {
                for name in ["add", "sub", "mul", "divide", "remainder"] {
                    vm.check(name, (x, y), &[x as u64, y as u64], |v: i64| v as u64);
                }
            }
        }
        let unsigned = [
            0u64,
            1,
            2,
            u32::MAX as u64,
            1 << 32,
            (1 << 32) + 1,
            1 << 63,
            u64::MAX,
        ];
        for x in unsigned {
            for y in unsigned {
                for name in ["uadd", "usub", "umul"] {
                    vm.check(name, (x, y), &[x, y], |v: u64| v);
                }
            }
        }
        for count in [i64::MIN, -4294967296, -1, 0, 7, 8, 9, 4294967297] {
            vm.check("shifted", (255u8, count), &[255, count as u64], |v: u8| {
                v as u64
            });
        }
        for n in [0, 1, 2] {
            vm.check("byte", (u8::MAX, n as u8), &[255, n], |v: u8| v as u64);
            vm.check("short", (u16::MAX, n as u16), &[65535, n], |v: u16| {
                v as u64
            });
            vm.check(
                "word",
                (u32::MAX, n as u32),
                &[u32::MAX as u64, n],
                |v: u32| v as u64,
            );
            vm.check(
                "narrow",
                (i8::MIN, n as i8),
                &[i8::MIN as u64, n],
                |v: i8| v as u64,
            );
        }
        for y in [-1i8, 0, 1, 3] {
            for name in ["narrow_div", "narrow_rem"] {
                vm.check(name, (i8::MIN, y), &[i8::MIN as u64, y as u64], |v: i8| {
                    v as u64
                });
            }
        }
        let failure = vm.check("intermediate", (5i64, 0i64), &[5, 0], |v: i64| v as u64);
        let (_, pc) = JitTrap::from_status(failure.status).unwrap();
        assert!(pc > 0 && pc < vm.entries["intermediate"].returns[0] as usize);
    }
}

#[test]
fn float_words_saturation_and_leaves() {
    let mut vm = Oracle::new(OverflowPolicy::Checked);
    for x in [
        f64::NEG_INFINITY,
        -65537.0,
        -129.5,
        -0.0,
        0.0,
        12.75,
        255.5,
        65536.0,
        f64::INFINITY,
        f64::from_bits(0x7ff8_1234_5678_9abc),
    ] {
        let bits = [x.to_bits()];
        vm.check("sat_i8", (x,), &bits, |v: i8| v as u64);
        vm.check("sat_i16", (x,), &bits, |v: i16| v as u64);
        vm.check("sat_u8", (x,), &bits, |v: u8| v as u64);
        vm.check("sat_u16", (x,), &bits, |v: u16| v as u64);
        vm.check("neg64", (x,), &bits, f64::to_bits);
        let y = x as f32;
        vm.check("sat_u32", (y,), &[y.to_bits() as u64], |v: u32| v as u64);
    }
    for x in [f32::from_bits(0x7fc1_1234), 0.0, -0.0] {
        vm.check("neg32", (x,), &[x.to_bits() as u64], |v: f32| {
            v.to_bits() as u64
        });
    }
    for x in [-7.5f64, -0.0, 9.0] {
        vm.check(
            "rem64",
            (x, 2.0f64),
            &[x.to_bits(), 2.0f64.to_bits()],
            f64::to_bits,
        );
        vm.check(
            "rem32",
            (x as f32, 2.0f32),
            &[(x as f32).to_bits() as u64, 2.0f32.to_bits() as u64],
            |v: f32| v.to_bits() as u64,
        );
    }
    vm.check("as_float", (u32::MAX,), &[u32::MAX as u64], f64::to_bits);
    // Arithmetic NaNs need only compare unordered. Payload equality is
    // required for bit transfers, separately exercised by the negations.
    for x in [0.0f64, 1.0, f64::from_bits(0x7ff8_1234_5678_9abc)] {
        vm.check("unordered", (x, 0.0f64), &[x.to_bits(), 0], |v: bool| {
            v as u64
        });
    }
    vm.check("numeric_hash", (-123i32,), &[(-123i32) as u64], |v: i64| {
        v as u64
    });
}

#[test]
fn return_sites_poll_and_admitted_depth() {
    let mut vm = Oracle::new(OverflowPolicy::Checked);
    let a = vm.check("choose", (1i32, 2i32), &[1, 2], |v: i32| v as u64);
    let b = vm.check("choose", (3i32, 2i32), &[3, 2], |v: i32| v as u64);
    // At OptLevel::None the early Return precedes the final Return.
    assert_eq!([a.pc, b.pc].as_slice(), vm.entries["choose"].returns);
    let poll_status = |(trap, pc): (JitTrap, usize)| {
        if EXECUTION_CANCELLATION {
            trap.status(pc).unwrap()
        } else {
            0
        }
    };
    vm.check("loop_until", (0i32, 5i32), &[0, 5], |v: i32| v as u64);
    let name = &vm.entries["loop_until"].symbol;
    assert_eq!(vm.actor.call(name, &[5, 5], 10, true).status, 0);
    assert_eq!(
        vm.actor.call(name, &[0, 5], 10, true).status,
        poll_status(vm.loop_poll)
    );
    vm.check("nested", (12i64, 2i64), &[12, 2], |v: i64| v as u64);
    let trap = vm.check("nested", (12i64, 0i64), &[12, 0], |v: i64| v as u64);
    let origin = JitTrapOrigin::decode(trap.origin).unwrap();
    assert_eq!(origin.body as usize, vm.entries["divide"].wire);
    assert_eq!(origin.caller_pc as usize, vm.call_pc);
    let deeper = vm.check("outer", (11i64, 0i64), &[11, 0], |v: i64| v as u64);
    let rebased = JitTrapOrigin::decode(deeper.origin).unwrap();
    assert_eq!(rebased.body, origin.body);
    assert_ne!(vm.outer_pc, vm.call_pc);
    assert_eq!(rebased.caller_pc as usize, vm.outer_pc);
    let name = &vm.entries["nested"].symbol;
    for limit in [1, 2] {
        assert_eq!(
            vm.actor.call(name, &[12, 2], limit, false).status,
            abi::DEPTH_EXHAUSTED
        );
    }
    assert_eq!(vm.actor.call(name, &[12, 2], 3, false).words[0], 7);
    assert_eq!(
        vm.actor.call(name, &[12, 2], 3, true).status,
        poll_status((JitTrap::Cancelled, vm.call_pc))
    );
}

#[test]
fn split_product_carries_match_full_precision_products() {
    let mut vm = Oracle::new(OverflowPolicy::Checked);
    let mut state = 0xabc0_7654_1234_9876u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for shift in [0, 1, 16, 31, 32, 33, 48, 63] {
        for _ in 0..64 {
            let x = next();
            let y = next();
            // Vary the number of live bits on both sides of the 64-bit
            // boundary, including sign-extended negative limbs.
            for (a, b) in [(x, y), (x >> shift, y >> (63 - shift))] {
                let signed_a = if x & 1 == 0 { a } else { a.wrapping_neg() };
                let signed_b = if y & 1 == 0 { b } else { b.wrapping_neg() };
                let signed = i128::from(signed_a as i64) * i128::from(signed_b as i64);
                let unsigned = u128::from(a) * u128::from(b);
                for (name, words, expected) in [
                    (
                        "mul",
                        [signed_a, signed_b],
                        i64::try_from(signed).ok().map(|n| n as u64),
                    ),
                    ("umul", [a, b], u64::try_from(unsigned).ok()),
                ] {
                    let reply = vm.actor.call(&vm.entries[name].symbol, &words, 10, false);
                    if let Some(value) = expected {
                        assert_eq!(
                            (reply.status, reply.words[0]),
                            (0, value),
                            "{name} {words:?}"
                        );
                    } else {
                        assert_eq!(
                            JitTrap::from_status(reply.status).unwrap().0,
                            JitTrap::Overflow
                        );
                    }
                }
            }
        }
    }
}
