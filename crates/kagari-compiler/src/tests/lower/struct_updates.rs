use crate::{
    source::lower::instances::MirLoweringOptions,
    tests::common::{self, lower_root},
};
use kagari_exec::abi::representation::ValueType;
use kagari_mir::{
    instruction::{CallTarget, Instruction, OperationResult, Terminator},
    passes::OptLevel,
};

#[test]
fn struct_update_initializers_use_checked_projections_and_complete_typed_slots() {
    for (expression, expected_events) in [
        (
            "P { ..make() }",
            vec!["make", "read:0", "read:1", "read:2", "read:3", "construct"],
        ),
        (
            "P { items: items(), number: number(), ..make() }",
            vec!["items", "number", "make", "read:1", "read:3", "construct"],
        ),
        (
            "P { count: count(), items: items(), flag: flag(), number: number(), ..make() }",
            vec!["count", "items", "flag", "number", "make", "construct"],
        ),
    ] {
        let checked = common::program_ok(&format!(
            r#"
struct P<T> {{ val number: T, val flag: bool, val items: [i32], var count: i64 }}
fn number() -> i32 {{ 42 }}
fn flag() -> bool {{ true }}
fn items() -> [i32] {{ [42] }}
fn count() -> i64 {{ 99 }}
fn make() -> P<i32> {{ P {{ number: 0, flag: false, items: [0], count: 1 }} }}
fn main() -> P<i32> {{ {expression} }}
"#
        ));
        let module = lower_root(&checked, &Default::default()).unwrap();
        let function = module.functions.iter().find(|f| f.name == "main").unwrap();
        let mut instructions = Vec::new();
        let mut next = function.entry;
        for _ in 0..function.blocks.len() {
            let block = &function.blocks[next.index()];
            instructions.extend(&block.instructions);
            match block.terminator {
                Some(Terminator::Jump(target)) => next = target,
                Some(Terminator::Return(_)) => break,
                _ => panic!("expected a straight-line constructor: {expression}"),
            }
        }
        let expected_types = [
            ValueType::I32,
            ValueType::Bool,
            ValueType::HeapObject,
            ValueType::I64,
        ];
        let mut events = Vec::new();
        let mut values = [None; 4];
        let mut base_value = None;
        let mut constructed = None;
        for instruction in instructions {
            match instruction {
                Instruction::Call {
                    dst: OperationResult::Value(dst),
                    callee: CallTarget::Function(id),
                    ..
                } => {
                    let callee = module.functions.iter().find(|f| f.id == *id).unwrap();
                    events.push(callee.name.clone());
                    if callee.name == "make" {
                        assert!(base_value.replace(*dst).is_none());
                    } else {
                        let slot = match callee.name.as_str() {
                            "number" => 0,
                            "flag" => 1,
                            "items" => 2,
                            "count" => 3,
                            _ => panic!("unexpected operand call"),
                        };
                        assert!(values[slot].replace(*dst).is_none());
                    }
                }
                Instruction::ReadAggregateField { dst, base, field } => {
                    assert_eq!(Some(*base), base_value);
                    assert_eq!(base.ty, ValueType::HeapObject);
                    assert_eq!(dst.ty, expected_types[field.slot]);
                    assert_eq!(
                        function.semantic.registers[&dst.temp.index()],
                        module.structure(&field.owner).unwrap().fields[field.slot].ty
                    );
                    assert!(values[field.slot].replace(*dst).is_none());
                    events.push(format!("read:{}", field.slot));
                }
                Instruction::MakeStruct {
                    dst,
                    structure,
                    fields,
                } => {
                    assert!(constructed.replace(*dst).is_none());
                    assert_ne!(Some(*dst), base_value);
                    assert_eq!(fields.len(), values.len());
                    let layout = module.structure(structure).unwrap();
                    let mut slots = Vec::new();
                    for field in fields {
                        assert_eq!(Some(field.value), values[field.slot]);
                        assert_eq!(field.value.ty, expected_types[field.slot]);
                        assert_eq!(
                            function.semantic.registers[&field.value.temp.index()],
                            layout.fields[field.slot].ty
                        );
                        slots.push(field.slot);
                    }
                    slots.sort_unstable();
                    assert_eq!(slots, [0, 1, 2, 3]);
                    events.push("construct".into());
                }
                _ => {}
            }
        }
        assert!(constructed.is_some());
        assert_eq!(events, expected_events, "{expression}");
        let (_, roots) = function.root_slots();
        assert!(roots.contains(&base_value.unwrap().temp));
        assert!(roots.contains(&values[2].unwrap().temp));
        assert!(roots.contains(&constructed.unwrap().temp));
    }
    for (annotation, constructor) in [
        ("Cell<i32>", "Cell<i32>"),
        ("<Tag as Pick>::Item", "Cell<i32>"),
        ("Cell<<Tag as Scalar>::Item>", "Cell<<Tag as Scalar>::Item>"),
    ] {
        common::compact_ok(&format!(
            "trait Pick {{ type Item; }} trait Scalar {{ type Item; }} struct Tag {{}} struct Cell<T> {{ val value: T }} impl Pick for Tag {{ type Item = Cell<i32>; }} impl Scalar for Tag {{ type Item = i32; }} fn main() -> i32 {{ val copy = |base: {annotation}| {constructor} {{ ..base }}; copy.call((Cell {{ value: 42 }},)).value }}"
        ));
    }

    common::compact_ok(
        "struct Cell<T> { val value: T } fn duplicate<T>(base: Cell<T>) -> Cell<T> { Cell { ..base } } fn main() -> i32 { duplicate(Cell { value: 42 }).value }",
    );
}

