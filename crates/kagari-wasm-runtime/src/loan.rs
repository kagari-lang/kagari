//! Synchronous reentry under an exclusive Host reservation.
use super::{
    Actor,
    evidence::{Loan, evidence},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_runtime::compact::{
    CompactProviders, Declared, HostCtx, HostDeclaration, HostFn, HostPackage, HostRoot,
    NativeFault, NativeRef, TypedFunc, UniqueHost,
};
use std::slice;

type Callback = TypedFunc<(i32,), i32>;
pub(super) type Root = HostRoot<Loan, Declared>;
pub(super) type Run = TypedFunc<(Root, i32), i32>;

struct Invoke;

impl HostFn for Invoke {
    const REENTRANT: bool = true;
    type Args = (UniqueHost<Loan, Callback>, i32);
    type Output = i32;

    fn call<'a>(
        ctx: &mut HostCtx<'_, 'a, '_>,
        (loan, n): (NativeRef<'a, UniqueHost<Loan, Callback>>, i32),
    ) -> Result<i32, NativeFault> {
        let callback = ctx.write(&loan, |value| *value)?;
        ctx.reenter(callback, (n,))
    }
}

pub(super) fn link(
    core: CompactProviders,
    product: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<Actor, i32> {
    let module = evidence();
    let (engine, schema) =
        HostPackage::install_with_providers(core, slice::from_ref(&module), cancel, |package| {
            let schema = package.bind_type::<Callback>(&Loan::declaration())?;
            package.bind_host_native::<Invoke>(&module.native_declarations[0].declaration)?;
            Ok(schema)
        })
        .map_err(|_| 41)?;
    let program = engine.link(product, cancel).map_err(|_| 42)?;
    let mut vm = program.runtime(Default::default());
    let registration = vm
        .register_host_as::<Loan, _>(
            &schema,
            program.bind::<(i32,), i32>("nested").map_err(|_| 43)?,
        )
        .map_err(|_| 44)?;
    let root = vm.root_host(&registration).map_err(|_| 45)?;
    Ok(Actor {
        vm,
        run: program.bind("run").map_err(|_| 46)?,
        root,
    })
}
