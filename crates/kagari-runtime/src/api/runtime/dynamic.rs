//! Dynamic invocation of verified synchronous exports.

use smallvec::SmallVec;
use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::program::BindError,
    code::{NamedEntry, StagedProgram, reflection::ReflectedStruct},
    scalar::Scalar,
    vm::{Argument, ExecutionError, Fault, Value as Returned, Vm, dto::types::ConversionLimits},
};

use super::{Runtime, conversion::Prepared, diagnostics::ConversionStage, reflection::StructRoot};

/// Stable named entry and checked value descriptors. Does not pin a body.
#[derive(Clone)]
pub struct Func {
    entry: NamedEntry,
    params: Arc<[ValType]>,
    result: ValType,
    layout: Option<Arc<ReflectedStruct>>,
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Func")
            .field("params", &self.params)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl Func {
    pub(in crate::api) fn bind(
        program: &StagedProgram,
        entry: NamedEntry,
        signature: &Signature,
    ) -> Result<Self, BindError> {
        let params = signature
            .params
            .iter()
            .map(|ty| ValType::bind(program, ty).map(|(ty, _)| ty))
            .collect::<Result<_, _>>()?;
        let (result, layout) = ValType::bind(program, &signature.result)?;
        Ok(Self {
            entry,
            params,
            result,
            layout,
        })
    }

    /// The exact types required by this function, in declaration order.
    pub fn params(&self) -> &[ValType] {
        &self.params
    }

    /// The exact result returned by this function.
    pub fn return_type(&self) -> &ValType {
        &self.result
    }
}

macro_rules! dynamic_values {
    ($($tag:ident($rust:ty)),+ $(,)?) => {
        /// One exact dynamic type. Struct descriptors include all type arguments.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum ValType {
            Unit,
            $($tag,)+
            String,
            Struct(Ty),
        }

        /// Owned dynamic data or an opaque lease on an actor's script struct.
        #[derive(Debug)]
        pub enum Value {
            Unit,
            $($tag($rust),)+
            String(String),
            Struct(StructRoot),
        }

        impl ValType {
            fn bind(program: &StagedProgram, ty: &Ty)
                -> Result<(Self, Option<Arc<ReflectedStruct>>), BindError>
            {
                let scalar = match ty.kind() {
                    TyKind::Builtin(BuiltinType::Unit) => Self::Unit,
                    $(TyKind::Builtin(BuiltinType::$tag) => Self::$tag,)+
                    TyKind::Builtin(BuiltinType::String) => Self::String,
                    TyKind::Struct(_) => {
                        let layout = program.exported_layout(ty).ok_or(BindError::Signature)?;
                        return Ok((Self::Struct(ty.clone()), Some(Arc::new(layout))));
                    }
                    _ => return Err(BindError::Signature),
                };
                Ok((scalar, None))
            }

            fn decode_scalar(&self, bits: u64) -> Result<Value, Fault> {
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
                    Self::String(_) => ValType::String,
                    Self::Struct(root) => ValType::Struct(root.ty().clone()),
                }
            }

            fn prepare(&self, vm: &mut Vm, limits: ConversionLimits,
                cancel: &CancellationToken, index: usize) -> Result<Prepared<'_>, Fault> {
                let direct = match self {
                    Self::Unit => Argument::Unit,
                    $(Self::$tag(value) => Argument::Scalar(value.encode()),)+
                    Self::String(text) => return vm.encode_string_argument(text, limits, cancel)
                        .map(Prepared::Owned).map_err(|e| ConversionStage::Input {index}.failure(e)),
                    Self::Struct(root) => Argument::Ref(root.checked_root(vm)?),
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
        let limits = self.vm.conversion_limits;
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&function.entry, cancel)?;
            if args.len() != function.params.len() {
                return Err(Fault::ArgumentCountMismatch {
                    expected: function.params.len(),
                    actual: args.len(),
                }
                .into());
            }
            for (index, (arg, expected)) in args.iter().zip(function.params()).enumerate() {
                let actual = arg.ty();
                if &actual != expected {
                    return Err(Fault::ArgumentTypeMismatch {
                        index,
                        expected: expected.clone(),
                        actual,
                    }
                    .into());
                }
            }
            // Keep the common short argument list inline. Both buffers spill
            // fallibly, and all temporary roots outlive the borrowed arguments.
            let mut prepared = SmallVec::<[Prepared<'_>; 4]>::new();
            prepared
                .try_reserve_exact(args.len())
                .map_err(|_| Fault::AllocationFailure)?;
            for (index, arg) in args.iter().enumerate() {
                prepared.push(arg.prepare(vm, limits, cancel, index)?);
            }
            let mut arguments = SmallVec::<[Argument<'_>; 4]>::new();
            arguments
                .try_reserve_exact(args.len())
                .map_err(|_| Fault::AllocationFailure)?;
            arguments.extend(prepared.iter().map(Prepared::argument));
            let value = vm.run_current(slot, &arguments, cancel)?;
            match value {
                Returned::Unit => Ok(Value::Unit),
                Returned::Scalar(bits) => Ok(function.result.decode_scalar(bits)?),
                Returned::Ref(root) => match &function.layout {
                    Some(layout) => Ok(Value::Struct(StructRoot::new(vm, layout, root)?)),
                    None => Ok(Value::String(
                        vm.decode_dto(root, limits, cancel)
                            .map_err(|e| ConversionStage::Output.failure(e))?,
                    )),
                },
            }
        })
    }
}
