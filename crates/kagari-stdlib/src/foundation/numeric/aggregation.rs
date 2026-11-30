//! Numeric reductions use checked iterator calls and source-width arithmetic.
use crate::{
    foundation::enumerations::value::{self as enums, Entry, EnumSymbols},
    identity,
};
use kagari_bytecode::instruction::BinaryOp;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, metadata::DefinitionMetadata, table::DefinitionId},
};
use kagari_contract::numeric::NumericOperation;
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
        context::NativeCall, types::TraitRef,
    },
    numeric,
    value::view::ValueView,
};
use kagari_types::{
    declaration::{FnDecl, requirement::NativeCallableRequirement},
    integer::IntegerOp,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::{collections::BTreeMap, slice};

pub(super) const OPERATIONS: [(&str, &str, Entry); 2] =
    [("Sum", "sum", sum), ("Product", "product", product)];

pub(super) fn pending(callback: Entry) -> PendingBinding {
    enums::pending(1, &[enums::OPTION], callback)
}

pub(super) fn requirements(
    signature: &DefinitionMetadata<FnDecl>,
    catalog: &DeclarationCatalog,
) -> NativeResult<DefinitionMetadata<Vec<NativeCallableRequirement>>> {
    let cancel = CancellationToken::default();
    let context = catalog.definition_context();
    let signature = signature
        .import_into(context, &cancel)
        .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))?;
    let function = signature.records();
    let [source] = function.params.as_slice() else {
        return Err(invalid());
    };
    let item = &function.return_type;
    let iterable = catalog.trait_reference(&identity::trait_id("Iterable"))?;
    let iterator = catalog.trait_reference(&identity::trait_id("Iterator"))?;
    let iterable_item = associated_type(&iterable, "Item")?;
    let iterable_bound = function
        .bounds
        .iter()
        .filter(|bound| bound.ty == source.ty)
        .flat_map(|bound| &bound.constraints)
        .find(|bound| {
            bound.declaration == iterable.id()
                && bound.associated_types.get(&iterable_item) == Some(item)
        })
        .ok_or_else(|| {
            RuntimeError::metadata_conflict("numeric reduction requires Iterable<Item = result>")
        })?;
    let cursor = Ty::Projection {
        receiver: Box::new(source.ty.clone()),
        interface: Box::new(iterable_bound.clone()),
        member: associated_type(&iterable, "Iter")?,
        arguments: vec![],
    };
    let iterator_bound = NominalTy {
        declaration: iterator.id(),
        arguments: vec![],
        associated_types: BTreeMap::from([(associated_type(&iterator, "Item")?, item.clone())]),
    };

    // The callback selects iter at slot 0 and next at slot 1.
    DefinitionMetadata::checked(
        context.snapshot(),
        vec![
            NativeCallableRequirement {
                receiver: source.ty.clone(),
                interface: iterable_bound.clone(),
                member: iterable.method("iter")?.id(),
                arguments: vec![],
            },
            NativeCallableRequirement {
                receiver: cursor,
                interface: iterator_bound,
                member: iterator.method("next")?.id(),
                arguments: vec![],
            },
        ],
        &cancel,
    )
    .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
}

fn associated_type(contract: &TraitRef, name: &str) -> NativeResult<DefinitionId> {
    contract
        .definitions()
        .lookup_child(contract.id(), DefinitionKind::AssociatedType, name, 0)
        .ok_or_else(|| {
            RuntimeError::metadata_conflict(format!(
                "numeric reduction missing associated type {name}"
            ))
        })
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
    let Ty::Builtin(kind) = cx.result_type() else {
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
