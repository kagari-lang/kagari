use crate::{
    bytecode::compact_emit::{emit, emit_with_level},
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::CompactProgram,
    verify::VerifiedCompactProgram,
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::{ClosureKind, GeneratedEntry},
    ids::FunctionRef,
    updates::{BodyClassification, CallRequirement},
};
use kagari_mir::{passes::OptLevel, program::VerifiedMirProgram};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{slice, sync::Arc};

const ASYNC: &str = include_str!("../../../../tests/fixtures/compact-async.kgr");
const GENERATED_ASYNC: &str =
    include_str!("../../../../tests/fixtures/updates/body-classification.kgr");

fn authored_mir(source: &str, level: OptLevel, cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-async.kgr", source));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || (module.package().as_str() == "kagari-core" && module.path_eq(&["future"])))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_exact_provider_evidence(&checked, [], cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    lower_program_with_demands(&input, &options, None).unwrap()
}

#[test]
fn named_async_factories_preserve_dual_banks_and_resume_watches() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let mir = authored_mir(ASYNC, level, &cancel);
        let program = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&program, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let program = verified.program();
        let factory_id = named(program, "chain");
        let factory = verified.function(factory_id).unwrap();
        let code = verified.instructions(factory_id).unwrap();
        let Operands::MakeFuture {
            ref_base,
            scalar_base,
            dst,
            target,
        } = instruction(code, Opcode::MakeFuture).operands
        else {
            unreachable!()
        };
        let resume_id = FunctionRef::new(target as usize);
        let resume = verified.function(resume_id).unwrap();
        assert!(!factory.is_async);
        assert!(resume.is_async);
        assert!(
            matches!(resume.identity.generated.as_deref(), Some(GeneratedEntry::AsyncResume { factory: owner }) if owner.as_ref() == &factory.identity)
        );
        assert_eq!(
            factory.refs[dst as usize],
            SlotType::Value(factory.signature.result.clone())
        );
        assert_eq!(resume.signature.params, factory.signature.params);
        assert_eq!(resume.param_counts(), (2, 2));
        for (local, param) in resume.refs[..2]
            .iter()
            .chain(&resume.scalars[..2])
            .zip([0, 2, 1, 3])
        {
            assert_eq!(
                local,
                &SlotType::Value(factory.signature.params[param].clone())
            );
        }
        assert_eq!(ref_base as usize, factory.refs.len());
        assert_eq!(scalar_base as usize, factory.scalars.len());
        assert_eq!((factory.max_out_refs, factory.max_out_scalars), (2, 2));
        let staged = code
            .iter()
            .filter_map(|op| match (op.opcode, op.operands) {
                (Opcode::MoveToOutRef | Opcode::MoveToOutScalar, Operands::Ab { a, .. }) => {
                    Some((op.opcode, a))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            staged,
            [
                (Opcode::MoveToOutRef, ref_base),
                (Opcode::MoveToOutScalar, scalar_base),
                (Opcode::MoveToOutRef, ref_base + 1),
                (Opcode::MoveToOutScalar, scalar_base + 1),
            ]
        );
        assert!(
            program
                .update_evidence
                .bodies
                .iter()
                .any(|record| record.requirement.origin == resume.identity
                    && record.classification
                        == BodyClassification::Resume(factory.identity.clone()))
        );
        assert!(
            !program
                .update_evidence
                .targets
                .iter()
                .any(|target| target.function == resume_id)
        );

        let code = verified.instructions(resume_id).unwrap();
        let step = named(program, "step");
        assert!(code.iter().any(|op| matches!(op.operands, Operands::CallDirect { target, result: ResultSlot::Ref(_), .. } if target as usize == step.index())));
        instruction(code, Opcode::MakeCellScalar);
        let Operands::MakeClosure { target, .. } = instruction(code, Opcode::MakeClosure).operands
        else {
            unreachable!()
        };
        let closure = verified
            .closure_entry(FunctionRef::new(target as usize))
            .unwrap();
        let cell = SlotType::Cell(Ty::builtin(BuiltinType::I32));
        assert_eq!(closure.captures(), slice::from_ref(&cell));
        let await_op = instruction(code, Opcode::Await);
        let Operands::Await {
            result: ResultSlot::Scalar(result),
            ..
        } = await_op.operands
        else {
            panic!("step's i32 output must use a scalar destination")
        };
        assert_eq!(
            resume.scalars[result as usize],
            SlotType::Value(Ty::builtin(BuiltinType::I32))
        );
        assert!(
            code.iter()
                .any(|op| op.start_pc > await_op.start_pc && op.opcode == Opcode::CallClosure)
        );

        let at_await =
            |name| {
                resume.debug.locals.iter().find(|local| {
                    local.name == name && local.pcs.contains(&(await_op.start_pc as u32))
                })
            };
        let inspectable = level != OptLevel::Release;
        assert_eq!(
            at_await("watched").map(|w| (w.bank, w.slot)),
            inspectable.then_some((SlotBank::Ref, 0))
        );
        let count = at_await("count").unwrap();
        assert_eq!(count.bank, SlotBank::Ref);
        assert_eq!(resume.refs[usize::from(count.slot)], cell);
        assert!(at_await("before").is_some());
        assert!(at_await("after").is_none());
        assert!(resume.debug.locals.iter().any(|local| local.name == "after"
            && local.bank == SlotBank::Scalar
            && local.pcs.start as usize >= await_op.next_pc));
        assert_eq!(
            resume
                .debug
                .locals
                .iter()
                .any(|local| local.name == "branch"),
            inspectable
        );
        assert!(at_await("branch").is_none());
        let mask = verified
            .park_liveness(resume_id)
            .unwrap()
            .iter()
            .find(|entry| entry.pc == await_op.start_pc as u32)
            .unwrap();
        assert!(marked(mask.ref_mask(), count.slot));
        assert!(!marked(mask.watch_mask(), count.slot));
        assert_eq!(marked(mask.watch_mask(), 0), inspectable);
        assert!(!marked(mask.ref_mask(), 0));
        if !inspectable {
            assert!(mask.watch_mask().iter().all(|word| *word == 0));
        }

        let Operands::MakeFuture { target, .. } =
            instruction(verified.instructions(step).unwrap(), Opcode::MakeFuture).operands
        else {
            unreachable!()
        };
        let code = verified
            .instructions(FunctionRef::new(target as usize))
            .unwrap();
        let awaits = code
            .iter()
            .filter(|op| op.opcode == Opcode::Await)
            .collect::<Vec<_>>();
        let [pending, noop] = awaits[..] else {
            panic!("expected reference and Unit await sites")
        };
        assert!(matches!(
            pending.operands,
            Operands::Await {
                result: ResultSlot::Ref(_),
                ..
            }
        ));
        assert!(matches!(
            noop.operands,
            Operands::Await {
                result: ResultSlot::Unit,
                ..
            }
        ));
        assert!(matches!(
            code.iter()
                .find(|op| op.start_pc == noop.next_pc)
                .unwrap()
                .opcode,
            Opcode::LoadConst | Opcode::LoadImmI
        ));
    }
}

