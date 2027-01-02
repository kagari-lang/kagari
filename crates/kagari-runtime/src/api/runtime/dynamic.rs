//! Dynamic invocation of verified synchronous exports and Future factories.

pub mod array;
pub mod callback;
pub mod host;
pub mod task;

use smallvec::SmallVec;
use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::{program::BindError, value::StringRoot},
    code::{NamedEntry, Published, reflection::ReflectedStruct},
    scalar::Scalar,
    vm::{
        Argument, ExecutionError, Fault, Value as Returned, Vm,
        conversion::types::ConversionLimits, driver::future_output,
    },
};

use self::{array::DynamicArrayRoot, callback::DynamicCallbackRoot, host::DynamicHostRoot};
use super::{Runtime, conversion::Prepared, diagnostics::ConversionStage, reflection::StructRoot};

/// Stable named entry and checked value descriptors. Does not pin a body.
#[derive(Clone)]
pub struct Func {
    entry: NamedEntry,
    is_async: bool,
    params: Arc<[ValType]>,
    result: ValType,
    layout: Option<Arc<ReflectedStruct>>,
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Func")
            .field("is_async", &self.is_async)
            .field("params", &self.params)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl Func {
    pub(in crate::api) fn bind<'a>(
        program: &'a Published,
        entry: NamedEntry,
        signature: &'a Signature,
        is_async: bool,
    ) -> Result<Self, BindError> {
        let output = match (is_async, future_output(&signature.result)) {
            (true, Some(output)) => output,
            (false, None) => &signature.result,
            _ => return Err(BindError::Signature),
        };
        let bind = |ty: &'a Ty| {
            if let Some(descriptor) = ValType::direct(ty) {
                return Ok((descriptor, None));
            }
            if host::is_host(program, ty) {
                return Ok((ValType::Host(ty.clone()), None));
            }
            let layout = program.exported_layout(ty).ok_or(BindError::Signature)?;
            Ok((ValType::Struct(ty.clone()), Some(layout)))
        };
        let params = signature
            .params
            .iter()
            .map(|ty| bind(ty).map(|(ty, _)| ty))
            .collect::<Result<_, BindError>>()?;
        let (result, layout) = bind(output)?;
        Ok(Self {
            entry,
            is_async,
            params,
            result,
            layout: layout.map(|build| Arc::new(build())),
        })
    }

    /// Check this binding without looking up the path in a newer revision.
    pub fn check_signature(&self, params: &[ValType], result: &ValType) -> Result<(), BindError> {
        if self.params() == params && self.return_type() == result {
            Ok(())
        } else {
            Err(BindError::Signature)
        }
    }

    /// Whether this binding requires task submission instead of a synchronous call.
    pub fn is_async(&self) -> bool {
        self.is_async
    }

    /// The exact types required by this function, in declaration order.
    pub fn params(&self) -> &[ValType] {
        &self.params
    }

    /// The synchronous result or, for a Future factory, the completed output.
    pub fn return_type(&self) -> &ValType {
        &self.result
    }

    fn invoke(
        &self,
        vm: &mut Vm,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<Returned, ExecutionError> {
        let slot = vm.select_named(&self.entry, cancel)?;
        let limits = vm.conversion_limits;
        invoke_checked(
            vm,
            self.params().iter().cloned().map(Ok),
            args,
            |vm, arg, index| arg.prepare(vm, limits, cancel, index),
            |vm, arguments| vm.run_current(slot, arguments, cancel),
        )
    }
}

