use super::{checked, insert, stripped};
use crate::source::{lower::module_contract, program::lower_program_with_demands};
use crate::tests::common::compilation;
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::{
    program::contract::BodyRole,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::{
    abi::representation::ValueType, builtin_bridges::RuntimePrimitive, exec_types::PublicItem,
};
use kagari_mir::{
    function::MirModule,
    instruction::{CallTarget, Instruction, Terminator},
    program::VerifiedMirProgram,
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_source::source_database::SourceDatabase;

fn lower(files: &[(&str, &str)]) -> VerifiedMirProgram {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    for (name, text) in files {
        let file = insert(&mut sources, name, text);
        if *name == "root" {
            root = Some(file);
        }
    }
    let program = checked(&sources, root.unwrap());
    let input = compilation(&program);
    let contract =
        module_contract(input.module(input.root()).unwrap(), &Default::default()).unwrap();
    let mir =
        lower_program_with_demands(&compilation(&program), &Default::default(), None).unwrap();
    let public_statics = |items: &[PublicItem]| {
        items
            .iter()
            .filter_map(|item| match item {
                PublicItem::Static(contract) => Some(contract.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        public_statics(&contract.public_items),
        public_statics(
            &mir.modules()
                .iter()
                .find(|module| &module.identity == mir.root())
                .unwrap()
                .abi
                .public_items
        ),
    );
    mir
}

fn module<'a>(program: &'a VerifiedMirProgram, path: &[&str]) -> &'a MirModule {
    program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(path))
        .unwrap()
}

fn interpolation_steps(program: &VerifiedMirProgram) -> Vec<String> {
    let root = module(program, &["root"]);
    let function = root.functions.iter().find(|f| f.name == "run").unwrap();
    let mut steps = Vec::new();
    let mut pending_read = None;
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        match instruction {
            Instruction::LoadModule { dst, slot } => {
                assert!(
                    pending_read.is_none(),
                    "previous hole must be formatted first"
                );
                let name = &root.module_slots[slot.index()].contract.name;
                steps.push(format!("read {name}"));
                pending_read = Some((name, *dst));
            }
            Instruction::Call {
                callee: CallTarget::RuntimePrimitive(RuntimePrimitive::StringPartsJoin),
                ..
            } => {
                assert!(pending_read.is_none());
                steps.push("join".into());
            }
            Instruction::Call { args, dst, .. } => {
                let (name, value) = pending_read.take().expect("one read per formatting call");
                assert_eq!(args.as_slice(), &[value]);
                assert_eq!(
                    dst.value().expect("formatted String result").ty,
                    ValueType::Str
                );
                steps.push(format!("format {name}"));
            }
            _ => {}
        }
    }
    assert!(pending_read.is_none());
    steps
}

#[test]
fn interpolation_reads_and_formats_each_static_occurrence_in_order() {
    let mir = lower(&[(
        "root",
        r#"
        use std::fmt::{Display, Debug};
        struct Item {}
        impl Item { fn display(self) -> String { "wrong inherent method" } }
        impl Display for Item {
            fn display(self) -> String { STATE += 1; "display" }
        }
        impl Debug for Item {
            fn debug(self) -> String { STATE += 10; "debug" }
        }
        static var STATE: i32 = 0;
        static val ITEM: Item = Item {};
        static val LATER: i32 = { STATE += 100; STATE };
        fn run() -> String { "{STATE}{ITEM}{STATE:?}{ITEM:?}{LATER}" }
    "#,
    )]);
    assert_eq!(
        interpolation_steps(&mir),
        [
            "read STATE",
            "format STATE",
            "read ITEM",
            "format ITEM",
            "read STATE",
            "format STATE",
            "read ITEM",
            "format ITEM",
            "read LATER",
            "format LATER",
            "join",
        ]
    );
}

#[test]
fn interpolation_keeps_formatter_traps_before_later_static_initialization() {
    let mir = lower(&[(
        "root",
        r#"
        use std::fmt::{Display, Debug};
        struct Item {}
        impl Display for Item {
            fn display(self) -> String { STATE += 1; "done" }
        }
        impl Debug for Item {
            fn debug(self) -> String {
                STATE += 10;
                val zero = 0;
                1 / zero;
                "unreachable"
            }
        }
        static var STATE: i32 = 0;
        static val ITEM: Item = Item {};
        static val LATER: i32 = { STATE += 100; STATE };
        fn run() -> String { "{ITEM}{ITEM:?}{LATER}" }
    "#,
    )]);
    // The potentially trapping formatter precedes even the load that activates LATER.
    // Runtime state-after-trap assertions belong to the SDK execution harness.
    assert_eq!(
        interpolation_steps(&mir),
        [
            "read ITEM",
            "format ITEM",
            "read ITEM",
            "format ITEM",
            "read LATER",
            "format LATER",
            "join",
        ]
    );
}

#[test]
fn static_descriptors_preserve_suppliers_hidden_initializers_and_source_free_products() {
    let mir = lower(&[
        (
            "dep",
            "static val PRIVATE: i32 = 7; pub static var COUNT: i32 = 0;",
        ),
        ("facade", "pub use pkg::dep::COUNT as ALIAS;"),
        (
            "root",
            "use pkg::facade::ALIAS; mod nested { static val UNUSED: () = (); } fn run() -> i32 { ALIAS += 1; ALIAS }",
        ),
    ]);
    let supplier = module(&mir, &["dep"]);
    let consumer = module(&mir, &["root"]);
    assert_eq!(supplier.module_slots.len(), 2);
    assert_eq!(consumer.module_slots.len(), 1);
    assert_eq!(consumer.module_slots[0], supplier.module_slots[1]);
    assert_eq!(module(&mir, &["root", "nested"]).module_slots.len(), 1);
    assert!(
        supplier
            .abi
            .public_items
            .iter()
            .any(|item| matches!(item, PublicItem::Static(contract) if contract.name == "COUNT"))
    );
    assert!(
        !supplier
            .abi
            .public_items
            .iter()
            .any(|item| matches!(item, PublicItem::Static(contract) if contract.name == "PRIVATE"))
    );
    for owner in mir.modules() {
        for slot in &owner.module_slots {
            if slot.contract.supplier != owner.identity {
                continue;
            }
            let initializer = &owner.functions[slot.initializer.index()];
            assert!(initializer.params.is_empty());
            assert_eq!(
                initializer.semantic.result.as_ref(),
                Some(&slot.contract.ty)
            );
            assert!(!initializer.effects.may_suspend);
            let identity = &initializer.instance.declaration;
            assert_eq!(identity.depth(), 1);
            assert_eq!(identity.kind(), Some(DefinitionKind::Static));
            assert_eq!(identity, &slot.contract.declaration);
            assert!(initializer.instance.arguments.is_empty());
            assert!(initializer.instance.generated.is_none());
            assert!(!owner.abi.public_items.iter().any(|item| matches!(item, PublicItem::Function(function) if function.signature.name == initializer.name)));
        }
    }
    // Same supplier and result type, but neither initializer may initialize the other static.
    let mut swapped = supplier.clone();
    let first = swapped.module_slots[0].initializer;
    swapped.module_slots[0].initializer = swapped.module_slots[1].initializer;
    swapped.module_slots[1].initializer = first;
    assert!(matches!(
        verify_mir(swapped, &Default::default()),
        Err(error) if error.kind == MirVerificationErrorKind::InvalidModuleSlot
    ));

    let cancel = Default::default();
    let decoded = stripped(&mir, &cancel);
    let program = decoded.program();
    let supplier = program
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["dep"]))
        .unwrap();
    let consumer = &program.modules[program.root.index()];
    assert_eq!(consumer.statics[0], supplier.statics[1]);
    for slot in &supplier.statics {
        let initializer = &program.functions[slot.initializer.index()];
        assert!(initializer.signature.params.is_empty());
        assert_eq!(initializer.role, BodyRole::Initializer);
        assert_eq!(initializer.identity.module(), &slot.contract.supplier);
        assert_eq!(initializer.signature.result, slot.contract.ty);
    }
    // An importing descriptor cannot choose a different recipe, even when
    // both private initializers have the same result type.
    let mut swapped = program.clone();
    swapped.modules[program.root.index()].statics[0].initializer = supplier.statics[0].initializer;
    assert!(matches!(
        VerifiedCompactProgram::new(swapped, &cancel),
        Err(VerifyError::InvalidProduct {
            reason: "imported static contract",
            ..
        })
    ));
}

