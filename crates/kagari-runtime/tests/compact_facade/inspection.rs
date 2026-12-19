use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{
    CompactProviders, DebugPoint, DriveStatus, FutureRoot, Location, ReflectionAccessError,
    RuntimeLimits, Step, StepMode, StringRoot,
};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, stripped_product};

const DEBUG_URI: &str = "compact-kernel-async-debugger.kgr";
const DEBUG_SOURCE: &str = include_str!("../fixtures/compact-kernel-async-debugger.kgr");
const REFLECT_URI: &str = "compact-kernel-index-reflection.kgr";
const REFLECT_SOURCE: &str = include_str!("../fixtures/compact-kernel-index-reflection.kgr");

#[test]
fn source_free_facade_steps_and_watches_exact_async_body() {
    let cancel = CancellationToken::default();
    let draft = compile_fixture(SourceFile::new(DEBUG_URI, DEBUG_SOURCE), None, &[], &cancel);
    let product = stripped_product(draft, &cancel);
    let factory = product
        .program()
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("delayed"))
        .unwrap();
    let resume = product
        .instructions(FunctionRef::new(factory))
        .unwrap()
        .iter()
        .find_map(|op| match op.operands {
            Operands::MakeFuture { target, .. } => Some(target as usize),
            _ => None,
        })
        .unwrap();
    let instructions = product.instructions(FunctionRef::new(resume)).unwrap();
    let await_op = instructions
        .iter()
        .find(|op| op.opcode == Opcode::Await)
        .unwrap();
    let (await_pc, next_pc) = (await_op.start_pc, await_op.next_pc);
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(product, &cancel)
        .unwrap();
    let delayed = program
        .bind_async::<(FutureRoot<i32>, i32), i32>("delayed")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (pending, complete) = actor.pending::<i32>().unwrap();
    let task = actor
        .submit_with_cancel(delayed, (&pending, 11), &cancel)
        .unwrap();
    let target = task.debug_target();
    let mut awaiting = None;
    let status = actor
        .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
            assert!(point.is_for(target));
            if point.opcode() == Opcode::Await {
                let site = point.site(0).unwrap();
                assert_eq!(site.pc, await_pc);
                let (image, epoch, body) = (site.image_id, site.epoch, site.body_index());
                let location = point.location(0).unwrap();
                assert_eq!(
                    (location.image_id(), location.epoch(), location.body_index()),
                    (image, epoch, body)
                );
                assert_eq!(point.watch(0, "tag").unwrap().scalar::<i32>(), Some(11));
                assert_eq!(point.watch(0, "tag").unwrap().scalar::<u32>(), None);
                assert!(point.watch(0, "value").unwrap().ty().is_none());
                assert!(awaiting.replace(location).is_none());
            }
        })
        .unwrap();
    assert_eq!(status, DriveStatus::Waiting);
    let awaiting = awaiting.expect("the verified await was observed");
    let parked = actor.parked_location(target, 0).unwrap();
    let coords = |where_: &Location| (where_.image_id(), where_.epoch(), where_.body_index());
    assert_eq!(coords(&parked), coords(&awaiting));
    assert_eq!(parked.word_pc(), await_pc);
    let source = parked.source().unwrap();
    assert!(source.uri().ends_with(DEBUG_URI));
    let span = source.span();
    assert_eq!(
        &DEBUG_SOURCE[span.start as usize..span.end as usize],
        "pending.await"
    );

    let watched = actor
        .watch_parked(target, 0, "watched")
        .unwrap()
        .indexed_root()
        .unwrap();
    let mut sibling = program.runtime(RuntimeLimits::default());
    assert!(
        sibling
            .watch_parked(target, 0, "watched")
            .unwrap()
            .ty()
            .is_none()
    );
    assert_eq!(
        actor
            .reflect_get_index::<i32>(&watched, 1, &cancel)
            .unwrap(),
        37
    );
    assert!(complete.complete(7).unwrap());
    let mut step = Step::new(target, StepMode::Over { frame_count: 1 });
    let mut stopped_at = None;
    let final_status = actor
        .drive_observed(&mut |point| {
            if step.observe(point) {
                assert!(stopped_at.replace(point.location(0).unwrap()).is_none());
            }
        })
        .unwrap();
    assert_eq!(final_status, DriveStatus::Idle);
    let stopped_at = stopped_at.expect("the step observed the continuation");
    assert_eq!(coords(&stopped_at), coords(&awaiting));
    assert_eq!(stopped_at.word_pc(), next_pc);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 117);
    assert_eq!(
        actor
            .reflect_get_index::<i32>(&watched, 0, &cancel)
            .unwrap(),
        11
    );
}

#[test]
fn source_free_facade_reflects_a_declared_field_and_replaces_tuple_by_value() {
    let cancel = CancellationToken::default();
    let draft = compile_fixture(
        SourceFile::new(REFLECT_URI, REFLECT_SOURCE),
        None,
        &[],
        &cancel,
    );
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap();
    let fields = program.public_type("Collections", &[]).unwrap();
    assert!(fields.fields.iter().any(|field| field.name == "pair"));
    assert!(!fields.fields.iter().any(|field| field.name == "hidden"));
    assert_eq!(
        program.function_metadata("fresh").unwrap().signature.result,
        fields.ty
    );
    let fresh = program
        .bind_struct::<()>("fresh", "Collections", &[])
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let root = actor.call_struct(&fresh, (), &cancel).unwrap();
    assert_eq!(actor.reflect_type_of(&root).unwrap(), &fields.ty);
    assert!(matches!(
        actor.reflect_indexed_field(&root, "hidden", &cancel),
        Err(ReflectionAccessError::Missing)
    ));
    let pair = actor.reflect_indexed_field(&root, "pair", &cancel).unwrap();
    let copy = actor
        .reflect_set_index::<i32>(&pair, 1, -2, &cancel)
        .unwrap();
    assert_eq!(
        actor.reflect_get_index::<i32>(&pair, 1, &cancel).unwrap(),
        9
    );
    assert_eq!(
        actor.reflect_get_index::<i32>(&copy, 1, &cancel).unwrap(),
        -2
    );
    let untouched = actor
        .reflect_get_index::<StringRoot>(&copy, 2, &cancel)
        .unwrap();
    assert_eq!(actor.string(&untouched).unwrap(), "right");
}