macro_rules! dynamic_values {
    ($($tag:ident($rust:ty)),+ $(,)?) => {
        /// One exact dynamic type, including type arguments and callback signatures.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum ValType {
            Unit,
            $($tag,)+
            String,
            Struct(Ty),
            Host(Ty),
            Array(Ty),
            Callback(Ty),
        }

        /// Owned dynamic data or an opaque lease on an actor-local value.
        #[derive(Clone, Debug)]
        pub enum Value {
            Unit,
            $($tag($rust),)+
            String(String),
            /// Actor-local string input or rooted result, without copying the text.
            StringRoot(StringRoot),
            Struct(StructRoot),
            Host(DynamicHostRoot),
            Array(DynamicArrayRoot),
            Callback(DynamicCallbackRoot),
        }

        impl ValType {
            pub(crate) fn provider_type(&self) -> Option<Ty> {
                let kind = match self {
                    Self::Unit => BuiltinType::Unit,
                    $(Self::$tag => BuiltinType::$tag,)+
                    Self::String => BuiltinType::String,
                    Self::Struct(_) | Self::Host(_) | Self::Array(_) | Self::Callback(_) => return None,
                };
                Some(Ty::builtin(kind))
            }

            pub(crate) fn builtin(kind: BuiltinType) -> Result<Self, BindError> {
                match kind {
                    BuiltinType::Unit => Ok(Self::Unit),
                    $(BuiltinType::$tag => Ok(Self::$tag),)+
                    BuiltinType::String => Ok(Self::String),
                    BuiltinType::Never => Err(BindError::Signature),
                }
            }

            pub(crate) fn decode_scalar(&self, bits: u64) -> Result<Value, Fault> {
                match self {
                    $(Self::$tag => <$rust as Scalar>::decode(bits).map(Value::$tag),)+
                    _ => None,
                }.ok_or(Fault::InvalidEntry)
            }
        }

        impl Value {
            /// Return the exact script type of this value, without resolving a lease.
            pub fn ty(&self) -> ValType {
                match self {
                    Self::Unit => ValType::Unit,
                    $(Self::$tag(_) => ValType::$tag,)+
                    Self::String(_) | Self::StringRoot(_) => ValType::String,
                    Self::Struct(root) => ValType::Struct(root.ty().clone()),
                    Self::Host(root) => ValType::Host(root.ty().clone()),
                    Self::Array(root) => ValType::Array(root.ty().clone()),
                    Self::Callback(root) => ValType::Callback(root.ty().clone()),
                }
            }

            pub(crate) fn scalar_bits(&self) -> Option<u64> {
                match self {
                    Self::Unit => Some(0),
                    $(Self::$tag(value) => Some(value.encode()),)+
                    _ => None,
                }
            }

            fn prepare(&self, vm: &mut Vm, limits: ConversionLimits,
                cancel: &CancellationToken, index: usize) -> Result<Prepared<'_>, Fault> {
                let direct = match self {
                    Self::Unit => Argument::Unit,
                    $(Self::$tag(value) => Argument::Scalar(value.encode()),)+
                    Self::String(text) => return vm.encode_string_argument(text, limits, cancel)
                        .map(Prepared::Owned).map_err(|e| ConversionStage::Input {index}.failure(e)),
                    Self::StringRoot(root) => Argument::Ref(&root.0),
                    Self::Struct(root) => Argument::Ref(root.checked_root(vm)?),
                    Self::Host(root) => Argument::Ref(root.checked_root(vm)?),
                    Self::Array(root) => Argument::Ref(root.checked_root(vm)?),
                    Self::Callback(root) => Argument::Ref(root.checked_root(vm)?),
                };
                Ok(Prepared::Direct(direct))
            }
        }
    };
}

dynamic_values!(
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    Bool(bool),
    Char(char),
    F32(f32),
    F64(f64),
);