#[test]
fn unused_initializers_retain_closures_generics_coercions_and_static_body_captures() {
    let mir = lower(&[
        ("dep", "pub fn identity<T>(value: T) -> T { value }"),
        (
            "root",
            r#"
            use pkg::dep::identity;
            trait Read { fn read(self) -> i32; }
            struct Box { val value: i32 }
            impl Read for Box { fn read(self) -> i32 { self.value } }
            static val VIEW: Read = Box { value: identity(42) };
            static val CALLBACK: fn() -> i32 = {
                var count = identity(40);
                || { count += 1; count }
            };
        "#,
        ),
    ]);
    let root = module(&mir, &["root"]);
    let callback = root
        .module_slots
        .iter()
        .find(|slot| slot.contract.name == "CALLBACK")
        .unwrap();
    let initializer = &root.functions[callback.initializer.index()];
    let instructions: Vec<_> = initializer
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .collect();
    assert!(
        instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::MakeCell { .. }))
    );
    let closure = instructions
        .iter()
        .find_map(|instruction| match instruction {
            Instruction::MakeClosure {
                function, captures, ..
            } if captures.len() == 1 => Some(*function),
            _ => None,
        })
        .expect("initializer closure retains its mutable local cell");
    let closure = &root.functions[closure.index()];
    assert!(
        closure
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(instruction, Instruction::WriteCell { .. }))
    );
    assert_eq!(closure.debug.captured_bindings[0].name, "count");
    assert!(
        module(&mir, &["dep"])
            .functions
            .iter()
            .any(|function| !function.instance.arguments.is_empty())
    );
    let view = root
        .module_slots
        .iter()
        .find(|slot| slot.contract.name == "VIEW")
        .unwrap();
    let initializer = &root.functions[view.initializer.index()];
    assert_eq!(
        initializer.semantic.result.as_ref(),
        Some(&view.contract.ty)
    );
    stripped(&mir, &Default::default());

    // A module with no authored function still owns real initializer/adapter bodies.
    let only_statics = lower(&[(
        "root",
        "static val COMPARE: bool = (1, 2) == (1, 2); static val EMPTY: () = ();",
    )]);
    stripped(&only_statics, &Default::default());
}

