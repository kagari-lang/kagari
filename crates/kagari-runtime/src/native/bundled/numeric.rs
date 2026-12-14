//! Exact scalar library calls share the checked declaration inventory.
use std::{array, sync::Arc};

use kagari_base::identity::definition::DefinitionId;
use kagari_exec::numeric_exec::{
    method::IntegerMethodContract, payload::operation::ScalarOperation,
};
use kagari_types::{
    arithmetic::OverflowPolicy,
    callable::Signature,
    conversion::checked_conversion_fallible,
    integer::{IntegerMethod, arithmetic_method, bounds},
    language::binding::result,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    native::binding::{
        BoundThunk, NativeFault, NativeFn, NativeOutput, NativeValue, Operation, ResultEncoding,
        typed,
    },
    vm::{Fault, native::NativeCtx},
};

use super::{CompactBinding, Installer, ModuleOperation};

impl CompactBinding {
    pub(crate) fn scalars<const N: usize>(
        params: [BuiltinType; N],
        result: BuiltinType,
        operation: impl Fn([u64; N]) -> Result<u64, &'static str> + Send + Sync + 'static,
    ) -> Self {
        Self::bound(
            params.into_iter().map(Ty::builtin).collect(),
            Ty::builtin(result),
            Arc::new(move |cx, [_, scalar]| {
                let bits = operation(array::from_fn(|offset| cx.scalar_at(scalar + offset)))
                    .map_err(NativeFault::Failed)?;
                Ok(NativeOutput::Value(NativeValue::Scalar(bits)))
            }),
            ResultEncoding::Direct,
        )
    }

    pub(crate) fn integer(contract: IntegerMethodContract, method: IntegerMethod) -> Self {
        let [receiver, rhs] = contract.parameters();
        let (width, signed) = receiver.integer_layout().expect("integer method receiver");
        let (_, rhs_signed) = rhs.integer_layout().expect("integer method operand");
        Self::bound(
            contract.parameters().into_iter().map(Ty::builtin).collect(),
            contract.result().expect("integer method result"),
            Arc::new(move |mut cx, [_, scalar]| {
                let left = integer_argument(cx.scalar_at(scalar), signed);
                let right = integer_argument(cx.scalar_at(scalar + 1), rhs_signed);
                let (value, overflow) = arithmetic_method(method, left, right, width, signed);
                let bits = value as u64;
                if method.checked() {
                    Ok(NativeOutput::Option(
                        (!overflow).then_some(NativeValue::Scalar(bits)),
                    ))
                } else if method.overflowing() {
                    let tuple = cx.scalar_pair([bits, u64::from(overflow)])?;
                    Ok(NativeOutput::Value(NativeValue::Ref(tuple)))
                } else {
                    Ok(NativeOutput::Value(NativeValue::Scalar(bits)))
                }
            }),
            if method.checked() {
                ResultEncoding::Option
            } else {
                ResultEncoding::Direct
            },
        )
    }

    pub(crate) fn parse_scalar(
        target: BuiltinType,
        error: DefinitionId,
        variants: &'static [&'static str],
        parse: impl Fn(&str) -> Result<u64, u16> + Send + Sync + 'static,
    ) -> Self {
        Self::bound(
            vec![Ty::builtin(BuiltinType::String)],
            result(Ty::builtin(target), fieldless_enum(error)),
            Arc::new(move |cx, [refs, _]| {
                Ok(NativeOutput::ScalarResult(parse(cx.string_at(refs)?)))
            }),
            ResultEncoding::ScalarResult(variants),
        )
    }

    pub(crate) fn try_integer(
        source: BuiltinType,
        target: BuiltinType,
        error: DefinitionId,
    ) -> Self {
        let fallible = checked_conversion_fallible(source, target).expect("checked conversion");
        let source_signed = source.integer_layout().is_some_and(|(_, signed)| signed);
        let limits = fallible.then(|| {
            let (width, signed) = target.integer_layout().expect("narrowing integer");
            bounds(width, signed)
        });
        let conversion = (source != target)
            .then(|| ScalarOperation::conversion(source, target).expect("scalar conversion"));
        let (error, variants): (_, &'static [&'static str]) = if fallible {
            (fieldless_enum(error), &["OutOfRange"])
        } else {
            (Ty::builtin(BuiltinType::Never), &[])
        };
        Self::scalar_result(source, target, error, variants, move |bits| {
            if let Some((min, max)) = limits
                && !(min..=max).contains(&integer_argument(bits, source_signed))
            {
                return Ok(Err(0));
            }
            Ok(Ok(match conversion {
                Some(operation) => operation
                    .evaluate(bits, 0, OverflowPolicy::Checked)
                    .map_err(Fault::Numeric)?,
                None => bits,
            }))
        })
    }

    pub(crate) fn char_to_string() -> Self {
        typed::<CharString>().into_binding()
    }

    pub(crate) fn try_char(error: DefinitionId) -> Self {
        Self::scalar_result(
            BuiltinType::U32,
            BuiltinType::Char,
            fieldless_enum(error),
            &["InvalidScalar"],
            |bits| {
                Ok(char::from_u32(bits as u32)
                    .map(|ch| u64::from(u32::from(ch)))
                    .ok_or(0))
            },
        )
    }

    fn scalar_result(
        source: BuiltinType,
        target: BuiltinType,
        error: Ty,
        variants: &'static [&'static str],
        operation: impl Fn(u64) -> Result<Result<u64, u16>, Fault> + Send + Sync + 'static,
    ) -> Self {
        Self::bound(
            vec![Ty::builtin(source)],
            result(Ty::builtin(target), error),
            Arc::new(move |cx, [_, scalar]| {
                Ok(NativeOutput::ScalarResult(operation(cx.scalar_at(scalar))?))
            }),
            ResultEncoding::ScalarResult(variants),
        )
    }

    fn bound(
        params: Vec<Ty>,
        result: Ty,
        invoke: Arc<BoundThunk>,
        encoding: ResultEncoding,
    ) -> Self {
        Self(Installer::Ordinary(Operation::bound(
            Signature { params, result },
            invoke,
            encoding,
        )))
    }
}

struct CharString;

impl NativeFn for CharString {
    type Args = (char,);
    type Output = String;

    fn call(_: &mut NativeCtx<'_, '_>, (value,): (char,)) -> Result<String, NativeFault> {
        Ok(value.to_string())
    }
}

fn fieldless_enum(declaration: DefinitionId) -> Ty {
    Ty::enumeration(NominalTy {
        declaration,
        arguments: Vec::new(),
        associated_types: Default::default(),
    })
}

fn integer_argument(bits: u64, signed: bool) -> i128 {
    if signed {
        i128::from(bits as i64)
    } else {
        i128::from(bits)
    }
}
