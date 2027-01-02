use std::{collections::HashSet, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Function, Part, Patch},
    program::contract::{BodyRole, Export, ExportTarget},
    word::{Opcode, Operands, ResultSlot},
};

use super::{compile_as, compile_draft};
use crate::{
    code::{
        Published,
        patch::Binary,
        tests::{calling_product, emit, i32_constant, source_free_product},
    },
    vm::{Argument, Fault, Location, RuntimeLimits, Value, Vm, publication::SharedProgram},
};
use kagari_exec::{exports::path::PublicPathError, ids::FunctionRef};
use kagari_types::visibility::Visibility;

#[test]
fn a_source_free_patch_links_only_the_supplied_caller_and_uses_the_installed_slot() {
    let cancel = CancellationToken::default();
    let input = source_free_product(calling_product(i32_constant(42), false), &cancel);
    let mut caller = input.program().functions[1].clone();
    let callee = caller.identity.clone();
    let module = callee.module().clone();
    let helper = caller.clone();
    let staged = Published::link(input, &cancel).unwrap();
    let shared = Arc::new(SharedProgram::new(staged.clone()));
    let mut early = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut late = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut renamed = calling_product(i32_constant(0), true);
    caller.identity = renamed.functions.remove(1).identity;
    caller.words.clear();
    caller.debug = Default::default();
    emit(
        &mut caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            target: 0,
            result: ResultSlot::Scalar(0),
        },
    );
    emit(&mut caller, Opcode::ReturnScalar, Operands::A { a: 0 });
    caller.access = Visibility::Public;
    let mut part = Part::new(module.clone());
    part.module.exports.push(Export {
        name: "extra".into(),
        target: ExportTarget::Function(FunctionRef::new(1)),
    });
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Reference(callee.clone()), Function::Add(caller)],
        ..Patch::default()
    };
    let owners = HashSet::from([module.clone()]);
    let prepare = |base: &Published, patch: &Patch| {
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        Binary {
            base,
            owners: &owners,
        }
        .prepare(&bytes, &cancel)
        .unwrap()
    };
    let first = prepare(&staged, &patch);
    let sibling = prepare(&staged, &patch);
    assert!(first.changes.is_none() && sibling.changes.is_none());
    assert!(!first.next.revision.compiled.dispatch_enabled());
    let stale = sibling.next.bind_export("extra").unwrap();
    let added_id = |draft: &Published| {
        let entry = draft.bind_export("extra").unwrap();
        let slot = draft.revision.resolve_named(&entry).unwrap();
        draft.revision.code.ordinary(slot).unwrap().id()
    };
    assert_eq!(first.next.revision.epoch(), sibling.next.revision.epoch());
    assert_eq!(added_id(&first.next).local, added_id(&sibling.next).local);
    assert_ne!(added_id(&first.next), added_id(&sibling.next));
    assert!(matches!(
        shared.bind_export("extra"),
        Err(PublicPathError::NotFound)
    ));
    assert!(Arc::ptr_eq(&shared.snapshot(), &staged.revision));
    let original = staged.function_ref(&callee).unwrap();
    assert_eq!(
        first.next.revision.code.ordinary(original).unwrap().id(),
        staged.revision.code.ordinary(original).unwrap().id()
    );
    let old = Arc::downgrade(
        staged
            .revision
            .code
            .select(staged.revision.body_index(original).unwrap()),
    );
    assert!(std::ptr::eq(
        first.next.revision.function(original).unwrap(),
        staged.revision.function(original).unwrap()
    ));
    shared.publish_checked(first, &cancel).unwrap();
    assert!(matches!(
        shared.publish_checked(sibling, &cancel),
        Err(Fault::StaleImage)
    ));
    let entry = shared.bind_export("extra").unwrap().0;
    assert!(
        matches!(early.run_named(&stale,&[],&cancel),Err(error) if matches!(error.fault,Fault::InvalidHandle))
    );
    assert!(matches!(
        early.run_named(&entry, &[], &cancel),
        Ok(Value::Scalar(42))
    ));
    let base = shared.committed();
    let mut part = Part::new(module);
    part.module.constants.push(i32_constant(73));
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Replace(helper)],
        ..Patch::default()
    };
    let second = prepare(&base, &patch);
    let added = base.revision.resolve_named(&entry).unwrap();
    let location = Location::entry(
        second
            .next
            .revision
            .code
            .resolved(second.next.revision.body_index(added).unwrap()),
    );
    assert_eq!(
        (location.image_id(), location.epoch(), location.body_index()),
        (base.revision.image_id(), 1, 0)
    );
    assert_eq!(location.function().declaration.name(), Some("extra"));
    assert!(std::ptr::eq(
        base.revision.function(added).unwrap(),
        second.next.revision.function(added).unwrap()
    ));
    shared.publish_checked(second, &cancel).unwrap();
    drop((staged, base));
    assert_eq!(late.view.revision.epoch(), 0);
    assert!(matches!(
        late.run_named(&entry, &[], &cancel),
        Ok(Value::Scalar(73))
    ));
    assert_eq!(late.view.revision.epoch(), 2);
    assert!(old.upgrade().is_some());
    assert!(matches!(
        early.run_named(&entry, &[], &cancel),
        Ok(Value::Scalar(73))
    ));
    assert!(old.upgrade().is_none());
}

