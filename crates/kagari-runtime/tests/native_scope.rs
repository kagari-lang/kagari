//! Native temporaries retire under pressure while queued calls retain their String input.
use std::slice;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
};
use kagari_runtime::{
    compact::{
        CompactProviders, DriveStatus, HostPackage, ManagedType, NativeCtx, NativeFault, NativeFn,
        NativeRef, NativeTarget, Program, RuntimeLimits, StringRoot, typed,
    },
    error::RuntimeErrorKind,
    native_data,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::authored_fixture::{compile, function, native_decl};

native_data! { struct Scratch { state: [u64; 96] } }

impl ManagedType for Scratch {
    const TARGET: NativeTarget = NativeTarget::new("example", &["scratch"], "Scratch");
}

struct Reduce;

impl NativeFn for Reduce {
    type Args = (&'static str, u64);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (input, count): (NativeRef<'call, str>, u64),
    ) -> Result<String, NativeFault> {
        let mut result = cx.string(&input)?.to_owned();
        for round in 0..count.max(1) {
            drop(cx.alloc_payload(Scratch { state: [round; 96] })?);
            drop(cx.alloc_payload(Scratch {
                state: [round + 1; 96],
            })?);
            if count == 0 {
                return Err(NativeFault::Failed("deliberate scratch trap"));
            }
            result.push('x');
            if count == 64 && round == 2 {
                cx.cancel().cancel();
                return Ok(result);
            }
        }
        assert_eq!(cx.string(&input)?, "a");
        Ok(result)
    }
}

fn program(cancel: &CancellationToken) -> Program {
    let identity = ModuleIdentity::new("example", ["scratch"]).unwrap();
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let reduce = function(&owner, "reduce");
    let storage = owner
        .child(DefinitionKind::NativeType, "Scratch", 0)
        .unwrap();
    let string = Ty::builtin(BuiltinType::String);
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![native_decl(
            reduce.clone(),
            [
                ("value", string.clone()),
                ("count", Ty::builtin(BuiltinType::U64)),
            ],
            string,
        )],
        native_storage: vec![TypeDeclaration {
            declaration: storage.clone(),
            definition: TypeDef {
                name: "Scratch".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let product = compile(
        "native_scope.kgr",
        include_str!("fixtures/native_scope.kgr"),
        &provider,
        include_str!("fixtures/providers/scratch.kgr"),
        cancel,
    );
    let engine = HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(&provider),
        cancel,
        |package| {
            package.bind_native_storage::<Scratch>(&storage)?;
            package.bind_native(&reduce, typed::<Reduce>())
        },
    )
    .unwrap()
    .0;
    engine.link(product, cancel).unwrap()
}

#[test]
fn native_scratch_retires_on_completion_trap_and_cancellation() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let run = program
        .bind::<(StringRoot, u64), StringRoot>("run")
        .unwrap();
    let queued = program
        .bind_async::<(StringRoot, u64), StringRoot>("run_queued")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        ..RuntimeLimits::default()
    });
    let mut foreign = program.runtime(RuntimeLimits::default());
    let foreign_input = foreign.root_string_with_cancel("a", &cancel).unwrap();
    let Err(error) = actor.call_with_cancel(run, (&foreign_input, 1), &cancel) else {
        panic!("foreign input entered the Native callback");
    };
    assert!(
        error.to_string().contains("root owned by this heap"),
        "{error}"
    );

    let input = actor.root_string_with_cancel("a", &cancel).unwrap();
    let cancelled = actor
        .submit_with_cancel(queued, (&input, 64), &cancel)
        .unwrap();
    let surviving = actor
        .submit_with_cancel(queued, (&input, 1), &cancel)
        .unwrap();
    drop(input);
    cancelled.cancel();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let cancelled = cancelled.outcome().unwrap();
    let Err(error) = cancelled.result() else {
        panic!("cancelled task produced a String");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    let surviving = surviving.outcome().unwrap().result().unwrap();
    assert_eq!(actor.borrow(&surviving).unwrap(), "ax");
    drop(surviving);

    let input = actor.root_string_with_cancel("a", &cancel).unwrap();
    let Err(trapped) = actor.call_with_cancel(run, (&input, 0), &cancel) else {
        panic!("Native trap produced a String");
    };
    assert_eq!(trapped.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(trapped.to_string().contains("deliberate scratch trap"));
    let in_native = CancellationToken::default();
    let result = actor.call_with_cancel(run, (&input, 64), &in_native);
    if EXECUTION_CANCELLATION {
        let Err(error) = result else {
            panic!("enabled execution checks must cancel the Native return");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    } else {
        assert_eq!(actor.borrow(&result.unwrap()).unwrap(), "axxx");
    }
    assert!(in_native.check().is_err());
    assert_eq!(actor.borrow(&input).unwrap(), "a");
    for count in [1, 32, 1] {
        let result = actor
            .call_with_cancel(run, (&input, count), &cancel)
            .unwrap();
        assert_eq!(
            actor.borrow(&result).unwrap(),
            format!("a{}", "x".repeat(count as usize))
        );
    }
}
