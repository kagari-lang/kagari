use super::*;
use crate::{
    ids::ModuleSlotId,
    passes::memory::{Available, Layouts, forward_loads},
};
use kagari_exec::declarations::host::HostFieldRef;

#[test]
fn swap_reuses_the_field_and_only_the_last_written_element() {
    let mut input = struct_module();
    let layout = &mut input.structures[0];
    let owner = NominalTy {
        declaration: layout.declaration.clone(),
        arguments: layout.arguments.clone(),
        associated_types: Default::default(),
    };
    let scalar = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(scalar.clone()));
    layout.fields[1].ty = array.clone();
    let read = |dst| I::ReadAggregateField {
        dst: object(dst),
        base: object(3),
        field: AggregateFieldRef {
            owner: owner.clone(),
            slot: 1,
        },
    };
    let entry = block(
        vec![
            literal(0, 0),
            literal(1, 1),
            I::MakeArray {
                dst: object(2),
                element: scalar.clone(),
                elements: [int(0), int(1)].into_iter().collect(),
            },
            I::MakeStruct {
                dst: object(3),
                structure: owner.clone(),
                fields: [
                    StructFieldInit {
                        slot: 0,
                        value: int(0),
                    },
                    StructFieldInit {
                        slot: 1,
                        value: object(2),
                    },
                ]
                .into_iter()
                .collect(),
            },
            read(4),
            I::ReadAggregateIndex {
                dst: int(5),
                base: object(4),
                index: int(0),
            },
            read(6),
            I::ReadAggregateIndex {
                dst: int(7),
                base: object(6),
                index: int(1),
            },
            read(8),
            I::WriteAggregateIndex {
                base: object(8),
                index: int(0),
                value: int(7),
            },
            read(9),
            I::WriteAggregateIndex {
                base: object(9),
                index: int(1),
                value: int(5),
            },
            I::ReadAggregateIndex {
                dst: int(10),
                base: object(4),
                index: int(0),
            },
            I::ReadAggregateIndex {
                dst: int(11),
                base: object(9),
                index: int(1),
            },
            I::ReadAggregateIndex {
                dst: int(12),
                base: object(9),
                index: int(0),
            },
        ],
        Terminator::Return(Some(int(11))),
    );
    let mut types = vec![scalar; 13];
    for index in [2, 4, 6, 8, 9] {
        types[index] = array.clone();
    }
    types[3] = Ty::structure(owner);
    let mut raw = module(vec![entry], types, input.dependencies[0].clone());
    raw.structures = input.structures;
    let (output, _) = transform(raw);
    let body = &output.functions[0].blocks[0].instructions;
    assert!(matches!(body[4], I::ReadAggregateField { dst, .. } if dst == object(4)));
    for (position, dst) in [(6, 6), (8, 8), (10, 9)] {
        assert!(
            matches!(body[position], I::Move { dst: d, src } if d == object(dst) && src == object(4))
        );
    }
    assert!(matches!(body[5], I::ReadAggregateIndex { index, .. } if index == int(0)));
    assert!(matches!(body[7], I::ReadAggregateIndex { index, .. } if index == int(1)));
    assert!(
        matches!(body[9], I::WriteAggregateIndex { index, value, .. } if (index, value) == (int(0), int(7)))
    );
    assert!(
        matches!(body[11], I::WriteAggregateIndex { index, value, .. } if (index, value) == (int(1), int(5)))
    );
    assert!(matches!(body[12], I::ReadAggregateIndex { index, .. } if index == int(0)));
    assert!(matches!(body[13], I::Move { dst, src } if dst == int(11) && src == int(5)));
    assert!(matches!(body[14], I::ReadAggregateIndex { index, .. } if index == int(0)));
}

