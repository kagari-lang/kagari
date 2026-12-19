//! Checked resume-body IR before source async syntax is enabled.
use crate::{source::program::lower_program_with_demands, tests::common};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{TypeDefKind, native::NativeStorageLayout},
    exec_types::PublicItem,
    updates::UpdateEvidence,
};
use kagari_mir::{
    function::{MirModule, MirTemp},
    ids::{LocalId, TempId},
    instruction::{Instruction, MirValue, OperationResult},
    program::{VerifiedMirProgram, records::MirProgram, updates, verify_program},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::language::binding;

fn program() -> (Vec<MirModule>, usize, UpdateEvidence) {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("future.kgr", binding::future_declaration().module().clone())
        .unwrap();
    let file = sources
        .set(
            "future.kgr",
            "pub native struct Future<T>; fn wait(value: Future<i32>) -> i32 { 0 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let checked = snapshot.check_program(file, &Default::default()).unwrap();
    let program = lower_program_with_demands(
        &common::bare_compilation(&checked),
        &Default::default(),
        None,
    )
    .unwrap();
    let root = program.root().clone();
    let program = program.into_unverified(&Default::default()).unwrap();
    let mut modules = program.modules;
    let index = modules
        .iter()
        .position(|module| module.identity == root)
        .unwrap();
    let module = &mut modules[index];
    let function = module
        .functions
        .iter_mut()
        .find(|function| function.name == "wait")
        .unwrap();
    let future = function.semantic.params[&0].clone();
    let value = MirValue {
        temp: TempId::new(function.temps.len()),
        ty: ValueType::HeapObject,
    };
    function.temps.push(MirTemp { ty: value.ty });
    function
        .semantic
        .registers
        .insert(value.temp.index(), future.clone());
    let block = &mut function.blocks[function.entry.index()];
    let Instruction::LoadConst { dst, .. } = block.instructions[0] else {
        panic!("constant return");
    };
    block.instructions[0] = Instruction::LoadLocal {
        dst: value,
        local: LocalId::new(0),
    };
    block.instructions.push(Instruction::Await {
        dst: OperationResult::Value(dst),
        value,
        future,
    });
    block.instruction_spans.push(block.instruction_spans[0]);
    block.instruction_scopes.push(block.instruction_scopes[0]);
    for instruction in &block.instructions {
        function.effects = function.effects.union(instruction.effects());
    }
    (modules, index, program.update_evidence.publication)
}

fn verified(modules: Vec<MirModule>, root: usize, original: UpdateEvidence) -> VerifiedMirProgram {
    let update_evidence = updates::build(
        &modules,
        updates::EvidenceInputs {
            sources: original.sources,
            initializers: original.initializers,
            selections: original.selections,
            classifications: original
                .bodies
                .into_iter()
                .map(|body| (body.requirement.origin, body.classification))
                .collect(),
        },
        &Default::default(),
    )
    .unwrap();
    verify_program(
        MirProgram {
            interface_views: Default::default(),
            overflow: Default::default(),
            root: modules[root].identity.clone(),
            update_evidence,
            modules,
            exports: Default::default(),
        },
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn async_mir_suspension_contract() {
    let (modules, root, evidence) = program();
    verified(modules.clone(), root, evidence);

    for mutation in 0..3 {
        let mut module = modules[root].clone();
        let function = module
            .functions
            .iter_mut()
            .find(|function| function.name == "wait")
            .unwrap();
        let block = &mut function.blocks[function.entry.index()];
        match mutation {
            0 => function.effects.may_suspend = false,
            1 => {
                let Instruction::Await { dst, value, .. } = &mut block.instructions[1] else {
                    unreachable!();
                };
                *value = dst.value().unwrap();
            }
            2 => {
                let PublicItem::Type(ty) = module
                    .abi
                    .public_items
                    .iter_mut()
                    .find(|item| matches!(item, PublicItem::Type(_)))
                    .unwrap()
                else {
                    unreachable!();
                };
                ty.kind = TypeDefKind::NativeStorage(NativeStorageLayout::Opaque);
            }
            _ => unreachable!(),
        }
        assert!(
            common::verify_edited(module).is_err(),
            "MIR mutation {mutation}"
        );
    }
}