#[test]
fn name_layout_and_cold_recipe_become_visible_together() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-static-reload.kgr");
    let uri = "compact-kernel-static-reload.kgr";
    let cancel = CancellationToken::default();
    let (initial, _) = SOURCE.split_once("// Introduced in B.").unwrap();
    let program = compile_as(uri, initial);
    let module = program.program().modules[0].identity.clone();
    let owners = HashSet::from([module.clone()]);
    let staged = Published::link(program, &cancel).unwrap();
    let shared = Arc::new(SharedProgram::new(staged.clone()));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());

    let mut draft = compile_draft(uri, SOURCE, &cancel);
    let mut part = Part::new(module.clone());
    assert_eq!(draft.modules.len(), 1);
    part.module = draft.modules.remove(0);
    part.module.exports.retain(|export| export.name != "seed");
    let change = Patch {
        modules: vec![part],
        functions: draft
            .functions
            .into_iter()
            .map(|body| {
                if body.identity.declaration.name() == Some("seed") {
                    Function::Reference(body.identity)
                } else {
                    Function::Add(body)
                }
            })
            .collect(),
        recipes: draft.reload.unwrap().recipes,
        source_manifest: draft.source_manifest,
        ..Patch::default()
    };
    let bytes = change
        .encode(staged.directory().unwrap().predecessor(), &cancel)
        .unwrap();
    let prepare = || {
        Binary {
            base: &staged,
            owners: &owners,
        }
        .prepare(&bytes, &cancel)
        .unwrap()
    };
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        shared.publish_checked(prepare(), &cancelled),
        Err(Fault::Cancelled)
    ));
    assert_eq!(shared.snapshot().static_count(), 0);
    assert!(matches!(
        shared.bind_export("read_count"),
        Err(PublicPathError::NotFound)
    ));
    assert_eq!(actor.statics.len(), 0);
    shared.publish_checked(prepare(), &cancel).unwrap();
    let (read, first) = shared.bind_export("read_count").unwrap();
    assert_eq!(first.static_count(), 1);
    let mut seed = compile_draft(uri, &initial.replace("    10", "    30"), &cancel);
    let mut part = Part::new(module);
    part.module.constants = seed.modules.remove(0).constants;
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Replace(seed.functions.remove(0))],
        source_manifest: seed.source_manifest,
        ..Patch::default()
    };
    let current = shared.committed();
    let bytes = patch
        .encode(current.directory().unwrap().predecessor(), &cancel)
        .unwrap();
    let next = Binary {
        base: &current,
        owners: &owners,
    }
    .prepare(&bytes, &cancel)
    .unwrap();
    assert!(std::ptr::eq(
        first.static_recipe(0),
        next.next.revision.static_recipe(0)
    ));
    shared.publish_checked(next, &cancel).unwrap();
    assert_eq!(actor.statics.len(), 0);
    assert!(matches!(
        actor.run_named(&read, &[], &cancel),
        Ok(Value::Scalar(31))
    ));
    assert_eq!(actor.statics.len(), 1);
    assert!(!actor.heap.static_root(0).is_null());
}

