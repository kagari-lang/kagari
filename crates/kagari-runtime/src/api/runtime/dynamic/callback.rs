//! Retained dynamic script functions share the typed callback entry and reentry paths.

use std::fmt;

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::value::StringRoot,
    vm::{
        Argument, ExecutionError, Fault, TypedRoot, Value as Returned,
        conversion::types::{CallContext, reference},
    },
};

use super::{ConversionStage, Prepared, Runtime, ValType, Value, invoke_checked};

fn builtin(ty: &Ty) -> Result<ValType, Fault> {
    let TyKind::Builtin(kind) = ty.kind() else {
        return Err(Fault::InvalidCallable);
    };
    ValType::builtin(*kind).map_err(|_| Fault::InvalidCallable)
}

pub(super) fn supported(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Function { params, result }
        if params.iter().all(|ty| builtin(ty).is_ok()) && builtin(result).is_ok())
}

impl ValType {
    /// Describe a synchronous provider parameter taking and returning built-in values.
    /// Callbacks cannot be nested or returned by a provider.
    pub fn callback(params: &[ValType], result: &ValType) -> Option<Self> {
        let mut types = Vec::new();
        types.try_reserve_exact(params.len()).ok()?;
        for param in params {
            types.push(param.provider_type()?);
        }
        let ty = Ty::new(TyKind::Function {
            params: types,
            result: Box::new(result.provider_type()?),
        });
        ty.within_wire_limits().then_some(Self::Callback(ty))
    }

    pub(crate) fn provider_param(&self) -> Option<Ty> {
        match self {
            Self::Callback(ty) => (supported(ty) && ty.within_wire_limits()).then(|| ty.clone()),
            _ => self.provider_type(),
        }
    }
}

/// Actor-local lease on a script function. Cloning shares the rooted captures.
#[derive(Clone)]
pub struct DynamicCallbackRoot(TypedRoot);

impl fmt::Debug for DynamicCallbackRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicCallbackRoot")
            .field("ty", self.ty())
            .finish_non_exhaustive()
    }
}

impl DynamicCallbackRoot {
    // Execution::finish and NativeCtx::root_argument check the captured graph
    // for scoped capabilities before minting the lease.
    pub(crate) fn new(ty: &Ty, root: TypedRoot) -> Result<Self, Fault> {
        if root.ty() != ty || !matches!(ty.kind(), TyKind::Function { .. }) {
            return Err(Fault::InvalidCallable);
        }
        Ok(Self(root))
    }

    pub(super) fn ty(&self) -> &Ty {
        self.0.ty()
    }

    pub(super) fn checked_root(&self, cx: &impl CallContext) -> Result<&TypedRoot, Fault> {
        cx.root_types(&self.0)?;
        Ok(&self.0)
    }
}

impl Runtime {
    /// Adopt the current publication and invoke a retained callback on its actor.
    /// String results remain rooted, without copying their text.
    pub fn call_dynamic_callback(
        &mut self,
        callback: &Value,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            invoke(vm, callback, args, cancel, |vm, root, args| {
                vm.run_callback(root, args, cancel)
            })
        })
    }
}

pub(crate) fn invoke<C: CallContext>(
    cx: &mut C,
    callback: &Value,
    args: &[Value],
    cancel: &CancellationToken,
    run: impl FnOnce(&mut C, &TypedRoot, &[Argument<'_>]) -> Result<Returned, ExecutionError>,
) -> Result<Value, ExecutionError> {
    let Value::Callback(callback) = callback else {
        return Err(Fault::InvalidHandle.into());
    };
    let root = callback.checked_root(cx)?;
    let TyKind::Function { params, result } = root.ty().kind() else {
        return Err(Fault::InvalidCallable.into());
    };
    let result = builtin(result)?;
    let value = invoke_checked(
        cx,
        params.iter().map(builtin),
        args,
        |cx, arg, index| {
            let direct = match arg {
                Value::Unit => Argument::Unit,
                Value::StringRoot(text) => Argument::Ref(&text.0),
                Value::String(text) => {
                    return cx
                        .convert(cancel, |scope| reference(scope.encode_str(text, 0)?))
                        .map(Prepared::Owned)
                        .map_err(|e| ConversionStage::Input { index }.failure(e));
                }
                scalar => Argument::Scalar(scalar.scalar_bits().ok_or(Fault::InvalidEntry)?),
            };
            Ok(Prepared::Direct(direct))
        },
        |cx, arguments| run(cx, root, arguments),
    )?;
    match (result, value) {
        (ValType::Unit, Returned::Unit) => Ok(Value::Unit),
        (ty, Returned::Scalar(bits)) => Ok(ty.decode_scalar(bits)?),
        (ValType::String, Returned::Ref(root)) => Ok(Value::StringRoot(StringRoot(root))),
        _ => Err(Fault::InvalidEntry.into()),
    }
}
