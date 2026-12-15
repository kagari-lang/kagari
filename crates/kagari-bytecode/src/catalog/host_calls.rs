//! Source-free checks for Host call policies and the public methods that lend a receiver.

use super::{
    check,
    graph::{Graph, Work},
    require,
};
use crate::verify::{VerifyError, host_handle_call};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        NativeDeclaration, TypeDefKind,
        collection::CollectionDemand,
        host::{HostPassingStyle, HostTypeOwnership, host_value_method},
        native::NativeStorageLayout,
    },
    exec_types::{PublicItem, named::NamedContract},
    native_import::NativeImport,
};
use kagari_types::{
    language::schema::CoreEnum,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::collections::HashSet;

fn opaque(graph: &Graph<'_>, index: usize, id: &DefinitionId) -> bool {
    graph.nominal(id, index).is_some_and(|definition| {
        definition.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
    })
}

pub(super) fn accepts(
    graph: &Graph<'_>,
    native: &NativeDeclaration,
    import: &NativeImport,
) -> bool {
    let Some(policy) = &native.function.host_policy else {
        return true;
    };
    if import.receiver_access.is_some()
        || import.result_adapter.is_some()
        || !import.callables.is_empty()
    {
        return false;
    }
    // The text sink borrows one immutable String and has no Host receiver.
    let text = policy.passing == [HostPassingStyle::SharedBorrow]
        && !policy.effects.may_allocate
        && !policy.effects.may_read_immutable_configuration
        && !policy.effects.may_suspend
        && matches!(import.signature.params.as_slice(), [text]
            if matches!(text.kind(), TyKind::Builtin(BuiltinType::String)))
        && matches!(
            import.signature.result.kind(),
            TyKind::Builtin(BuiltinType::Unit)
        );
    text || host_handle_call(native)
        || host_value_method(native, |id| {
            graph
                .owner(native.declaration.module())
                .is_ok_and(|owner| opaque(graph, owner, id))
        })
}

/// Expand each DTO declaration at most once in the supplying module's scope.
/// Generic argument trees are checked at every use, including recursive DTOs.
pub(super) struct Methods<'a> {
    seen: HashSet<DefinitionId>,
    collections: HashSet<Ty>,
    cancel: &'a CancellationToken,
    work: Work<'a>,
}

impl<'a> Methods<'a> {
    pub(super) fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            seen: HashSet::new(),
            collections: HashSet::new(),
            cancel,
            work: Work::new(cancel),
        }
    }

    pub(super) fn validate<'p>(
        &mut self,
        graph: &Graph<'p>,
        index: usize,
        native: &'p NativeDeclaration,
    ) -> Result<(), VerifyError> {
        let id = &native.declaration;
        let function = &native.function;
        let signature = &function.signature;
        if id.kind() != Some(DefinitionKind::Method)
            || function.host_policy.is_none()
            || host_handle_call(native)
        {
            // Manual handle adapters also support trait members and checked
            // handle results, with their own passing and effect policies.
            return Ok(());
        }
        let Some(TyKind::Host(owner)) = signature.params.first().map(|param| param.ty.kind())
        else {
            return Ok(());
        };
        require(
            host_value_method(native, |id| opaque(graph, index, id))
                && matches!(graph.public_type(owner, index), Some(PublicItem::Type(ty))
                    if matches!(ty.kind, TypeDefKind::Host(policy) if policy.ownership == HostTypeOwnership::HostRoot))
                && graph
                    .named(id)
                    .is_some_and(|record| record.visibility == Visibility::Public)
                && graph.method_member(id) == Some(function)
                && matches!(id.parent().and_then(|parent| graph.named(parent)).map(|record| &record.contract),
                    Some(NamedContract::Implementation(header)) if header.trait_type.is_none()
                        && header.receiver == signature.params[0].ty),
            "invalid public Host value method",
        )?;
        let mut pending = vec![&signature.return_type];
        pending.extend(signature.params[1..].iter().map(|param| &param.ty));
        while let Some(ty) = pending.pop() {
            self.work.charge(1)?;
            match ty.kind() {
                TyKind::Builtin(kind) if *kind != BuiltinType::Never => {}
                TyKind::Tuple(fields) => pending.extend(fields),
                TyKind::Array(element) => pending.push(element),
                TyKind::Struct(nominal) | TyKind::Enum(nominal) => {
                    pending.extend(&nominal.arguments);
                    let id = &nominal.declaration;
                    if !self.seen.insert(id.clone()) {
                        continue;
                    }
                    let definition = graph.nominal(id, index).ok_or(
                        VerifyError::InvalidProduct("missing Host value declaration"),
                    )?;
                    if !definition.generic_params.is_empty() {
                        require(
                            CoreEnum::Option.shape_valid(id, definition.shape())
                                || CoreEnum::Result.shape_valid(id, definition.shape()),
                            "unsupported generic Host value",
                        )?;
                        continue;
                    }
                    self.work
                        .charge(definition.fields.len() + definition.variants.len())?;
                    for field in &definition.fields {
                        self.field(graph, &field.ty, &mut pending)?;
                    }
                    for variant in &definition.variants {
                        self.work.charge(variant.payload.len())?;
                        pending.extend(&variant.payload);
                    }
                }
                // DTO fields can carry rooted Native objects. Direct leaves
                // additionally require snapshot authorization at installation.
                TyKind::NativeObject(nominal)
                    if nominal.arguments.is_empty()
                        && nominal.associated_types.is_empty()
                        && opaque(graph, index, &nominal.declaration) => {}
                _ => return Err(VerifyError::InvalidProduct("unsupported Host value field")),
            }
        }
        Ok(())
    }

    // Only a named struct field can select a batch adapter. The public
    // operations determine what crosses the boundary, not the map's storage.
    fn field<'p>(
        &mut self,
        graph: &Graph<'_>,
        ty: &'p Ty,
        pending: &mut Vec<&'p Ty>,
    ) -> Result<(), VerifyError> {
        if let TyKind::Struct(nominal) = ty.kind()
            && !nominal.arguments.is_empty()
        {
            if self.collections.insert(ty.clone()) {
                let owner = graph.owner(nominal.declaration.module())?;
                let items = &graph.program.modules[owner].contract.public_items;
                self.work.charge(items.len())?;
                let resolved = CollectionDemand::resolve_field(ty, items, self.cancel);
                check(self.cancel)?;
                require(resolved.is_ok(), "missing Host collection operations")?;
                pending.extend(&nominal.arguments);
            }
        } else {
            pending.push(ty);
        }
        Ok(())
    }
}
