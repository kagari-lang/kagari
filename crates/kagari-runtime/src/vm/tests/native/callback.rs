use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_derive::NativeType;
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[cfg(feature = "gc-stress")]
use crate::vm::tests::{stress_collections, stress_every_poll};
use crate::{
    api::value::NativeRoot,
    code::{Bindings, Published},
    compact::{CallbackRoot, ConversionLimits, ConversionStage, NativeCtx, NativeFault},
    error::RuntimeErrorKind,
    heap::GcError,
    vm::{
        ActorData, Argument, Fault, RuntimeLimits, Value, Vm,
        tests::{assert_idle, core_native, function},
    },
};

use super::{compile_with, context, declaration, native_import, param};

type Handler = CallbackRoot<(i32, String), String>;

#[derive(Clone, Copy, Debug, NativeType)]
struct Counter(i32);

#[derive(Default)]
struct State {
    handler: Option<Handler>,
    visits: Vec<i32>,
}

fn register(cx: &mut NativeCtx<'_, '_>, handler: Handler) -> Result<(), NativeFault> {
    cx.actor_data_mut::<State>()?.handler = Some(handler);
    Ok(())
}

fn visit(cx: &mut NativeCtx<'_, '_>, mode: i32) -> Result<(), NativeFault> {
    cx.actor_data_mut::<State>()?.visits.push(mode);
    if mode == 4 {
        cx.cancel().cancel();
        cx.cancel().check()?;
    } else if mode == 8 {
        return Err(GcError::LimitExceeded.into());
    }
    Ok(())
}

fn invoke(cx: &mut NativeCtx<'_, '_>, mode: i32) -> Result<i32, NativeFault> {
    let handler = cx.actor_data::<State>()?.handler.clone().unwrap();
    let counter = if matches!(mode, 3 | 4) {
        let counter = NativeRoot::<Counter>::new(cx.alloc_payload(Counter(0))?.into_root());
        cx.edit_native(&counter, |value| value.0 += 1)?;
        Some(counter)
    } else {
        None
    };
    let input = if mode == 1 {
        "over the input limit"
    } else {
        "allocated text"
    };
    match cx.call_callback(&handler, (mode, input.to_owned())) {
        Ok(text) => {
            assert_eq!(text, input);
            Ok(1)
        }
        Err(NativeFault::Execution(error)) => {
            if let Some(counter) = counter {
                let blocked = cx.edit_native(&counter, |value| value.0 += 1);
                assert_eq!(cx.read_native(&counter, |value| value.0)?, 1);
                assert!(
                    matches!(blocked, Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&error, &prior))
                );
            }
            if mode == 8 {
                assert!(matches!(
                    error.fault,
                    Fault::Native(NativeFault::Heap(GcError::LimitExceeded))
                ));
            }
            // Even a different provider error or a successful return cannot mask
            // the first terminal failure, including one in a deeper callback.
            for blocked in [
                cx.check_cancel(),
                cx.actor_data::<State>().map(drop),
                cx.call_callback(&handler, (0, String::new())).map(drop),
            ] {
                assert!(
                    matches!(blocked, Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&error, &prior))
                );
            }
            if mode == 5 {
                Err(NativeFault::Failed("replacement"))
            } else {
                Ok(99)
            }
        }
        Err(error) => panic!("unexpected provider failure: {error}"),
    }
}

