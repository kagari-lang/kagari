//! Prepare the Std collection and Core traversal views for one exact application.
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::native_import::NativeImport;
use kagari_types::{
    language::{Protocol, binding::option},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    kernel::{
        code::{LinkError, aggregate::AggregateContracts, interfaces::InterfaceLink},
        native::collection::{CollectionTypes, PreparedCollection},
    },
    native::bundled::collections::Shape,
};

pub(super) fn prepare(
    shape: Shape,
    import: &NativeImport,
    interfaces: &mut InterfaceLink<'_>,
    aggregates: &AggregateContracts,
    cancel: &CancellationToken,
) -> Result<Option<PreparedCollection>, LinkError> {
    let Some(types) = CollectionTypes::check(shape, import) else {
        return Ok(None);
    };
    let iterable = traversal(Protocol::Iterable, &types.item);
    let iterator = traversal(Protocol::Iterator, &types.item);
    if !interfaces.native_upcast(types.view, &iterable, cancel)? {
        return Ok(None);
    }
    let next_type = option(types.item);
    let Ok(option) = aggregates.native_option(&next_type) else {
        return Ok(None);
    };
    let Some((view, len)) =
        interfaces.native_method(types.view, "len", &Ty::builtin(BuiltinType::U64), cancel)?
    else {
        return Ok(None);
    };
    let Some((_, iter)) =
        interfaces.native_method(&iterable, "iter", &Ty::interface(iterator.clone()), cancel)?
    else {
        return Ok(None);
    };
    let Some((cursor, next)) = interfaces.native_method(&iterator, "next", &next_type, cancel)?
    else {
        return Ok(None);
    };
    Ok(Some(PreparedCollection {
        shape,
        view,
        len,
        iter,
        cursor,
        next,
        option,
        pair: types.pair,
    }))
}

fn traversal(protocol: Protocol, item: &Ty) -> NominalTy {
    let declaration = protocol.definition();
    let member = declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .expect("canonical iteration protocol");
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: [(member, item.clone())].into(),
    }
}
