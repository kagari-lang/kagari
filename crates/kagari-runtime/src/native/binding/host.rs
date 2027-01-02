//! Typed callbacks for Host capabilities on ordinary Native slots.

use std::{
    any::{Any, TypeId},
    marker::PhantomData,
    sync::Arc,
};

use kagari_base::identity::definition::DefinitionId;
use kagari_exec::declarations::{
    NativeDeclaration,
    host::{HostFunctionEffects, HostPassingStyle},
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::{
        runtime::dynamic::{ValType, Value},
        value::{Declared, RegisteredHost},
    },
    host::{HostBindings, HostBorrow, HostHandle},
    native::provider::{Callback, HostInputs},
    scalar::Scalar,
    vm::{
        Fault,
        conversion::types::ValueEncode,
        native::{NativeCtx, host::HostCtx},
    },
};

use super::{
    Adapter, Arguments, BoundThunk, NativeBindings, NativeFault, NativeInvoker, NativeLinkFault,
    NativeOutput, NativeRef, NativeValue, ResultEncoding,
    arguments::ArgumentCursor,
    carrier::{NativeReturn, Output, Parameter, Parameters},
    signature,
};

type ReadMethod<T> = dyn Fn(&T, &[Value]) -> Result<Value, NativeFault> + Send + Sync;
type WriteMethod<T> = dyn Fn(&mut T, &[Value]) -> Result<Value, NativeFault> + Send + Sync;

/// A non-reentrant receiver adapter. Argument conversion precedes the loan;
/// result conversion follows it. Neither callback can retain the receiver.
pub enum DynamicHostMethod<T> {
    Shared(Box<ReadMethod<T>>),
    Unique(Box<WriteMethod<T>>),
}

impl<T: Any + Send> DynamicHostMethod<T> {
    /// Prepare an exact method descriptor for the SDK's module installer.
    pub fn callback(
        self,
        id: DefinitionId,
        params: &[ValType],
        result: ValType,
    ) -> Option<Callback> {
        if params.len() > 16 {
            return None;
        }
        let mut types = vec![Ty::host(id)];
        for param in params {
            types.push(param.provider_type()?);
        }
        let signature = Signature {
            params: types,
            result: result.provider_type()?,
        };
        let mut passing = vec![HostPassingStyle::Owned; signature.params.len()];
        passing[0] = match self {
            Self::Shared(_) => HostPassingStyle::SharedBorrow,
            Self::Unique(_) => HostPassingStyle::UniqueBorrow,
        };
        let inputs = HostInputs::Loans {
            method: true,
            payloads: vec![(0, TypeId::of::<T>())],
        };
        let params = params.to_vec();
        let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
            let mut cursor = ArgumentCursor::new(bases);
            let index = cursor.next_reference();
            let mut args = Vec::new();
            args.try_reserve_exact(params.len())
                .map_err(|_| Fault::AllocationFailure)?;
            for ty in &params {
                args.push(match ty {
                    ValType::Unit => {
                        cursor.scalar::<()>(&cx)?;
                        Value::Unit
                    }
                    ValType::String => {
                        let input = cursor.reference(&cx);
                        Value::String(cx.decode_value(&input)?)
                    }
                    _ => ty.decode_scalar(cursor.scalar_bits(&cx))?,
                });
            }
            let (receiver, _) = cx.host_receiver(index)?;
            let output = match &self {
                Self::Shared(call) => receiver.read::<T, _>(|value| call(value, &args)),
                Self::Unique(call) => receiver.write::<T, _>(|value| call(value, &args)),
            }
            .map_err(Fault::from)??;
            if output.ty() != result {
                return Err(NativeFault::Failed("Host method result type mismatch"));
            }
            Ok(NativeOutput::Value(match output {
                Value::String(text) => NativeValue::Managed(cx.dynamic_string_new(&text)?.0),
                value => NativeValue::Scalar(
                    value
                        .scalar_bits()
                        .ok_or(NativeFault::Failed("expected owned Host method result"))?,
                ),
            }))
        });
        Some(Callback::host(
            signature,
            passing,
            inputs,
            Default::default(),
            thunk,
        ))
    }
}

