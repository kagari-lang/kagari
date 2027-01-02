use std::{any::TypeId, cell::Cell, slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_derive::HostType;
use kagari_exec::declarations::{host::HostPassingStyle, verify::validate_native_declarations};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::value::{CallbackRoot, HostRoot},
    code::{Bindings, Published},
    native::{
        binding::NativeFault,
        provider::{ActorData, Callback, Context, HostInputs, IntoCallback, Plain, ProviderIndex},
    },
    vm::{
        self, Argument, Fault, RuntimeLimits, Value, Vm,
        native::NativeCtx,
        tests::{assert_idle, core_native, function, interpolation::root_string},
    },
};

use super::{SOURCE, compile, declaration, fixture_declarations, native_import, param, verify};

fn prepare<A>(index: &ProviderIndex, f: impl IntoCallback<Plain, A>) -> Callback {
    f.prepare(index).unwrap()
}

#[derive(HostType)]
struct Counter {
    value: i32,
}

#[test]
fn callback_root_projection_does_not_authorize_policy_free_host_calls() {
    type Hook = CallbackRoot<(HostRoot<Counter>,), HostRoot<Counter>>;

    fn project<A>(index: &ProviderIndex, f: impl IntoCallback<Context, A>) -> Option<Callback> {
        f.prepare(index)
    }

    let mut index = ProviderIndex::default();
    let owner = ModuleIdentity::root("hooks");
    let id = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    let register = |_: &mut NativeCtx<'_, '_>, _: Hook| ();
    assert!(project(&index, register).is_none());
    index.insert_host::<Counter>(&id).unwrap();
    let callback = project(&index, register).unwrap();
    assert_eq!(
        callback.host_policy().unwrap().passing,
        [HostPassingStyle::Owned]
    );
    let signature = callback.signature();
    let host = Ty::host(id);
    let hook = Ty::new(TyKind::Function {
        params: vec![host.clone()],
        result: Box::new(host),
    });
    assert_eq!(signature.params.as_slice(), slice::from_ref(&hook));
    let import = native_import(
        &owner,
        "register",
        signature.params.clone(),
        signature.result.clone(),
    );
    let mut free = declaration(import, vec![param("hook", hook)]);
    let cancel = CancellationToken::default();
    assert!(validate_native_declarations(slice::from_ref(&free), &owner, &cancel).is_err());
    free.function.host_policy = callback.host_policy().cloned();
    validate_native_declarations(&[free], &owner, &cancel).unwrap();
}

#[test]
fn prefixes_do_not_consume_script_positions_or_host_passing_modes() {
    let mut index = ProviderIndex::default();
    let id = DefinitionId::root(ModuleIdentity::root("injection"))
        .unwrap()
        .child(DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    index.insert_host::<Counter>(&id).unwrap();
    for callback in [
        prepare(&index, || 0),
        prepare(&index, |_: &CancellationToken| 0),
        prepare(&index, |ActorData(s): ActorData<&Cell<i32>>| s.get()),
        prepare(&index, |ActorData(s): ActorData<&mut Cell<i32>>| {
            *s.get_mut()
        }),
        prepare(
            &index,
            |_: &CancellationToken, ActorData(s): ActorData<&Cell<i32>>| s.get(),
        ),
        prepare(
            &index,
            |_: &CancellationToken, ActorData(s): ActorData<&mut Cell<i32>>| *s.get_mut(),
        ),
    ] {
        assert!(callback.signature().params.is_empty());
        assert!(callback.host_policy().is_none());
    }

    let callback = prepare(
        &index,
        |_: &CancellationToken,
         ActorData(s): ActorData<&mut Cell<i32>>,
         _: i32,
         _: &str,
         _: &[u8],
         _: &mut [u8],
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         _: i32,
         counter: &mut Counter| {
            counter.value += *s.get_mut();
        },
    );
    let mut params = vec![Ty::builtin(BuiltinType::I32); 16];
    params[1] = Ty::builtin(BuiltinType::String);
    params[2] = Ty::array(Box::new(Ty::builtin(BuiltinType::U8)));
    params[3] = params[2].clone();
    params[15] = Ty::host(id);
    assert_eq!(callback.signature().params, params);
    let mut passing = vec![HostPassingStyle::Owned; 16];
    passing[1] = HostPassingStyle::SharedBorrow;
    passing[15] = HostPassingStyle::UniqueBorrow;
    assert_eq!(callback.host_policy().unwrap().passing, passing);
    let HostInputs::Loans {
        method: false,
        payloads,
    } = callback.host.unwrap().inputs
    else {
        panic!("expected free Host loans");
    };
    assert_eq!(payloads, [(15, TypeId::of::<Counter>())]);
}

#[test]
fn injected_loans_follow_conversion_and_end_on_failure_without_a_host_store() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let [mix, label] = fixture_declarations(&draft.modules[draft.root.index()].identity);
    let index = ProviderIndex::default();
    let update = prepare(
        &index,
        |token: &CancellationToken,
         ActorData(s): ActorData<&mut Cell<i32>>,
         left: i32,
         right: i32| {
            *s.get_mut() += right;
            if left == 0 {
                token.cancel();
            }
            token.check()?;
            Ok::<_, NativeFault>(s.get() + left)
        },
    );
    let read = prepare(
        &index,
        |ActorData(s): ActorData<&Cell<i32>>, n: i32, prefix: String, next: i32, suffix: &str| {
            assert_eq!((n, prefix.as_str(), next, suffix), (1, "room", 2, "!"));
            s.set(s.get() + 1);
            format!("{prefix}{}{suffix}", s.get())
        },
    );
    let mut native = core_native(&cancel);
    native.bind_operation(mix, update.into_operation()).unwrap();
    native.bind_operation(label, read.into_operation()).unwrap();
    let verified = verify(&draft, &cancel);
    let ids = ["run", "text"].map(|name| function(&verified, name).1);
    let linked = Published::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(native)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let [run, text] = ids.map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    assert!(vm.host.is_none());
    let prefix = root_string(&mut vm, "room");
    let label = |vm: &mut Vm| {
        vm.run_named(
            &text,
            &[Argument::Scalar(1), Argument::Ref(&prefix)],
            &cancel,
        )
    };
    vm.conversion_limits.max_string_bytes = 3;
    assert!(matches!(
        label(&mut vm).err().unwrap().fault,
        Fault::ConversionStringLimit
    ));
    vm.conversion_limits.max_string_bytes = 4;
    assert!(matches!(
        label(&mut vm).err().unwrap().fault,
        Fault::Native(NativeFault::Failed("actor has no data"))
    ));
    vm.actor_data = vm::ActorData::new(0_i32);
    let call = |vm: &mut Vm, n, token: &CancellationToken| {
        vm.run_named(&run, &[Argument::Scalar(n)], token)
    };
    assert!(matches!(
        call(&mut vm, 0, &cancel).err().unwrap().fault,
        Fault::Native(NativeFault::Failed("actor data type mismatch"))
    ));
    vm.actor_data = vm::ActorData::new(Cell::new(10_i32));
    assert!(matches!(
        label(&mut vm).err().unwrap().fault,
        Fault::ConversionStringLimit
    ));
    assert_idle(vm.dedicated.as_deref().unwrap());
    let stopped = CancellationToken::default();
    assert!(matches!(
        call(&mut vm, 0, &stopped).err().unwrap().fault,
        Fault::Cancelled
    ));
    assert!(stopped.check().is_err());
    assert_idle(vm.dedicated.as_deref().unwrap());
    assert!(matches!(call(&mut vm, 2, &cancel), Ok(Value::Scalar(21))));
}
