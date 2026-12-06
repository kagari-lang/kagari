//! Instantiate assumptions and select implementations within the compilation budget.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::identity::definition::DefinitionId;
use kagari_sema::{
    aggregates::implementations::{ImplementationSearchContext, ImplementationSearchLimits},
    language::semantics::ProtocolSemantics,
    typeck::GenericBounds,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::{
    language::{Protocol, operation::NativeCallableRequirement},
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::HashSet;

/// Select only the recursive composition that needs script-aware equality/hash.
pub(crate) enum ProtocolPlan {
    Primitive,
    Method {
        interface: NominalTy,
        method: DefinitionId,
    },
    Tuple(Vec<Ty>),
    Enum(Vec<(usize, Vec<Ty>)>),
    Runtime,
}

impl InstancePlanner<'_> {
    pub(crate) fn protocol_adapter_result(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
    ) -> Result<Ty, MirLoweringError> {
        let method = self
            .catalog
            .trait_(&interface.declaration)
            .and_then(|contract| contract.methods.first())
            .ok_or(MirLoweringError::MissingBinding(
                "iteration adapter contract",
            ))?;
        Ok(self.catalog.normalize_type(
            &method
                .return_type
                .with_self(&method.owner, receiver)
                .with_associated_types(interface, receiver),
        ))
    }

    pub(crate) fn has_protocol_application(
        &self,
        required: &NativeCallableRequirement,
        receiver: &Ty,
        interface: &NominalTy,
    ) -> Result<bool, MirLoweringError> {
        Ok(self
            .catalog
            .implicit_protocol_application(required, receiver, interface, &self.options.cancel)
            .map_err(|_| MirLoweringError::MissingBinding("checked protocol adapter"))?
            .is_some())
    }

    pub(crate) fn protocol_plan(
        &self,
        protocol: Protocol,
        ty: &Ty,
        bounds: &GenericBounds,
    ) -> Result<ProtocolPlan, MirLoweringError> {
        let dynamic = if let TyKind::Trait(child) = ty.kind() {
            self.catalog
                .interface_closure(child, ty, &self.options.cancel)?
                .iter()
                .any(|parent| Protocol::from_definition(&parent.declaration) == Some(protocol))
        } else {
            false
        };
        if !matches!((ty).kind(), TyKind::Parameter(_))
            && !dynamic
            && !self.has_custom_protocol(ty, bounds)?
        {
            return Ok(ProtocolPlan::Primitive);
        }
        let interface = protocol
            .nominal(self.catalog)
            .ok_or(MirLoweringError::MissingBinding(
                "generic equality protocol",
            ))?;
        let method = self
            .catalog
            .trait_(&interface.declaration)
            .and_then(|contract| contract.methods.first())
            .map(|method| method.id.clone())
            .ok_or(MirLoweringError::MissingBinding("checked protocol method"))?;
        if matches!((ty).kind(), TyKind::Parameter(_))
            || dynamic
            || self
                .implementation_method(&method, &interface, ty, bounds)?
                .is_some()
        {
            return Ok(ProtocolPlan::Method { interface, method });
        }
        Ok(match ty.kind() {
            TyKind::Tuple(members) => ProtocolPlan::Tuple(members.clone()),
            TyKind::Enum(nominal) => {
                let contract = self
                    .catalog
                    .enumeration(&nominal.declaration)
                    .ok_or(MirLoweringError::MissingBinding("enum protocol contract"))?;
                let substitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(nominal.arguments.iter().cloned())
                    .collect();
                ProtocolPlan::Enum(
                    contract
                        .variants
                        .iter()
                        .map(|variant| {
                            (
                                variant.slot,
                                variant
                                    .payload
                                    .iter()
                                    .map(|ty| ty.substitute(&substitution))
                                    .collect(),
                            )
                        })
                        .collect(),
                )
            }
            _ => ProtocolPlan::Runtime,
        })
    }

    pub(crate) fn implementation_bounds(
        &self,
        scope: &GenericBounds,
        substitution: &TypeSubstitution,
    ) -> Result<GenericBounds, MirLoweringError> {
        let mut bounds = GenericBounds::default();
        for (ty, constraints) in scope {
            let actual = self.catalog.normalize_type(&ty.substitute(substitution));
            bounds.entry(actual).or_default().extend(
                constraints
                    .iter()
                    .map(|interface| interface.substitute(substitution)),
            );
        }
        Ok(self
            .catalog
            .expanded_bounds(&bounds, &self.options.cancel)?)
    }

    pub(crate) fn implementation_method(
        &self,
        method: &DefinitionId,
        interface: &NominalTy,
        ty: &Ty,
        bounds: &GenericBounds,
    ) -> Result<Option<(DefinitionId, Vec<Ty>)>, MirLoweringError> {
        Ok(self.catalog.implementation_method(
            method,
            interface,
            ty,
            ImplementationSearchContext {
                assumptions: bounds,
                limits: ImplementationSearchLimits {
                    max_checks: self.options.max_type_nodes,
                    max_depth: self.options.max_type_depth,
                },
                cancel: &self.options.cancel,
            },
        )?)
    }

    fn has_custom_protocol(
        &self,
        ty: &Ty,
        bounds: &GenericBounds,
    ) -> Result<bool, MirLoweringError> {
        let mut pending = vec![ty.clone()];
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            self.check()?;
            if !seen.insert(ty.clone()) {
                continue;
            }
            if seen.len() > self.options.max_type_nodes {
                return Err(MirLoweringError::UnsupportedExpr(
                    "protocol composition exceeds type node limit",
                ));
            }
            match ty.kind() {
                TyKind::Trait(_) | TyKind::Parameter(_) => return Ok(true),
                TyKind::Array(_)
                | TyKind::NativeObject(_)
                | TyKind::Struct(_)
                | TyKind::Enum(_) => {
                    // Primitive member composition needs no method import.
                    // A checked explicit implementation requires its callable.
                    if self
                        .catalog
                        .concrete_interface_implementation(
                            &Protocol::PartialEq
                                .nominal(self.catalog)
                                .expect("registered protocol identity"),
                            &ty,
                            bounds,
                            ImplementationSearchLimits {
                                max_checks: self.options.max_type_nodes,
                                max_depth: self.options.max_type_depth,
                            },
                            &self.options.cancel,
                        )?
                        .is_some()
                    {
                        return Ok(true);
                    }
                    if let TyKind::Enum(n) = ty.kind()
                        && let Some(contract) = self.catalog.enumeration(&n.declaration)
                    {
                        let substitution = contract
                            .generic_params
                            .iter()
                            .cloned()
                            .zip(n.arguments.iter().cloned())
                            .collect();
                        pending.extend(
                            contract.variants.iter().flat_map(|v| {
                                v.payload.iter().map(|t| t.substitute(&substitution))
                            }),
                        );
                    }
                }
                TyKind::Tuple(members) => pending.extend(members.iter().cloned()),
                _ => {}
            }
        }
        Ok(false)
    }
}