/// The exact script declaration, independent of the Rust payload type.
pub trait HostDeclaration: 'static {
    fn declaration() -> DefinitionId;
}

/// Parameter marker for a live opaque handle, durable or scoped.
pub struct Host<T>(PhantomData<T>);

/// Parameter marker for a shared loan of payload `P` under declaration `T`.
pub struct SharedHost<T, P>(PhantomData<(T, P)>);

/// Parameter marker for an exclusive loan of payload `P` under declaration `T`.
pub struct UniqueHost<T, P>(PhantomData<(T, P)>);

/// A candidate Host return. It must not retain an active loan.
pub struct HostOutput<T>(HostHandle, PhantomData<T>);

impl<T: HostDeclaration> HostOutput<T> {
    /// Return an issued durable capability. The active actor validates identity,
    /// generation and retention before publishing a script proxy.
    pub fn registered(value: &RegisteredHost<T, Declared>) -> Self {
        Self::from_handle(value.handle())
    }

    pub(crate) fn from_handle(handle: HostHandle) -> Self {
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

/// A checked scalar, durable Host capability, or tuple of checked results.
#[allow(
    private_bounds,
    reason = "Host callback result encoding is runtime-owned"
)]
pub trait HostReturn: Output {}

impl<T: Scalar> HostReturn for T {}

impl<T: HostDeclaration> HostReturn for HostOutput<T> {}

macro_rules! tuple_result {
    ($($item:ident : $value:ident),+) => {
        impl<$($item: HostReturn),+> Output for ($($item,)+) {
            const BOXED_OPTION: bool = false;

            fn ty() -> Ty {
                Ty::tuple(vec![$($item::ty()),+])
            }

            fn encode(self) -> NativeOutput {
                let ($($value,)+) = self;
                NativeOutput::HostTuple(Box::new([$($value.encode()),+]))
            }
        }

        impl<$($item: HostReturn),+> HostReturn for ($($item,)+) {}

        // Only scalars and nested scalar tuples implement both sealed codecs.
        // The record encoder checks each field and roots children across allocation.
        impl<$($item: HostReturn + ValueEncode),+> NativeReturn for ($($item,)+) {
            fn into_native_output(
                self,
                cx: &mut NativeCtx<'_, '_>,
            ) -> Result<NativeOutput, NativeFault> {
                Ok(Output::encode(cx.encode_value(self)?))
            }
        }
    };
}

tuple_result!(A: a);
tuple_result!(A: a, B: b);
tuple_result!(A: a, B: b, C: c);
tuple_result!(A: a, B: b, C: c, D: d);

/// A synchronous Native callback. Payload access is scoped to `read` or `write`.
#[allow(private_bounds, reason = "Host callback carriers are runtime-owned")]
pub trait HostFn {
    type Args: Parameters;
    type Output: HostReturn;

    /// A checked reentrant callback can run an exported script entry of the
    /// active program. Its authored contract must admit the entry's effects.
    const REENTRANT: bool = false;

    #[allow(
        private_interfaces,
        reason = "the private carrier projects a public argument type"
    )]
    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

pub(crate) enum HostPassing {
    Owned,
    Shared(TypeId),
    Unique(TypeId),
}

