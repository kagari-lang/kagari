//! Closed descriptor callbacks use the same checked context and bound invoker as Rust closures.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::TyKind};
use smallvec::SmallVec;

use crate::{
    api::{
        runtime::{
            completion::DynamicCompletion,
            dynamic::{ValType, Value, callback::DynamicCallbackRoot},
        },
        value::{StringRoot, future_type},
    },
    native::{
        binding::{NativeFault, NativeOutput, NativeValue},
        provider::Callback,
    },
    task::ProducerOwner,
    vm::{Fault, native::NativeCtx},
};

use super::{ArgumentCursor, Owned, asynchronous::snapshot, callback};

fn scalar(
    kind: BuiltinType,
    cx: &NativeCtx<'_, '_>,
    cursor: &mut ArgumentCursor,
) -> Result<Value, NativeFault> {
    if kind == BuiltinType::Unit {
        cursor.scalar::<()>(cx)?;
        return Ok(Value::Unit);
    }
    Ok(ValType::builtin(kind)
        .map_err(|_| Fault::InvalidEntry)?
        .decode_scalar(cursor.scalar_bits(cx))?)
}

impl Callback {
    /// Bind a synchronous provider over built-in values and direct script callback parameters.
    pub fn dynamic(
        params: &[ValType],
        result: ValType,
        invoke: impl Fn(&mut NativeCtx<'_, '_>, &[Value]) -> Result<Value, NativeFault>
        + Send
        + Sync
        + 'static,
    ) -> Option<Self> {
        let signature = Signature {
            params: params
                .iter()
                .map(ValType::provider_param)
                .collect::<Option<_>>()?,
            result: result.provider_type()?,
        };
        let thunk = Arc::new(move |mut cx: NativeCtx<'_, '_>, bases| {
            let signature = cx.signature();
            let mut cursor = ArgumentCursor::new(bases);
            let mut args = SmallVec::<[Value; 4]>::new();
            args.try_reserve_exact(signature.params.len())
                .map_err(|_| Fault::AllocationFailure)?;
            for ty in &signature.params {
                args.push(match ty.kind() {
                    TyKind::Function { .. } => {
                        let input = cursor.reference::<DynamicCallbackRoot>(&cx);
                        Value::Callback(DynamicCallbackRoot::new(ty, cx.root_argument(&input)?)?)
                    }
                    TyKind::Builtin(BuiltinType::String) => {
                        let input = cursor.reference::<StringRoot>(&cx);
                        Value::StringRoot(StringRoot(cx.root_argument(&input)?))
                    }
                    TyKind::Builtin(kind) => scalar(*kind, &cx, &mut cursor)?,
                    _ => return Err(Fault::InvalidEntry.into()),
                });
            }
            let output = invoke(&mut cx, &args)?;
            if output.ty().provider_type().as_ref() != Some(&signature.result) {
                return Err(NativeFault::Failed("dynamic provider result type mismatch"));
            }
            let value = match output {
                Value::StringRoot(root) => NativeValue::Managed(root.0),
                Value::String(text) => NativeValue::Managed(cx.dynamic_string_new(&text)?.0),
                scalar => NativeValue::Scalar(scalar.scalar_bits().ok_or(Fault::InvalidEntry)?),
            };
            Ok(NativeOutput::Value(value))
        });
        Some(callback(signature, None, Default::default(), thunk))
    }

    /// Bind a cold provider whose inputs and result must be detached built-ins.
    pub fn dynamic_pending(
        params: &[ValType],
        result: ValType,
        start: impl Fn(Vec<Value>, CancellationToken, DynamicCompletion) + Send + Sync + 'static,
    ) -> Option<Self> {
        let result = result.provider_type()?;
        let signature = Signature {
            params: params
                .iter()
                .map(ValType::provider_type)
                .collect::<Option<_>>()?,
            result: future_type(result.clone()),
        };
        let start = Arc::new(start);
        let thunk = Arc::new(move |mut cx: NativeCtx<'_, '_>, bases| {
            let mut cursor = ArgumentCursor::new(bases);
            let mut args = Vec::new();
            let params = &cx.signature().params;
            args.try_reserve_exact(params.len())
                .map_err(|_| Fault::AllocationFailure)?;
            for ty in params {
                args.push(match ty.kind() {
                    TyKind::Builtin(BuiltinType::String) => {
                        Value::String(snapshot::<String, Owned>(&mut cx, &mut cursor)?)
                    }
                    TyKind::Builtin(kind) => scalar(*kind, &cx, &mut cursor)?,
                    _ => return Err(Fault::InvalidEntry.into()),
                });
            }
            let start = start.clone();
            // Dynamic producers cannot attach peer string waiters, so last-wait
            // retirement must cancel them just like an exclusive worker.
            let root = cx.cold_future(
                ProducerOwner::Worker,
                result.clone(),
                None,
                move |done, token| {
                    start(args, token, DynamicCompletion(done));
                    Ok(())
                },
            )?;
            Ok(NativeOutput::Value(NativeValue::Ref(root)))
        });
        Some(callback(signature, None, Default::default(), thunk))
    }
}
