//! Typed callbacks for Host capabilities on ordinary Native slots.

use std::{
    any::{Any, TypeId},
    marker::PhantomData,
    sync::Arc,
};

use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::compact::verify::host_handle_call;
use kagari_exec::declarations::{NativeDeclaration, host::HostPassingStyle};
use kagari_types::ty::{Ty, TyKind};

use crate::kernel::{
    host::{HostBindings, HostBorrow, HostHandle},
    scalar::Scalar,
    vm::native::{NativeCtx, host::HostCtx},
};

use super::{
    Adapter, Arguments, NativeBindings, NativeFault, NativeInvoker, NativeLinkFault, NativeOutput,
    NativeRef, ResultEncoding,
    carrier::{Output, Parameter, Parameters},
    signature,
};

/// The exact script declaration, independent of the Rust payload type.
pub(in crate::kernel) trait HostDeclaration: 'static {
    fn declaration() -> DefinitionId;
}

/// Parameter marker for a live opaque handle, durable or scoped.
pub(in crate::kernel) struct Host<T>(PhantomData<T>);

pub(in crate::kernel) struct SharedHost<T, P>(PhantomData<(T, P)>);

pub(in crate::kernel) struct UniqueHost<T, P>(PhantomData<(T, P)>);

/// A candidate Host return. It must not retain an active loan.
pub(in crate::kernel) struct HostOutput<T>(HostHandle, PhantomData<T>);

impl<T: HostDeclaration> HostOutput<T> {
    /// Return an already issued capability, not a new registration or payload.
    pub(in crate::kernel) fn registered(handle: HostHandle) -> Self {
        Self(handle, PhantomData)
    }
}

impl<T: HostDeclaration> Parameter for Host<T> {
    type Decoded<'call> = NativeRef<'call, Self>;

    fn ty() -> Ty {
        Ty::host(T::declaration())
    }

    fn decode<'call>(
        args: &mut Arguments<'_, 'call, '_>,
    ) -> Result<Self::Decoded<'call>, NativeFault> {
        Ok(args.reference())
    }
}

macro_rules! loan_parameter {
    ($carrier:ident, $passing:ident) => {
        impl<T: HostDeclaration, P: Any + Send> Parameter for $carrier<T, P> {
            type Decoded<'call> = NativeRef<'call, Self>;

            fn ty() -> Ty {
                Ty::host(T::declaration())
            }

            fn decode<'call>(
                args: &mut Arguments<'_, 'call, '_>,
            ) -> Result<Self::Decoded<'call>, NativeFault> {
                Ok(args.reference())
            }

            fn host_passing() -> HostPassing {
                HostPassing::$passing(TypeId::of::<P>())
            }
        }
    };
}

loan_parameter!(SharedHost, Shared);
loan_parameter!(UniqueHost, Unique);

impl<T: HostDeclaration> Output for HostOutput<T> {
    const BOXED_OPTION: bool = false;

    fn ty() -> Ty {
        Ty::host(T::declaration())
    }

    fn encode(self) -> NativeOutput {
        NativeOutput::Host(self.0)
    }
}

/// A Host callback can return only a scalar or a direct capability.
pub(in crate::kernel) trait HostReturn: Output {}

impl<T: Scalar> HostReturn for T {}

impl<T: HostDeclaration> HostReturn for HostOutput<T> {}

/// A synchronous Native callback with no runtime reentry or escaping payload loans.
pub(in crate::kernel) trait HostFn {
    type Args: Parameters;
    type Output: HostReturn;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

pub(in crate::kernel) enum HostPassing {
    Owned,
    Shared(TypeId),
    Unique(TypeId),
}

impl HostPassing {
    fn style(&self) -> HostPassingStyle {
        match self {
            Self::Owned => HostPassingStyle::Owned,
            Self::Shared(_) => HostPassingStyle::SharedBorrow,
            Self::Unique(_) => HostPassingStyle::UniqueBorrow,
        }
    }

    fn loan(self) -> Option<(HostBorrow, TypeId)> {
        match self {
            Self::Owned => None,
            Self::Shared(payload) => Some((HostBorrow::Shared, payload)),
            Self::Unique(payload) => Some((HostBorrow::Unique, payload)),
        }
    }
}

pub(in crate::kernel) struct HostPlan {
    pub(in crate::kernel) refs: Box<[(Ty, Option<HostBorrow>)]>,
    pub(in crate::kernel) loans: usize,
    pub(in crate::kernel) result: Ty,
}

type HostThunk = fn(NativeCtx<'_, '_>, [usize; 2], &HostPlan) -> Result<NativeOutput, NativeFault>;

#[derive(Clone)]
pub(in crate::kernel) struct HostAdapter {
    thunk: HostThunk,
    plan: Arc<HostPlan>,
}

impl HostAdapter {
    pub(super) fn invoke(
        &self,
        cx: NativeCtx<'_, '_>,
        next: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        (self.thunk)(cx, next, &self.plan)
    }
}

impl NativeBindings {
    pub(in crate::kernel) fn bind_host<N: HostFn>(
        &mut self,
        authorized: NativeDeclaration,
        bindings: Option<&HostBindings>,
    ) -> Result<(), NativeLinkFault> {
        if !host_handle_call(&authorized) {
            return Err(NativeLinkFault::Unsupported);
        }
        let typed = signature::<N::Args, N::Output>();
        let passing = <N::Args as Parameters>::host_passing();
        let declared = &authorized.function.signature;
        let policy = authorized
            .function
            .host_policy
            .as_ref()
            .expect("checked Host call policy");
        if !declared
            .params
            .iter()
            .map(|param| &param.ty)
            .eq(&typed.params)
            || declared.return_type != typed.result
            || !passing
                .iter()
                .map(HostPassing::style)
                .eq(policy.passing.iter().copied())
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let mut refs = Vec::new();
        let mut loans = 0;
        for (ty, passing) in typed.params.iter().zip(passing) {
            let TyKind::Host(id) = ty.kind() else {
                continue;
            };
            let borrow = if let Some((kind, payload)) = passing.loan() {
                bindings
                    .ok_or(NativeLinkFault::Missing)?
                    .check_payload(id, payload)
                    .map_err(|_| NativeLinkFault::Mismatch)?;
                loans += 1;
                Some(kind)
            } else {
                None
            };
            refs.push((ty.clone(), borrow));
        }
        let plan = Arc::new(HostPlan {
            refs: refs.into_boxed_slice(),
            loans,
            result: typed.result.clone(),
        });
        self.insert(
            authorized,
            Adapter::Exact {
                signature: typed,
                receiver_access: None,
                invoker: NativeInvoker::HostHandles(HostAdapter {
                    thunk: invoke::<N>,
                    plan,
                }),
                encoding: ResultEncoding::Direct,
                storage: Box::default(),
            },
        )
    }
}

fn invoke<N: HostFn>(
    cx: NativeCtx<'_, '_>,
    next: [usize; 2],
    plan: &HostPlan,
) -> Result<NativeOutput, NativeFault> {
    let args = <N::Args as Parameters>::decode(&mut Arguments { cx: &cx, next })?;
    cx.with_host_call(next[0], plan, |context| {
        N::call(context, args).map(Output::encode)
    })
}
