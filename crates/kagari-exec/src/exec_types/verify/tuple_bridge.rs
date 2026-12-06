//! Intrinsic tuple tables carry a fixed protocol template, not an authored impl.
use crate::declarations::callable::CallableImplementation;
use crate::{
    call_contracts::generic::tuple_parameters_match,
    exec_types::{InterfaceTable, bridges::InterfaceTableKey},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{
        TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
        validation::types_in_scope,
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
    let (TyKind::Trait(interface), TyKind::Tuple(items)) =
        (table.trait_type.kind(), table.for_type.kind())
    else {
        return None;
    };
    let InterfaceTableKey::SharedTuple {
        module,
        protocol: keyed_protocol,
        arity,
    } = &table.key
    else {
        return None;
    };
    if items.len() != arity.get() as usize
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
    if protocol != *keyed_protocol {
        return None;
    }
    let binder = TupleBinder {
        module: module.clone(),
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
                .child(DefinitionKind::Method, &method.signature.name, 0)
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
                || !method.signature.generic_params.is_empty()
                || !method.signature.bounds.is_empty()
                || method.signature.params.len() != signature.params.len()
                || !method
                    .signature
                    .params
                    .iter()
                    .zip(&signature.params)
                    .enumerate()
                    .all(|(index, (param, ty))| {
                        param.ty == *ty
                            && !param.name.is_empty()
                            && (param.name == "self") == (index == 0)
                            && !param.mutable
                    })
                || method.signature.return_type != signature.result
            {
                return None;
            }
            Some(member)
        }
        _ => return None,
    };
    Some(TupleTemplate { binder, member })
}