fn provider(owner: ModuleIdentity) -> ExecutableModule {
    let int = Ty::builtin(BuiltinType::I32);
    let text = Ty::builtin(BuiltinType::String);
    let unit = Ty::builtin(BuiltinType::Unit);
    let handler = Ty::new(TyKind::Function {
        params: vec![int.clone(), text.clone()],
        result: Box::new(text),
    });
    let native_declarations = [
        ("register", "handler", handler, unit.clone()),
        ("invoke", "mode", int.clone(), int.clone()),
        ("visit", "mode", int, unit),
    ]
    .into_iter()
    .map(|(name, arg, ty, result)| {
        declaration(
            native_import(&owner, name, vec![ty.clone()], result),
            vec![param(arg, ty)],
        )
    })
    .collect();
    let counter = TypeDeclaration {
        declaration: DefinitionId::root(owner.clone())
            .unwrap()
            .child(DefinitionKind::NativeType, "Counter", 0)
            .unwrap(),
        definition: TypeDef {
            name: "Counter".into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    ExecutableModule {
        identity: owner,
        native_declarations,
        native_storage: vec![counter],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn callback_root_reentry_keeps_conversion_and_nested_terminal_failures_sticky() {
    let cancel = CancellationToken::default();
    let draft = compile_with(
        "reentrant-callback.kgr",
        include_str!("../../../../tests/fixtures/providers/reentrant-callback.kgr"),
        provider,
        &cancel,
    );
    let mut native = core_native(&cancel);
    let module = provider(draft.modules[draft.root.index()].identity.clone());
    native
        .bind_storage::<Counter>(&module.native_storage[0])
        .unwrap();
    for (item, operation) in module.native_declarations.into_iter().zip([
        context(register),
        context(invoke),
        context(visit),
    ]) {
        native.bind_operation(item, operation).unwrap();
    }
    let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let ids = ["install", "run", "guarded", "recover"].map(|name| function(&verified, name).1);
    let linked = Published::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(native)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let [install, run, guarded, recover] = ids.map(|id| linked.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.actor_data = ActorData::new(State::default());
    vm.conversion_limits = ConversionLimits {
        max_string_bytes: 14,
        ..Default::default()
    };
    vm.run(install, &[Argument::Scalar(256)], &cancel).unwrap();
    #[cfg(feature = "gc-stress")]
    stress_every_poll(&mut vm.heap);
    let limit = RuntimeErrorKind::ResourceLimitExceeded;
    let input = Some(ConversionStage::Input { index: 1 });
    let output = Some(ConversionStage::Output);
    for (mode, kind, stage, visits) in [
        (1, limit.clone(), input, &[][..]),
        (2, limit.clone(), output, &[2]),
        (3, RuntimeErrorKind::StackOverflow, None, &[3]),
        (4, RuntimeErrorKind::Cancelled, None, &[4]),
        (5, limit, output, &[5, 2]),
        (6, RuntimeErrorKind::StackOverflow, None, &[]),
        (7, RuntimeErrorKind::AllocationFailure, input, &[]),
        (8, RuntimeErrorKind::HostCallFailure, None, &[8]),
    ] {
        vm.actor_data.get_mut::<State>().unwrap().visits.clear();
        vm.heap.fail_object_allocation = mode == 7;
        vm.limits.max_stack_bytes = if mode == 3 {
            4096
        } else {
            RuntimeLimits::default().max_stack_bytes
        };
        let token = CancellationToken::default();
        let Err(error) = vm.run(run, &[Argument::Scalar(mode)], &token) else {
            panic!("provider swallowed terminal failure in mode {mode}");
        };
        assert_eq!(error.kind(), kind, "mode {mode}: {error}");
        assert_eq!(error.conversion_stage(), stage, "mode {mode}");
        assert_eq!(token.check().is_err(), mode == 4);
        let seen = &vm.actor_data.get::<State>().unwrap().visits;
        if mode == 6 {
            assert!(!seen.is_empty() && seen.iter().all(|&n| n == 6));
        } else {
            assert_eq!(seen, visits, "mode {mode}");
        }
        let scratch = vm.dedicated.as_deref().unwrap();
        assert_idle(scratch);
        assert_eq!(scratch.reentry_depth, 0);
        assert!(scratch.reentry_failure.is_none());
        assert_eq!(vm.heap.scoped_base(), 0);
        if mode == 3 {
            // Under the same budget a fresh root must be able to grow the other bank.
            assert!(matches!(
                vm.run(recover, &[], &cancel),
                Ok(Value::Scalar(42))
            ));
        }
        vm.limits = RuntimeLimits::default();
        // The suspended caller alone owns the array across argument allocation.
        #[cfg(feature = "gc-stress")]
        let before = stress_collections(&vm.heap);
        assert!(matches!(
            vm.run(guarded, &[], &cancel),
            Ok(Value::Scalar(42))
        ));
        #[cfg(feature = "gc-stress")]
        assert!(stress_collections(&vm.heap) > before);
    }
    vm.actor_data = ActorData::default();
    // SAFETY: the execution is idle and the last retained callback was dropped.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), 0);
}
