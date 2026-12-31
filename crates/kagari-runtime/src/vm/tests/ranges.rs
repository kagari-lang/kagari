use std::{assert_matches, collections::HashSet};

use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{
    verify::{Rule, VerifyError},
    word::{CompactOp, encode},
};
use kagari_exec::layout::{StructFieldLayout, StructLayout};
use kagari_types::{language::binding::range_declaration, range::RangeKind};

use super::{
    Argument, BuiltinType, CancellationToken, CheckedCompilation, DefinitionId, DefinitionKind,
    Fault, FunctionRef, Layout, MirLoweringOptions, ModuleRef, Opcode, Operands, OptLevel,
    Published, RuntimeLimits, Shape, SlotType, SourceFile, Ty, Value, VerifiedCompactProgram,
    Visibility, Vm, add_body, compact_emit, empty_product, function, link_core_fixture,
    lower_program, parameter, verify,
};
use crate::{
    api::compact_fixture::{fixture_view, foundation},
    code::tests::source_free_product,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-ranges.kgr");

fn compile(
    mir_level: OptLevel,
    level: OptLevel,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let main = SourceFile::new("compact-kernel-ranges.kgr", SOURCE);
    let root = main.id();
    let snapshot = fixture_view(main, |module| foundation(module, &[]), cancel);
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = mir_level;
    let mir = lower_program(&input, &options).unwrap();
    verify(compact_emit::emit_with_level(&mir, level, cancel).unwrap())
}

#[test]
fn stripped_split_range_reads_end_by_field_slot_not_staging_order() {
    let cancel = CancellationToken::default();
    let int = Ty::builtin(BuiltinType::I32);
    let mut supplier = empty_product("intervals").modules.remove(0);
    supplier.identity = ModuleIdentity::root("intervals");
    let declaration = DefinitionId::root(supplier.identity.clone())
        .unwrap()
        .child(DefinitionKind::Struct, "Range", 0)
        .unwrap();
    let fields = ["start", "end"].map(|name| StructFieldLayout {
        declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
        name: name.into(),
        ty: int.clone(),
        mutable: false,
        visibility: Visibility::Public,
    });
    let layout = StructLayout {
        is_value: true,
        declaration,
        arguments: vec![int.clone()],
        fields: fields.into(),
    };
    let range = layout.application();
    supplier.layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Structure(layout),
    });

    // Chapter 14, Range values: same destinations, exchange only s0 and s1.
    // Neither package contains Core code, iteration evidence or optional sections.
    let mut program = empty_product("consumer");
    program.reload = None;
    program.modules[0].identity = ModuleIdentity::root("consumer");
    program.modules[0].structures.push(range.clone());
    let cases = [
        ("end_first", [0x0001_0307, 0x0207], 8),
        ("exchanged", [0x0307, 0x0001_0207], 3),
    ];
    for (name, [end, start], _) in cases {
        let index = add_body(&mut program, name, int.clone());
        parameter(&mut program, index, &int);
        parameter(&mut program, index, &int);
        let body = &mut program.functions[index];
        body.refs.push(SlotType::Value(range.clone()));
        body.max_out_scalars = 2;
        body.words = [end, start, 0x0002_002d, 0, 0x2f, 0x0001_0000, 0x1b]
            .map(CompactOp)
            .into();
    }
    program.modules.insert(0, supplier);
    program.root = ModuleRef::new(1);
    program.modules[1].dependencies.push(ModuleRef::new(0));
    let product = source_free_product(program, &cancel);
    let loaded = product.program();
    assert!(
        loaded.reload.is_none() && loaded.reflection.is_none() && loaded.source_manifest.is_none()
    );
    let cases = cases.map(|(name, _, expected)| (function(&product, name).1, expected));
    let image = Published::link(product, &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    for (id, expected) in cases {
        let entry = image.function_ref(&id).unwrap();
        let args = [Argument::Scalar(3), Argument::Scalar(8)];
        let Value::Scalar(actual) = vm.run(entry, &args, &cancel).unwrap() else {
            panic!("expected the i32 end field");
        };
        assert_eq!(actual, expected);
    }
}

#[test]
fn authored_range_bounds_roundtrip_and_execute_as_value_structs() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(OptLevel::None, level, &cancel);
        let mut owners = HashSet::new();
        for index in 0..product.program().functions.len() {
            let id = FunctionRef::new(index);
            if product.owner_module(id) != Some(product.program().root) {
                continue;
            }
            for op in product.instructions(id).unwrap() {
                if let Operands::Construct {
                    layout,
                    variant: None,
                    ..
                } = op.operands
                {
                    let layout = product.struct_layout(id, layout).unwrap();
                    assert!(layout.is_value);
                    owners.insert(layout.declaration.clone());
                }
            }
        }
        assert_eq!(owners, HashSet::from(RangeKind::ALL.map(range_declaration)));
        let image = link_core_fixture(product, &cancel);
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        assert!(matches!(
            vm.run(image.revision.entry().unwrap(), &[], &cancel)
                .unwrap(),
            Value::Scalar(1)
        ));
    }
}