impl HostPassing {
    pub(crate) fn style(&self) -> HostPassingStyle {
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

pub(crate) struct HostPlan {
    pub(crate) refs: Box<[(Ty, Option<HostBorrow>)]>,
    pub(crate) loans: usize,
    pub(crate) result: HostReturnPlan,
    pub(crate) reentrant: bool,
}

pub(crate) enum HostReturnPlan {
    Scalar,
    Handle(Ty),
    Tuple(Box<[HostReturnPlan]>),
}

impl HostReturnPlan {
    fn exact(ty: &Ty) -> Self {
        match ty.kind() {
            TyKind::Host(_) => Self::Handle(ty.clone()),
            TyKind::Tuple(fields) => Self::Tuple(fields.iter().map(Self::exact).collect()),
            TyKind::Builtin(_) => Self::Scalar,
            _ => unreachable!("Host call admission checked the result shape"),
        }
    }
}

type HostThunk = fn(NativeCtx<'_, '_>, [usize; 2], &HostPlan) -> Result<NativeOutput, NativeFault>;

#[derive(Clone)]
pub(crate) enum HostAdapter {
    Handles {
        thunk: HostThunk,
        plan: Arc<HostPlan>,
    },
    /// Inferred closures never expose the reentrant Host context.
    Bound(Arc<BoundThunk>),
}

impl HostAdapter {
    pub(crate) fn invoke(
        &self,
        cx: NativeCtx<'_, '_>,
        next: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        match self {
            Self::Handles { thunk, plan } => thunk(cx, next, plan),
            Self::Bound(thunk) => thunk(cx, next),
        }
    }
}

// Only the installation can authorize a loan or an allocating tuple result.
fn host_handle_call(native: &NativeDeclaration) -> bool {
    let function = &native.function;
    let signature = &function.signature;
    let Some(policy) = &function.host_policy else {
        return false;
    };
    let mut has_host = false;
    signature.generic_params.is_empty()
        && signature.bounds.is_empty()
        && function.method_policy.receiver_access.is_none()
        && native.callable_requirements.is_empty()
        && native.concrete_result.is_none()
        && policy.passing.len() == signature.params.len()
        && policy
            .passing
            .iter()
            .zip(&signature.params)
            .all(|(style, param)| match style {
                HostPassingStyle::Owned => true,
                HostPassingStyle::SharedBorrow => matches!(param.ty.kind(), TyKind::Host(_)),
                HostPassingStyle::UniqueBorrow => {
                    matches!(param.ty.kind(), TyKind::Host(_))
                        && policy.effects.may_mutate_host_state
                }
            })
        && matches!(
            policy.effects,
            HostFunctionEffects {
                may_read_immutable_configuration: false,
                may_suspend: false,
                ..
            }
        )
        && signature
            .params
            .iter()
            .all(|param| host_carrier(&param.ty, false, &mut has_host))
        && host_carrier(
            &signature.return_type,
            policy.effects.may_allocate,
            &mut has_host,
        )
        && has_host
}

fn host_carrier(ty: &Ty, tuples: bool, has_host: &mut bool) -> bool {
    match ty.kind() {
        TyKind::Host(_) => {
            *has_host = true;
            true
        }
        TyKind::Builtin(kind) => !matches!(kind, BuiltinType::Never | BuiltinType::String),
        TyKind::Tuple(fields) if tuples => fields
            .iter()
            .all(|field| host_carrier(field, tuples, has_host)),
        _ => false,
    }
}

impl NativeBindings {
    pub(crate) fn bind_host<N: HostFn>(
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
        if N::REENTRANT
            && !(policy.effects.may_allocate
                && policy.effects.may_trap
                && policy.effects.may_call_host_services
                && policy.effects.may_mutate_host_state)
        {
            return Err(NativeLinkFault::Mismatch);
        }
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
                    .check_payload(&id.declaration, payload)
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
            result: HostReturnPlan::exact(&typed.result),
            reentrant: N::REENTRANT,
        });
        self.insert(
            authorized,
            Adapter::Exact {
                callbacks: Box::default(),
                signature: typed,
                receiver_access: None,
                invoker: NativeInvoker::HostHandles(HostAdapter::Handles {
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
    let args = <N::Args as Parameters>::decode(&mut Arguments::new(&cx, next))?;
    cx.with_host_call(next[0], plan, |context| {
        N::call(context, args).map(Output::encode)
    })
}