#[test]
fn array_forwarding_restarts_after_an_alias_write_host_field_access_or_call() {
    // This isolates invalidation from linking Host fields and callable contracts.
    let owner = nominal(
        ModuleIdentity::single_file("host"),
        DefinitionKind::HostType,
        "Player",
    );
    let field = HostFieldRef::new(
        owner
            .declaration
            .child(DefinitionKind::Field, "hp", 0)
            .unwrap(),
    )
    .unwrap();
    let receiver = value(10, ValueType::HostHandle);
    let get = |dst, index| I::ReadAggregateIndex {
        dst: int(dst),
        base: object(0),
        index: int(index),
    };
    let mut block = block(
        vec![
            get(5, 2),
            get(6, 3),
            get(7, 2),
            I::WriteAggregateIndex {
                base: object(1),
                index: int(3),
                value: int(4),
            },
            get(8, 2),
            get(20, 3),
            I::HostGetField {
                dst: int(9),
                receiver,
                field: field.clone(),
            },
            get(11, 2),
            I::HostSetField {
                receiver,
                field,
                value: int(9),
            },
            get(14, 2),
            I::Call {
                dst: OperationResult::DiscardUnit,
                callee: CallTarget::Function(InstanceId::new(0)),
                args: Default::default(),
            },
            get(12, 2),
            get(13, 2),
            I::LoadModule {
                dst: int(15),
                slot: ModuleSlotId::new(0),
            },
            get(16, 2),
            I::StoreModule {
                src: int(15),
                slot: ModuleSlotId::new(0),
            },
            get(17, 2),
            I::Await {
                dst: OperationResult::DiscardUnit,
                value: object(18),
                future: Ty::builtin(BuiltinType::Unit),
            },
            get(19, 2),
        ],
        Terminator::Return(Some(int(19))),
    );
    let spans = block.instruction_spans.clone();
    let cancel = CancellationToken::default();
    let mut work = Work::checked(&cancel, true, 100);
    forward_loads(
        &mut block,
        &SemanticSlots::default(),
        &Layouts::default(),
        &mut Available::new(),
        &mut work,
    )
    .unwrap();
    for (index, dst, src) in [(2, 7, 5), (12, 13, 12)] {
        assert!(
            matches!(block.instructions[index], I::Move { dst: d, src: s } if d == int(dst) && s == int(src))
        );
    }
    for (position, dst) in [
        (0, 5),
        (1, 6),
        (4, 8),
        (5, 20),
        (7, 11),
        (9, 14),
        (11, 12),
        (14, 16),
        (16, 17),
        (18, 19),
    ] {
        assert!(
            matches!(block.instructions[position], I::ReadAggregateIndex { dst: d, .. } if d == int(dst))
        );
    }
    assert!(matches!(
        block.instructions[3],
        I::WriteAggregateIndex { .. }
    ));
    assert!(matches!(block.instructions[6], I::HostGetField { .. }));
    assert!(matches!(block.instructions[8], I::HostSetField { .. }));
    assert!(matches!(block.instructions[10], I::Call { .. }));
    assert!(matches!(block.instructions[13], I::LoadModule { .. }));
    assert!(matches!(block.instructions[15], I::StoreModule { .. }));
    assert!(matches!(block.instructions[17], I::Await { .. }));
    assert_eq!(block.instruction_spans, spans);
}

#[test]
fn cell_writes_invalidate_aliases_without_invalidating_array_contents() {
    let read = |dst| I::ReadCell {
        dst: int(dst),
        cell: object(2),
    };
    let index = |dst| I::ReadAggregateIndex {
        dst: int(dst),
        base: object(4),
        index: int(0),
    };
    let scalar = Ty::builtin(BuiltinType::I32);
    let entry = block(
        vec![
            literal(0, 0),
            literal(1, 1),
            I::MakeCell {
                dst: object(2),
                value: int(0),
            },
            I::Move {
                dst: object(3),
                src: object(2),
            },
            I::MakeArray {
                dst: object(4),
                element: scalar.clone(),
                elements: [int(1)].into_iter().collect(),
            },
            read(5),
            index(6),
            read(7),
            I::WriteCell {
                cell: object(3),
                value: int(1),
            },
            read(8),
            index(9),
            I::ReadCell {
                dst: int(10),
                cell: object(3),
            },
        ],
        Terminator::Return(Some(int(8))),
    );
    let mut types = vec![scalar.clone(); 11];
    types[4] = Ty::array(Box::new(scalar));
    let mut raw = module(
        vec![entry],
        types,
        ModuleIdentity::single_file("memory-types"),
    );
    let function = &mut raw.functions[0];
    for id in [2, 3] {
        function.temps[id].ty = ValueType::HeapObject;
        function.carriers.registers.insert(id, MirCarrier::Cell);
    }
    let (output, _) = transform(raw);
    let body = &output.functions[0].blocks[0].instructions;
    assert!(matches!(body[5], I::ReadCell { .. }));
    assert!(matches!(body[6], I::ReadAggregateIndex { .. }));
    assert!(matches!(body[7], I::Move { src, .. } if src == int(5)));
    assert!(matches!(body[8], I::WriteCell { cell, .. } if cell == object(3)));
    assert!(matches!(body[9], I::ReadCell { dst, .. } if dst == int(8)));
    assert!(matches!(body[10], I::Move { src, .. } if src == int(6)));
    assert!(matches!(body[11], I::Move { dst, src } if dst == int(10) && src == int(1)));
}
