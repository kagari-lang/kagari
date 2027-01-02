//! Closed descriptor callbacks use the same checked context and bound invoker as Rust closures.

use std::sync::Arc;

use kagari_types::{callable::Signature, scalar::BuiltinType, ty::TyKind};
use smallvec::SmallVec;

use crate::{
    api::{
        runtime::dynamic::{ValType, Value, callback::DynamicCallbackRoot},
        value::StringRoot,
    },
    native::{
        binding::{NativeFault, NativeOutput, NativeValue},
        provider::Callback,
    },
    vm::{Fault, native::NativeCtx},
};

use super::{ArgumentCursor, callback};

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
                    TyKind::Builtin(BuiltinType::Unit) => {
                        cursor.scalar::<()>(&cx)?;
                        Value::Unit
                    }
                    TyKind::Builtin(BuiltinType::String) => {
                        let input = cursor.reference::<StringRoot>(&cx);
                        Value::StringRoot(StringRoot(cx.root_argument(&input)?))
                    }
                    TyKind::Builtin(kind) => ValType::builtin(*kind)
                        .map_err(|_| Fault::InvalidEntry)?
                        .decode_scalar(cursor.scalar_bits(&cx))?,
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
}