#[test]
fn value_replacement_order() {
    let program = common::program_ok(include_str!(
        "../../../tests/fixtures/value-replacement.kgr"
    ));
    let mut options = MirLoweringOptions::default();
    for level in [OptLevel::None, OptLevel::Release] {
        options.optimization.level = level;
        let ir = lower_root(&program, &options).unwrap();
        // The only branches are in the final result checks.
        let entry = |name| {
            let function = ir.functions.iter().find(|f| f.name == name).unwrap();
            &function.blocks[function.entry.index()].instructions
        };
        captured_point(entry("captured"));
        array_update(entry("indexed"));
        rebound_sequence(entry("rebound"));
    }
}

fn captured_point(instructions: &[Instruction]) {
    let mut callbacks = Vec::new();
    let mut snapshot = None;
    let mut omitted = None;
    let mut replacement = None;
    let mut stores = Vec::new();
    for instruction in instructions {
        match instruction {
            Instruction::Call {
                callee: CallTarget::Closure { .. },
                dst,
                ..
            } => {
                callbacks.push(dst.value().unwrap());
            }
            Instruction::ReadCell { dst, .. } => {
                assert_eq!(callbacks.len(), 1);
                snapshot = Some(*dst);
            }
            Instruction::ReadAggregateField { dst, base, field } => {
                assert_eq!(Some(*base), snapshot);
                assert_eq!(field.slot, 1);
                assert!(omitted.replace(*dst).is_none());
            }
            Instruction::MakeStruct { dst, fields, .. } if callbacks.len() == 1 => {
                if stores.is_empty() {
                    assert_eq!(fields[0].value, callbacks[0]);
                    assert_eq!(Some(fields[1].value), omitted);
                }
                replacement = Some(*dst);
            }
            Instruction::Call {
                callee: CallTarget::Function(_),
                dst,
                args,
            } if stores.len() < 3 => {
                assert_eq!(callbacks.len(), 2);
                assert_eq!(Some(args[0]), snapshot);
                assert_eq!(args[1], callbacks[1]);
                replacement = dst.value();
            }
            Instruction::WriteCell { value, .. } => {
                assert_eq!(Some(*value), replacement.take());
                // Release can reuse the stored value instead of reading the cell.
                snapshot = Some(*value);
                stores.push(callbacks.len());
            }
            _ => {}
        }
    }
    assert_eq!(stores, [1, 1, 2]);
    assert_eq!(callbacks.len(), 2);
}

fn array_update(instructions: &[Instruction]) {
    let mut operands = Vec::new();
    let mut receiver = None;
    let mut shifted = None;
    let mut stores = 0;
    for instruction in instructions {
        match instruction {
            Instruction::Call {
                callee: CallTarget::Closure { .. },
                dst,
                ..
            } => {
                operands.push(dst.value().unwrap());
            }
            Instruction::ReadAggregateIndex { dst, index, .. } if stores == 0 => {
                assert_eq!(operands.len(), 2);
                assert_eq!(*index, operands[1]);
                assert!(receiver.replace(*dst).is_none());
            }
            Instruction::Call {
                callee: CallTarget::Function(_),
                dst,
                args,
            } => {
                assert_eq!(operands.len(), 3);
                assert_eq!(args.as_slice(), [receiver.unwrap(), operands[2]]);
                shifted = dst.value();
            }
            Instruction::WriteAggregateIndex { index, value, .. } => {
                assert_eq!(*index, operands[0]);
                assert_eq!(Some(*value), shifted);
                stores += 1;
            }
            _ => {}
        }
    }
    assert_eq!(operands.len(), 3);
    assert_eq!(stores, 1);
}

fn rebound_sequence(instructions: &[Instruction]) {
    let mut events = Vec::new();
    let mut receiver = None;
    let mut rhs = None;
    for instruction in instructions {
        match instruction {
            Instruction::ReadCell { dst, .. } => {
                receiver = Some(*dst);
                events.push("receiver");
            }
            Instruction::Call {
                callee: CallTarget::Closure { .. },
                dst,
                ..
            } => {
                rhs = dst.value();
                events.push("swap");
            }
            Instruction::ReadAggregateField { dst, base, .. } => {
                assert_eq!(Some(*base), receiver);
                receiver = Some(*dst);
                events.push("items");
            }
            Instruction::Call { args, .. } if rhs.is_some() => {
                assert_eq!(Some(args[0]), receiver.take());
                assert_eq!(Some(args[2]), rhs.take());
                events.push("set");
            }
            _ => {}
        }
    }
    assert_eq!(
        events,
        [
            "receiver", "swap", "set", "swap", "receiver", "set", "swap", "receiver", "items",
            "set"
        ]
    );
}
