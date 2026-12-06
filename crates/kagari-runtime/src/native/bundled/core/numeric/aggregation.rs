//! Numeric reductions use checked iterator calls and source-width arithmetic.
use crate::{
    error::RuntimeError,
    native::{
        assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
        context::NativeCall,
    },
    numeric,
    value::view::ValueView,
};
use crate::{
    native::bundled::core::enumerations::value::{self as enums, Entry, EnumSymbols},
    native::bundled::core::identity,
};
use kagari_bytecode::instruction::BinaryOp;
use kagari_types::{
    declaration::FnSignatureCore,
    integer::IntegerOp,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use kagari_exec::numeric_exec::NumericOperation;
use std::{collections::BTreeMap, slice};

pub(super) const OPERATIONS: [(&str, &str, Entry); 2] =
    [("Sum", "sum", sum), ("Product", "product", product)];

pub(super) fn pending(callback: Entry) -> PendingBinding {
    enums::pending(1, &[enums::OPTION], callback)
}

pub(super) fn requirements(
    function: &FnSignatureCore,
    catalog: &DeclarationCatalog,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    let [source] = function.params.as_slice() else {
        return Err(invalid());
    };
    let item = &function.return_type;
    let iterable = catalog.checked_trait_reference(&identity::trait_id("Iterable"))?;
    let iterator = catalog.checked_trait_reference(&identity::trait_id("Iterator"))?;
    let iterable_id = iterable.id();
    let iterator_id = iterator.id();
    let iterable_item = iterable.associated_type("Item")?;
    let iterable_bound = function
        .bounds
        .iter()
        .filter(|bound| bound.ty == source.ty)
        .flat_map(|bound| &bound.constraints)
        .find(|bound| {
            bound.declaration == iterable_id
                && bound.associated_types.get(&iterable_item) == Some(item)
        })
        .ok_or_else(|| {
            RuntimeError::metadata_conflict("numeric reduction requires Iterable<Item = result>")
        })?;
    let cursor = Ty::new(TyKind::Projection {
        receiver: Box::new(source.ty.clone()),
        interface: Box::new(iterable_bound.clone()),
        member: iterable.associated_type("Iter")?,
        arguments: vec![],
    });
    let iterator_item = iterator.associated_type("Item")?;
    let iterator_bound = NominalTy {
        declaration: iterator_id,
        arguments: vec![],
        associated_types: BTreeMap::from([(iterator_item, item.clone())]),
    };

    // The callback selects iter at slot 0 and next at slot 1.
    Ok(vec![
        NativeCallableRequirement {
            receiver: source.ty.clone(),
            interface: iterable_bound.clone(),
            member: iterable.method("iter")?,
            arguments: vec![],
        },
        NativeCallableRequirement {
            receiver: cursor,
            interface: iterator_bound,
            member: iterator.method("next")?,
            arguments: vec![],
        },
    ])
}

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("foundation construction contract")
}

fn sum<'call>(symbols: &EnumSymbols, cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    aggregate(symbols, cx, false)
}

fn product<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    aggregate(symbols, cx, true)
}

fn aggregate<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
    product: bool,
) -> NativeResult<ValueView<'call>> {
    let TyKind::Builtin(kind) = cx.result_type().kind() else {
        return Err(invalid());
    };
    let kind = *kind;

    let identity = i32::from(product);
    let mut result = match kind {
        BuiltinType::I8 | BuiltinType::I16 | BuiltinType::I32 => ValueView::from(identity),
        BuiltinType::U64 => ValueView::from(identity as u64),
        BuiltinType::F32 => ValueView::from(identity as f32),
        BuiltinType::F64 => ValueView::from(identity as f64),
        _ => ValueView::from(i64::from(identity)),
    };
    for_each(symbols, cx, |item| {
        result = if kind.integer_layout().is_some() {
            numeric::fixed_integer(
                NumericOperation {
                    op: if product {
                        IntegerOp::CheckedMul
                    } else {
                        IntegerOp::CheckedAdd
                    },
                    input: kind,
                    rhs: Some(kind),
                },
                result,
                Some(item),
            )?
        } else {
            numeric::binary(
                if product {
                    BinaryOp::Mul
                } else {
                    BinaryOp::Add
                },
                result,
                item,
            )?
        };
        Ok(())
    })?;
    Ok(result)
}

fn for_each(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'_>,
    mut visit: impl FnMut(ValueView<'_>) -> NativeResult<()>,
) -> NativeResult<()> {
    let source = cx.argument(0)?;

    let iter = cx.selected_at(0)?;
    let next = cx.selected_at(1)?;
    let cursor = cx.call_values(iter, &[source])?;
    loop {
        let done = cx.with_temporaries(|cx| {
            let value = cx.call_values(next, slice::from_ref(&cursor))?;
            let Some(item) = enums::read_option(symbols, cx, &value)? else {
                return Ok(true);
            };
            visit(item)?;
            Ok(false)
        })?;
        if done {
            return Ok(());
        }
    }
}