#[test]
fn authored_narrow_range_step_traps_at_the_original_checked_add() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(OptLevel::None, level, &cancel);
        let (add, add_id) = function(&product, "advance");
        let (_, range) = function(&product, "stepped_end");
        let add_pc = product
            .instructions(add)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::NumericBinary)
            .unwrap()
            .start_pc;
        let image = link_core_fixture(product, &cancel);
        let range = image.function_ref(&range).unwrap();
        let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
        let args = |step| [Argument::Scalar(126), Argument::Scalar(step)];
        assert!(matches!(
            vm.run(range, &args(1), &cancel),
            Ok(Value::Scalar(1))
        ));
        let Err(error) = vm.run(range, &args(2), &cancel) else {
            panic!("range end must not wrap from 127 to -128");
        };
        assert!(matches!(error.fault, Fault::Overflow));
        let location = error.location.unwrap();
        assert_eq!(location.body_index() as usize, add.index());
        assert_eq!(location.function(), &add_id);
        assert_eq!(location.pc, add_pc);
        let span = location.source.unwrap().span;
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "end + step"
        );
    }
}

#[test]
fn range_construction_requires_both_exact_field_inputs() {
    let cancel = CancellationToken::default();
    let program = compile(OptLevel::None, OptLevel::None, &cancel);
    let (make, _) = function(&program, "signed_range");
    let code = program.instructions(make).unwrap();
    let index = code
        .iter()
        .position(|op| op.opcode == Opcode::MakeStruct)
        .unwrap();
    let Operands::Construct { scalar_base, .. } = code[index].operands else {
        unreachable!()
    };
    let end = code[..index]
        .iter()
        .find(|op| {
            op.opcode == Opcode::MoveToOutScalar
                && matches!(op.operands, Operands::Ab { a, .. } if a == scalar_base + 1)
        })
        .unwrap();
    let Operands::Ab { a, b } = end.operands else {
        unreachable!()
    };
    // Stage the unconverted i16 parameter, or overwrite start and omit end.
    for operands in [Operands::Ab { a, b: 1 }, Operands::Ab { a: scalar_base, b }] {
        let mut edited = program.program().clone();
        let words = encode(end.opcode, operands).unwrap();
        edited.functions[make.index()].words[end.start_pc..end.next_pc]
            .copy_from_slice(words.as_words());
        assert_matches!(
            VerifiedCompactProgram::new(edited, &cancel).unwrap_err(),
            VerifyError::InvalidProduct {
                rule: Rule::Flow,
                reason: "uninitialized or mistyped aggregate input",
                ..
            }
        );
    }
}

#[test]
fn counted_window_uses_field_slots_and_preserves_neighboring_component_calls() {
    let cancel = CancellationToken::default();
    // Keep the constructor for the independent staging rewrite. Release
    // MIR can eliminate the entire range once both fields are read.
    let product = compile(OptLevel::None, OptLevel::Release, &cancel);
    let (wire, id) = function(&product, "counted");
    let code = product.instructions(wire).unwrap();
    let index = code
        .iter()
        .position(|op| op.opcode == Opcode::MakeStruct)
        .unwrap();
    let moves = &code[index - 2..index];
    assert!(
        moves
            .iter()
            .all(|op| op.opcode == Opcode::MoveToOutScalar && op.next_pc == op.start_pc + 1)
    );
    let mut edited = product.program().clone();
    // Reverse the two complete moves, not their values. The tuple construction
    // and the scalar + tuple call still need the shifted outgoing windows.
    edited.functions[wire.index()]
        .words
        .swap(moves[0].start_pc, moves[1].start_pc);
    for product in [
        verify(edited),
        compile(OptLevel::Release, OptLevel::Release, &cancel),
    ] {
        let image = link_core_fixture(product, &cancel);
        let counted = image.function_ref(&id).unwrap();
        let mut vm = Vm::dedicated(
            image.revision,
            RuntimeLimits {
                max_heap_bytes: 0,
                ..Default::default()
            },
        );
        for (start, end, expected) in [(2, 4, 30), (4, 2, 0), (3, 3, 12)] {
            let args = [Argument::Scalar(start), Argument::Scalar(end)];
            let Value::Scalar(value) = vm.run(counted, &args, &cancel).unwrap() else {
                panic!("expected scalar sum");
            };
            assert_eq!(value, expected);
        }
    }
}