#[test]
fn unchanged_factory_selects_the_adopted_epoch_and_keeps_local_children() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-aot-v1.kgr");
    let uri = "compact-kernel-aot-v1.kgr";
    let cancel = CancellationToken::default();
    let source = SOURCE.replace("|| 11", "|| 10 + other()");
    let initial = compile_as(uri, &source);
    let module = initial.program().modules[0].identity.clone();
    let owners = HashSet::from([module.clone()]);
    let staged = Published::link(initial, &cancel).unwrap();
    let make = staged.bind_export("make").unwrap();
    let invoke = staged.bind_export("invoke").unwrap();
    let shared = Arc::new(SharedProgram::new(staged));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let change = |source: &str, factory: bool| {
        let mut draft = compile_draft(uri, source, &cancel);
        let mut part = Part::new(module.clone());
        part.module.constants = draft.modules.remove(0).constants;
        let functions = draft
            .functions
            .into_iter()
            .filter_map(|body| {
                let name = body.identity.declaration.name();
                if name == Some("other") || (factory && name == Some("make")) {
                    Some(Function::Replace(body))
                } else if !factory {
                    None
                } else if body.role == BodyRole::Captured {
                    Some(Function::Add(body))
                } else {
                    Some(Function::Reference(body.identity))
                }
            })
            .collect();
        let patch = Patch {
            modules: vec![part],
            functions,
            source_manifest: draft.source_manifest,
            ..Patch::default()
        };
        let base = shared.committed();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let next = Binary {
            base: &base,
            owners: &owners,
        }
        .prepare(&bytes, &cancel)
        .unwrap();
        shared.publish_checked(next, &cancel).unwrap();
    };
    change(&source.replace("    7", "    1"), false);
    let Value::Ref(old) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected closure")
    };
    let slot = vm.heap.root_slot(old.root()).unwrap();
    let first = Arc::downgrade(&vm.view.revision);
    let selected_id = vm.view.revision.image_id();
    // SAFETY: the callback is a live callable rooted by old in this actor.
    let child = unsafe { vm.heap.generated_target(slot, vm.view.revision.image_id()) }
        .unwrap()
        .body
        .local();
    assert_eq!(vm.view.revision.epoch(), 1);
    let factory = vm
        .view
        .revision
        .body_index(vm.view.revision.resolve_named(&make).unwrap())
        .unwrap();
    let unit = vm.view.revision.code.select(factory);
    assert_eq!(
        vm.view
            .revision
            .code
            .resolved(factory)
            .function()
            .symbols
            .image
            .epoch,
        0
    );
    let retired = Arc::downgrade(unit.select(child));
    change(
        &SOURCE.replace("    7", "    32").replace("|| 11", "|| 100"),
        true,
    );
    let Value::Ref(new) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected new closure")
    };
    assert!(first.upgrade().is_none());
    // SAFETY: old still roots the closure during and after collection.
    unsafe {
        vm.heap.collect(&[slot]).unwrap();
        assert_eq!(
            vm.heap
                .generated_target(slot, selected_id)
                .unwrap()
                .descriptors
                .epoch(),
            1
        );
    }
    for (root, result) in [(&old, 42), (&new, 100)] {
        assert!(
            matches!(vm.run_named(&invoke,&[Argument::Ref(root)],&cancel),Ok(Value::Scalar(n)) if n==result)
        );
    }
    assert!(retired.upgrade().is_some());
    drop(old);
    // SAFETY: no script is active and the new closure remains rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(retired.upgrade().is_none());
}