#[test]
fn static_assignment_initializes_first_and_reads_the_compound_operand_after_rhs() {
    let mir = lower(&[(
        "root",
        include_str!("../../../tests/fixtures/compact-statics.kgr"),
    )]);
    let root = module(&mir, &["root"]);
    for name in ["plain", "compound"] {
        let function = root
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        let instructions: Vec<_> = function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .collect();
        let store = instructions
            .iter()
            .position(|op| matches!(op, Instruction::StoreModule { .. }))
            .unwrap();
        let before_store = &instructions[..store];
        let call = before_store
            .iter()
            .position(|op| matches!(op, Instruction::Call { .. }))
            .unwrap();
        let loads = before_store
            .iter()
            .enumerate()
            .filter_map(|(index, op)| match op {
                Instruction::LoadModule { dst, slot } => Some((index, *slot, *dst)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let (init, slot, _) = loads[0];
        assert!(init < call);
        assert!(
            matches!(instructions[store], Instruction::StoreModule { slot: target, .. } if *target == slot)
        );
        if name == "compound" {
            assert_eq!(loads.len(), 2);
            let (read, current_slot, value) = loads[1];
            assert_eq!(current_slot, slot);
            assert!(call < read);
            assert!(
                before_store[read + 1..]
                    .iter()
                    .any(|op| matches!(op, Instruction::Binary { lhs, .. } if *lhs == value))
            );
        } else {
            assert_eq!(loads.len(), 1);
        }
        assert!(
            function
                .blocks
                .iter()
                .any(|block| matches!(block.terminator, Some(Terminator::Return(_))))
        );
    }
}

#[test]
fn static_roots_are_captured_early_but_projections_are_read_after_rhs() {
    let mir = lower(&[(
        "root",
        r#"
        struct Box { var values: [i32] }
        static var BOX: Box = Box { values: [0] };
        fn index() -> u64 { BOX = Box { values: [1] }; 0u64 }
        fn rhs() -> i32 { BOX = Box { values: [2] }; 3 }
        fn update() { BOX.values[index()] = rhs(); }
    "#,
    )]);
    let root = module(&mir, &["root"]);
    let function = root
        .functions
        .iter()
        .find(|function| function.name == "update")
        .unwrap();
    let instructions: Vec<_> = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .collect();
    let load = instructions
        .iter()
        .position(|instruction| matches!(instruction, Instruction::LoadModule { .. }))
        .unwrap();
    let receiver = instructions
        .iter()
        .position(|instruction| matches!(instruction, Instruction::ReadAggregateField { .. }))
        .unwrap();
    let calls: Vec<_> = instructions
        .iter()
        .enumerate()
        .filter_map(|(index, instruction)| {
            matches!(instruction, Instruction::Call { .. }).then_some(index)
        })
        .collect();
    assert_eq!(calls.len(), 2);
    assert!(load < calls[0] && calls[0] < calls[1] && calls[1] < receiver);
    assert_eq!(
        instructions
            .iter()
            .filter(|instruction| matches!(instruction, Instruction::LoadModule { .. }))
            .count(),
        1
    );
    assert_eq!(
        instructions
            .iter()
            .filter(|instruction| matches!(instruction, Instruction::ReadAggregateField { .. }))
            .count(),
        1
    );
}