#[test]
fn generated_async_constructions_keep_exact_owners_and_retained_evidence() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(GENERATED_ASYNC, OptLevel::None, &cancel);
    let draft = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&draft, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let program = verified.program();
    let outer = named(program, "asynchronous");
    let make_future = |id| {
        let Operands::MakeFuture { target, .. } =
            instruction(verified.instructions(id).unwrap(), Opcode::MakeFuture).operands
        else {
            unreachable!()
        };
        FunctionRef::new(target as usize)
    };
    let outer_resume = make_future(outer);
    let Operands::MakeClosure { target, .. } = instruction(
        verified.instructions(outer_resume).unwrap(),
        Opcode::MakeClosure,
    )
    .operands
    else {
        unreachable!()
    };
    let factory_id = FunctionRef::new(target as usize);
    let resume_id = make_future(factory_id);
    let block_id = make_future(resume_id);
    let outer_resume = verified.function(outer_resume).unwrap();
    let factory = verified.function(factory_id).unwrap();
    let resume = verified.function(resume_id).unwrap();
    let block = verified.function(block_id).unwrap();
    assert!(matches!(factory.identity.generated.as_deref(),
        Some(GeneratedEntry::Closure { owner, kind: ClosureKind::AsyncFactory, .. })
        if owner.as_ref() == &outer_resume.identity));
    assert!(matches!(resume.identity.generated.as_deref(),
        Some(GeneratedEntry::AsyncResume { factory: owner }) if owner.as_ref() == &factory.identity));
    assert!(matches!(block.identity.generated.as_deref(),
        Some(GeneratedEntry::Closure { owner, kind: ClosureKind::AsyncBlock, .. })
        if owner.as_ref() == &resume.identity));

    let capture = Ty::builtin(BuiltinType::I32);
    for (id, creator, classification) in [
        (
            factory_id,
            outer_resume,
            BodyClassification::Async(outer_resume.identity.clone()),
        ),
        (
            resume_id,
            factory,
            BodyClassification::Resume(factory.identity.clone()),
        ),
        (
            block_id,
            resume,
            BodyClassification::Async(resume.identity.clone()),
        ),
    ] {
        let body = verified.function(id).unwrap();
        let entry = verified.closure_entry(id).unwrap();
        assert_eq!(entry.captures(), &[SlotType::Value(capture.clone())]);
        assert!(body.signature.params.is_empty());
        assert!(
            !program
                .update_evidence
                .targets
                .iter()
                .any(|target| target.function == id)
        );
        let evidence = &program.update_evidence.bodies;
        let record = evidence
            .iter()
            .find(|record| record.requirement.origin == body.identity)
            .unwrap();
        assert_eq!(record.classification, classification);
        assert_eq!(record.captures, slice::from_ref(&capture));
        let creation = evidence
            .iter()
            .find(|record| record.requirement.origin == creator.identity)
            .unwrap();
        assert!(
            creation
                .requirement
                .calls
                .contains(&CallRequirement::RetainedBody(body.identity.clone()))
        );
    }
}

fn named(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(
        program
            .functions
            .iter()
            .position(|body| {
                body.identity.generated.is_none() && body.identity.declaration.name() == Some(name)
            })
            .unwrap(),
    )
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}

fn marked(mask: &[u64], slot: u16) -> bool {
    mask.get(usize::from(slot / 64))
        .is_some_and(|word| word & (1 << (slot % 64)) != 0)
}