impl ValType {
    fn direct(ty: &Ty) -> Option<Self> {
        match ty.kind() {
            TyKind::Builtin(kind) => Self::builtin(*kind).ok(),
            TyKind::Function { .. } if callback::supported(ty) => Some(Self::Callback(ty.clone())),
            _ if array::is_numeric_array(ty) => Some(Self::Array(ty.clone())),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum StringOutput {
    Owned,
    Rooted,
}

impl Value {
    pub(super) fn from_entry(
        vm: &mut Vm,
        ty: &Ty,
        layout: Option<&Arc<ReflectedStruct>>,
        value: Returned,
        strings: StringOutput,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Fault> {
        let ty = ValType::direct(ty).or_else(|| match ty.kind() {
            TyKind::Host(_) => Some(ValType::Host(ty.clone())),
            _ => layout.map(|_| ValType::Struct(ty.clone())),
        });
        let Some(ty) = ty else {
            if let Returned::Ref(root) = value {
                vm.heap.root_slot(root.root())?;
            }
            return Ok(None);
        };
        Self::decode(vm, &ty, layout, value, strings, cancel).map(Some)
    }

    pub(super) fn decode(
        vm: &mut Vm,
        ty: &ValType,
        layout: Option<&Arc<ReflectedStruct>>,
        value: Returned,
        strings: StringOutput,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault> {
        match (ty, value) {
            (ValType::Unit, Returned::Unit) => Ok(Self::Unit),
            (_, Returned::Scalar(bits)) => ty.decode_scalar(bits),
            (ValType::String, Returned::Ref(root)) if matches!(strings, StringOutput::Rooted) => {
                if !matches!(root.ty().kind(), TyKind::Builtin(BuiltinType::String)) {
                    return Err(Fault::InvalidEntry);
                }
                vm.heap.root_slot(root.root())?;
                Ok(Self::StringRoot(StringRoot(root)))
            }
            (ValType::String, Returned::Ref(root)) => vm
                .decode_value(root, vm.conversion_limits, cancel)
                .map(Self::String)
                .map_err(|e| ConversionStage::Output.failure(e)),
            (ValType::Host(ty), Returned::Ref(root)) => {
                DynamicHostRoot::new(vm, ty, root).map(Self::Host)
            }
            (ValType::Array(ty), Returned::Ref(root)) => {
                DynamicArrayRoot::new(vm, ty, root).map(Self::Array)
            }
            (ValType::Callback(ty), Returned::Ref(root)) => {
                vm.check_callback_export(&root, cancel)?;
                DynamicCallbackRoot::new(ty, root).map(Self::Callback)
            }
            (ValType::Struct(_), Returned::Ref(root)) => {
                let layout = layout.ok_or(Fault::InvalidEntry)?;
                StructRoot::new(vm, layout, root).map(Self::Struct)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }
}

impl fmt::Debug for StringRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StringRoot").finish_non_exhaustive()
    }
}

impl fmt::Debug for StructRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StructRoot")
            .field("ty", self.ty())
            .finish_non_exhaustive()
    }
}

impl Runtime {
    /// Check the argument list before entering the current implementation.
    pub fn call_dynamic(
        &mut self,
        function: &Func,
        args: &[Value],
    ) -> Result<Value, ExecutionError> {
        self.call_dynamic_with_cancel(function, args, &CancellationToken::default())
    }

    /// Call a dynamic function with one cancellation scope across conversions and execution.
    pub fn call_dynamic_with_cancel(
        &mut self,
        function: &Func,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        self.invoke_dynamic(function, args, StringOutput::Owned, cancel)
    }

    /// Call a dynamic export, keeping string results on the actor as `Value::StringRoot`.
    pub fn call_dynamic_rooted_with_cancel(
        &mut self,
        function: &Func,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        self.invoke_dynamic(function, args, StringOutput::Rooted, cancel)
    }

    fn invoke_dynamic(
        &mut self,
        function: &Func,
        args: &[Value],
        strings: StringOutput,
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        if function.is_async() {
            return Err(Fault::InvalidHandle.into());
        }
        self.with_execution_cancel(cancel, |vm, cancel| {
            let value = function.invoke(vm, args, cancel)?;
            Value::decode(
                vm,
                &function.result,
                function.layout.as_ref(),
                value,
                strings,
                cancel,
            )
            .map_err(Into::into)
        })
    }
}

fn invoke_checked<'a, C>(
    cx: &mut C,
    params: impl ExactSizeIterator<Item = Result<ValType, Fault>>,
    args: &'a [Value],
    mut prepare: impl FnMut(&mut C, &'a Value, usize) -> Result<Prepared<'a>, Fault>,
    run: impl FnOnce(&mut C, &[Argument<'_>]) -> Result<Returned, ExecutionError>,
) -> Result<Returned, ExecutionError> {
    if args.len() != params.len() {
        return Err(Fault::ArgumentCountMismatch {
            expected: params.len(),
            actual: args.len(),
        }
        .into());
    }
    for (index, (arg, expected)) in args.iter().zip(params).enumerate() {
        let expected = expected?;
        let actual = arg.ty();
        if actual != expected {
            return Err(Fault::ArgumentTypeMismatch {
                index,
                expected,
                actual,
            }
            .into());
        }
    }
    // Both buffers spill fallibly, and all temporary roots outlive the borrowed arguments.
    let mut prepared = SmallVec::<[Prepared<'_>; 4]>::new();
    prepared
        .try_reserve_exact(args.len())
        .map_err(|_| Fault::AllocationFailure)?;
    for (index, arg) in args.iter().enumerate() {
        prepared.push(prepare(cx, arg, index)?);
    }
    let mut arguments = SmallVec::<[Argument<'_>; 4]>::new();
    arguments
        .try_reserve_exact(args.len())
        .map_err(|_| Fault::AllocationFailure)?;
    arguments.extend(prepared.iter().map(Prepared::argument));
    run(cx, &arguments)
}
