//! Join source headers with selected executable facts at the sealing boundary.

use crate::native::{
    assembly::authoring::PendingBinding,
    binding::NativeResult,
    catalog::{
        DeclarationCatalog,
        source::{CheckedSource, check_cancel, check_record_limits, conflict},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_contract::declarations::{
    AssociatedConstDef, FieldDef, FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    module::ImplDecl,
    native::NativeStorageLayout,
    verify::{trait_valid, validate_native_declarations},
};
use kagari_types::{
    callable::CallableKind,
    declaration::{FnDecl as FnHeader, TypeDef as TypeHeader, TypeKind},
    ty::{GenericBound, GenericParam},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    slice,
};

pub(super) fn select_bindings(
    checked: &CheckedSource,
    bindings: impl IntoIterator<Item = (NativeDeclaration, PendingBinding)>,
    cancel: &CancellationToken,
) -> NativeResult<Vec<(NativeDeclaration, PendingBinding)>> {
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    for (authored, binding) in bindings {
        check_record_limits(&authored, cancel)?;
        let id = &authored.declaration;
        let expected = checked
            .native_signatures
            .get(id)
            .filter(|_| seen.insert(id.clone()))
            .ok_or_else(|| conflict("unknown or duplicate checked Native binding target"))?;
        if !matches!(&authored.function.implementation, CallableImplementation::Native(binding) if binding == id)
            || authored.function.signature != expected.signature
        {
            return Err(conflict(
                "configured Native binding differs from its checked signature",
            ));
        }
        if let Err(error) =
            validate_native_declarations(slice::from_ref(&authored), id.module(), cancel)
        {
            check_cancel(cancel)?;
            return Err(conflict(format!(
                "invalid authored Native contract: {error:?}"
            )));
        }
        selected.push((authored, binding));
    }
    if checked.native_signatures.len() != seen.len() {
        return Err(conflict("missing binding for a checked Native declaration"));
    }
    Ok(selected)
}

pub(super) fn complete_members(
    catalog: &mut DeclarationCatalog,
    checked: &CheckedSource,
    bindings: &[(NativeDeclaration, PendingBinding)],
    cancel: &CancellationToken,
) -> NativeResult<()> {
    let mut methods = bindings
        .iter()
        .filter_map(|(target, _)| {
            (target.declaration.kind() == Some(DefinitionKind::Method))
                .then_some((&target.declaration, &target.function))
        })
        .collect::<BTreeMap<_, _>>();
    for (id, tr) in &checked.traits {
        check_cancel(cancel)?;
        let contract = TraitDef {
            associated_consts: tr
                .associated_consts
                .iter()
                .map(|member| AssociatedConstDef {
                    declaration: member.declaration.clone(),
                    ty: member.ty.clone(),
                    default_value: checked
                        .verified_const_defaults
                        .get(&member.declaration)
                        .cloned(),
                })
                .collect(),
            name: tr.name.clone(),
            supertraits: tr.supertraits.clone(),
            generic_params: tr.generic_params.clone(),
            bounds: tr.bounds.clone(),
            methods: bind_methods(
                id,
                &tr.methods,
                &tr.generic_params,
                &tr.bounds,
                &mut methods,
                cancel,
            )?,
            associated_types: tr.associated_types.clone(),
            conversion_adapter: tr.conversion_adapter.clone(),
        };
        if !trait_valid(&contract, id, cancel) {
            check_cancel(cancel)?;
            return Err(conflict("invalid sealed source trait contract"));
        }
        catalog.insert(id.clone(), contract)?;
    }
    for (id, header) in &checked.implementations {
        check_cancel(cancel)?;
        let implementation = ImplDecl {
            generic_params: header.generic_params.clone(),
            bounds: header.bounds.clone(),
            trait_type: header.trait_type.clone(),
            for_type: header.for_type.clone(),
            methods: bind_methods(
                id,
                &header.methods,
                &header.generic_params,
                &header.bounds,
                &mut methods,
                cancel,
            )?,
        };
        catalog.insert_implementation(id.clone(), &implementation)?;
    }
    if !methods.is_empty() {
        return Err(conflict("missing checked Native method owner or member"));
    }
    Ok(())
}

fn bind_methods(
    owner: &DefinitionId,
    methods: &[FnHeader],
    parameters: &[GenericParam],
    bounds: &[GenericBound],
    bindings: &mut BTreeMap<&DefinitionId, &FnDecl>,
    cancel: &CancellationToken,
) -> NativeResult<Vec<FnDecl>> {
    methods
        .iter()
        .map(|header| {
            check_cancel(cancel)?;
            let id = owner
                .child(DefinitionKind::Method, &header.signature.name, 0)
                .map_err(conflict)?;
            if header.kind == CallableKind::Native {
                let selected = bindings
                    .remove(&id)
                    .ok_or_else(|| conflict("missing binding for a checked Native method"))?;
                let mut signature = selected.signature.clone();
                if signature != header.signature {
                    signature.remove_enclosing_scope(parameters, bounds);
                    if signature != header.signature {
                        return Err(conflict(
                            "configured Native method differs from its checked member signature",
                        ));
                    }
                }
                return Ok(FnDecl {
                    signature,
                    implementation: selected.implementation.clone(),
                    host_policy: selected.host_policy.clone(),
                    method_policy: selected.method_policy,
                });
            }
            let implementation = match header.kind {
                CallableKind::Required => CallableImplementation::Required,
                CallableKind::Script => CallableImplementation::Script,
                CallableKind::Native => unreachable!("Native methods require a selected binding"),
            };
            Ok(FnDecl {
                signature: header.signature.clone(),
                implementation,
                host_policy: None,
                method_policy: Default::default(),
            })
        })
        .collect()
}

/// Host headers are completed only by an exact, explicitly registered schema.
pub(super) fn non_host_type(id: &DefinitionId, header: &TypeHeader) -> Option<TypeDef> {
    let kind = match header.kind {
        TypeKind::Struct => TypeDefKind::Struct,
        TypeKind::Enum => TypeDefKind::Enum,
        TypeKind::Native(constructor) => TypeDefKind::Native(constructor),
        TypeKind::NativeStorage => {
            TypeDefKind::NativeStorage(NativeStorageLayout::from_definition(id))
        }
        TypeKind::Host => return None,
    };
    Some(TypeDef {
        name: header.name.clone(),
        kind,
        generic_params: header.generic_params.clone(),
        bounds: header.bounds.clone(),
        fields: header
            .fields
            .iter()
            .map(|field| FieldDef {
                host_policy: None,
                visibility: field.visibility,
                name: field.name.clone(),
                ty: field.ty.clone(),
                mutable: field.mutable,
            })
            .collect(),
        variants: header.variants.clone(),
    })
}
