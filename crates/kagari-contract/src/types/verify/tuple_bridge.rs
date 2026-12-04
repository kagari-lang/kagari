//! Intrinsic tuple tables carry a fixed protocol template, not an authored impl.
use super::interface_placement_valid;
use crate::{
    callable::generic::tuple_parameters_match,
    types::{InterfaceBridge, InterfaceTable},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{requirement::NativeCallableRequirement, verify::types_in_scope},
    language::{Protocol, adapter::adapter_contract},
    ty::{
        Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};
use std::slice;

impl InterfaceTable {
    /// Derive the exact wrapper binder for an authored method of this intrinsic
    /// tuple template. Closed bridges and methodless `Eq` tables have none.
    pub fn wrapper_binder(&self, member: &DefinitionId) -> Option<BinderOwner> {
        let mut template = template(self, &CancellationToken::default())?;
        let exact_member = template.member?;
        if &exact_member != member {
            return None;
        }
        template.binder.role = TupleBinderRole::Wrapper(exact_member);
        let owner = BinderOwner::Tuple(Box::new(template.binder));
        owner.within_limits().then_some(owner)
    }
}

struct TupleTemplate {
    binder: TupleBinder,
    member: Option<DefinitionId>,
}

pub(super) fn valid(table: &InterfaceTable, cancel: &CancellationToken) -> bool {
    template(table, cancel).is_some()
}

fn template(table: &InterfaceTable, cancel: &CancellationToken) -> Option<TupleTemplate> {
    let (Ty::Trait(interface), Ty::Tuple(items)) = (&table.trait_type, &table.for_type) else {
        return None;
    };
    if table.bridge != Some(InterfaceBridge::Intrinsic)
        || !interface_placement_valid(&table.declaration)
        || !interface.arguments.is_empty()
        || !interface.associated_types.is_empty()
        || !table.method_origins.is_empty()
        || !table.associated_type_families.is_empty()
        || !table.associated_consts.is_empty()
    {
        return None;
    }
    let protocol = match Protocol::from_definition(&interface.declaration)? {
        Protocol::PartialEq => TupleProtocol::PartialEq,
        Protocol::Eq => TupleProtocol::Eq,
        Protocol::Hash => TupleProtocol::Hash,
        _ => return None,
    };
    let binder = TupleBinder {
        module: table.declaration.module().clone(),
        protocol,
        arity: u32::try_from(items.len()).ok()?,
        role: TupleBinderRole::Table,
    };
    let owner = BinderOwner::Tuple(Box::new(binder.clone()));
    if !tuple_parameters_match(&table.generic_params, &owner)
        || table.bounds.len() != items.len()
        || !items
            .iter()
            .zip(&table.generic_params)
            .zip(&table.bounds)
            .all(|((item, param), bound)| {
                *item == param.as_type()
                    && bound.ty == *item
                    && bound.constraints == slice::from_ref(interface)
            })
        || !types_in_scope(
            [&table.for_type, &table.trait_type],
            &table.generic_params,
            cancel,
        )
    {
        return None;
    }
    let member = match (protocol, table.methods.as_slice()) {
        (TupleProtocol::Eq, []) => None,
        (TupleProtocol::PartialEq | TupleProtocol::Hash, [method]) => {
            let member = interface
                .declaration
                .child(DefinitionKind::Method, &method.name, 0)
                .ok()?;
            table
                .declaration
                .child(DefinitionKind::Method, &method.name, 0)
                .ok()?;
            let required = NativeCallableRequirement {
                receiver: table.for_type.clone(),
                interface: interface.clone(),
                member: member.clone(),
                arguments: Vec::new(),
            };
            let (_, signature) = adapter_contract(&required)?;
            if method.implementation != CallableImplementation::Script
                || method.host_policy.is_some()
                || method.method_policy != Default::default()
                || !method.generic_params.is_empty()
                || !method.bounds.is_empty()
                || method.params.len() != signature.params.len()
                || !method.params.iter().zip(&signature.params).enumerate().all(
                    |(index, (param, ty))| {
                        param.ty == *ty
                            && !param.name.is_empty()
                            && (param.name == "self") == (index == 0)
                            && !param.mutable
                    },
                )
                || method.return_type != signature.result
            {
                return None;
            }
            Some(member)
        }
        _ => return None,
    };
    Some(TupleTemplate { binder, member })
}
