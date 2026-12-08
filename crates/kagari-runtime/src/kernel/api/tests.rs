mod host;
mod wake;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::CompactArtifact,
    program::{CompactProgram, SlotType},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    declarations::executable::ExecutableModule,
    exec_types::{PublicItem, named::NamedContract},
    exports::ExportNamespace,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::kernel::{
    code::{
        Bindings, LinkError,
        tests::{add_body, calling_product, emit, i32_constant, wire_draft},
    },
    heap::GcError,
    vm::{Fault, Limits, driver::DriveStatus},
};

use super::{engine::Engine, program::BindError, value::StringRoot};

const BUDGET: &str = include_str!("../../../tests/fixtures/compact-kernel-async-budget.kgr");
const INTERPOLATION: &str =
    include_str!("../../../../kagari-compiler/tests/fixtures/compact-interpolation.kgr");

#[test]
fn frozen_and_shared_actors_use_one_lineage_without_accepting_foreign_handles() {
    let cancel = CancellationToken::default();
    let draft = aliased_entry(-7, false);
    let engine = Engine::new(Bindings::default());
    let program = engine
        .link(stripped(draft.clone(), &cancel), &cancel)
        .unwrap();
    let unrelated = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    drop(engine);

    assert!(matches!(
        program.bind::<(), u32>("status"),
        Err(BindError::Signature)
    ));
    assert!(matches!(
        program.bind::<(), i32>("helper"),
        Err(BindError::Missing)
    ));
    assert!(matches!(
        program.bind::<(), ()>("main"),
        Err(BindError::Missing)
    ));
    assert!(matches!(
        program.bind::<(), i32>("status::"),
        Err(BindError::Missing)
    ));
    let read = program.bind::<(), i32>("status").unwrap();
    let mut frozen = program.runtime(Limits::default());
    let shared = program.into_shared();
    let mut first = shared.runtime(Limits::default());
    let mut sibling = shared.runtime(Limits::default());
    let mut foreign = unrelated.runtime(Limits::default());
    assert_eq!(first.call(read, (), &cancel).unwrap(), -7);
    assert!(
        matches!(foreign.call(read, (), &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        shared.prepare_update(aliased_entry(-11, true), &cancelled),
        Err(LinkError::Cancelled)
    ));
    let draft = |value| wire_draft(aliased_entry(value, true));
    let winner = shared.prepare_update(draft(-19), &cancel).unwrap();
    let stale = shared.prepare_update(draft(-21), &cancel).unwrap();
    shared.publish(winner).unwrap();
    assert!(matches!(shared.publish(stale), Err(Fault::StaleImage)));
    assert_eq!(first.call(read, (), &cancel).unwrap(), -19);
    assert_eq!(sibling.call(read, (), &cancel).unwrap(), -19);
    assert_eq!(frozen.call(read, (), &cancel).unwrap(), -7);
    let latest = shared.bind::<(), i32>("status").unwrap();
    assert_eq!(sibling.call(latest, (), &cancel).unwrap(), 77);
}

#[test]
fn rooted_results_survive_collection_and_cannot_enter_a_sibling_heap() {
    let cancel = CancellationToken::default();
    let draft = compile("compact-interpolation.kgr", INTERPOLATION, &cancel);
    let shared = Engine::default()
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let render = shared
        .bind::<(StringRoot, StringRoot), StringRoot>("render")
        .unwrap();
    let mut first = shared.runtime(Limits::default());
    let mut sibling = shared.runtime(Limits::default());
    let text = "a".repeat(4094) + "🦀";
    let left = first.root_string(&text, &cancel).unwrap();
    assert_eq!(first.string(&left).unwrap(), text);
    let right = first.root_string("κ", &cancel).unwrap();
    let result = first.call(render, (&left, &right), &cancel).unwrap();
    drop((left, right));

    // Host allocation crosses the minimum threshold before copying. The
    // returned String is live through its external lease alone.
    drop(first.root_string(&" ".repeat(512 * 1024), &cancel).unwrap());
    assert_eq!(first.string(&result).unwrap(), format!("«{text}|κ|{text}»"));
    let other = sibling.root_string("sibling", &cancel).unwrap();
    assert!(matches!(
        sibling.string(&result),
        Err(Fault::Heap(GcError::InvalidSlot))
    ));
    assert!(matches!(
        sibling.call(render, (&result, &other), &cancel),
        Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
    ));
    let ok = sibling.call(render, (&other, &other), &cancel).unwrap();
    assert_eq!(sibling.string(&ok).unwrap(), "«sibling|sibling|sibling»");
}

#[test]
fn queued_resume_keeps_its_body_but_ordinary_calls_and_new_submissions_see_reload() {
    let cancel = CancellationToken::default();
    let uri = "compact-kernel-async-budget.kgr";
    let draft = compile(uri, BUDGET, &cancel);

    let program = Engine::default()
        .link(stripped(draft, &cancel), &cancel)
        .unwrap();
    assert!(matches!(
        program.bind::<(i32, i32), i32>("bounded"),
        Err(BindError::Signature)
    ));
    assert!(matches!(
        program.bind_async::<(i32, i32), u32>("bounded"),
        Err(BindError::Signature)
    ));
    let task_entry = program.bind_async::<(i32, i32), i32>("bounded").unwrap();
    let shared = program.into_shared();
    let mut first = shared.runtime(Limits::default());
    let mut sibling = shared.runtime(Limits::default());
    let queued = first.submit(task_entry, (2, 6), &cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(first.drive_bounded(0).unwrap(), DriveStatus::Runnable);

    let next = BUDGET.replace("tail_add(3, subtotal) + 2", "tail_add(3, subtotal) + 20");
    let next = next.replace(
        "subchain(start, limit) + 1000",
        "subchain(start, limit) + 2000",
    );
    let update = shared
        .prepare_update(compile(uri, &next, &cancel), &cancel)
        .unwrap();
    shared.publish(update).unwrap();
    let current_entry = shared.bind_async::<(i32, i32), i32>("bounded").unwrap();
    let new = sibling.submit(task_entry, (2, 6), &cancel).unwrap();
    let cancelled = sibling.submit(current_entry, (2, 6), &cancel).unwrap();
    cancelled.cancel();
    assert_eq!(sibling.drive_bounded(256).unwrap(), DriveStatus::Idle);
    assert_eq!(new.outcome().unwrap().result().unwrap(), 2046);
    assert!(matches!(
        cancelled.outcome().unwrap().result().unwrap_err().fault,
        Fault::Cancelled
    ));
    assert_eq!(first.drive_bounded(256).unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 1046);

    let wide = shared.bind::<(i32,), i32>("wide_caller").unwrap();
    let mut small = shared.runtime(Limits {
        frames: 1,
        ..Limits::default()
    });
    assert!(
        matches!(small.call(wide, (2,), &cancel), Err(error) if matches!(error.fault, Fault::StackOverflow))
    );
    assert_eq!(sibling.call(wide, (2,), &cancel).unwrap(), 38);
}

fn stripped(draft: CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let product = VerifiedCompactProgram::new(wire_draft(draft), cancel).unwrap();
    let bytes = CompactArtifact::from_verified(product, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (product, attachment) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    product
}

fn aliased_entry(value: i32, retarget: bool) -> CompactProgram {
    let mut draft = calling_product(i32_constant(value), retarget);
    let helper = usize::from(!retarget);
    let ty = Ty::builtin(BuiltinType::I32);
    let alternate = add_body(&mut draft, "alternate", ty.clone());
    let body = &mut draft.functions[alternate];
    body.scalars.push(SlotType::Value(ty));
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 77 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let module = &mut draft.modules[0];
    for index in [helper, alternate] {
        let record = &mut module.contract.named_declarations[index];
        record.visibility = Visibility::Public;
        let NamedContract::Function(declaration) = &record.contract else {
            unreachable!();
        };
        module
            .contract
            .public_items
            .push(PublicItem::Function(declaration.clone()));
    }
    let target = if retarget { alternate } else { helper };
    let mut namespace = ExportNamespace::default();
    namespace.functions.insert(
        "status".into(),
        draft.functions[target].identity.declaration.clone(),
    );
    draft
        .exports
        .namespaces
        .insert(module.identity.clone(), namespace);
    draft
}

fn compile(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    compile_fixture(SourceFile::new(uri, source), None, cancel)
}

fn compile_fixture(
    file: SourceFile,
    provider: Option<&ExecutableModule>,
    cancel: &CancellationToken,
) -> CompactProgram {
    let file = Arc::new(file);
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some("future" | "cmp" | "fmt" | "option" | "default" | "ops")
                        )
                    || module.package().as_str() == "kagari-alloc" && module.path_eq(&["string"]))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let evidence = provider.map(|provider| (&provider.identity, provider));
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        evidence.as_slice(),
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    compact_emit::emit(&mir, cancel).unwrap()
}
