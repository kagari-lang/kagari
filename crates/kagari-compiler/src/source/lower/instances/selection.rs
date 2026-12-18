//! Instantiate assumptions and select implementations within the compilation budget.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::identity::definition::DefinitionId;
use kagari_sema::{
    aggregates::implementations::{
        ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
    },
    language::semantics::ProtocolSemantics,
    typeck::GenericBounds,
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::{
    declaration::AssociatedTypeDef,
    language::{Protocol, binding::member_comparison, operation::NativeCallableRequirement},
    ty::{
        NominalTy, Ty, TyKind,
        inheritance::{TraitAncestry, interface_upcast_targets},
        substitution::TypeTransformError,
    },
};
use std::collections::{HashMap, HashSet};

/// Select primitive, explicit or memberwise lowering for a checked equality/hash operation.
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
    pub(super) fn dynamic_ancestry(
        &self,
        source: &NominalTy,
        receiver: &Ty,
    ) -> Result<Vec<NominalTy>, MirLoweringError> {
        let cancel = &self.options.cancel;
        let mut contracts = HashMap::new();
        // Materialize portable ancestry inputs only for declarations reachable
        // from this value, rather than rebuilding the scoped catalog's ABI.
        for parent in self.catalog.trait_closure(source, receiver, cancel)? {
            self.check()?;
            let declaration = parent.declaration;
            if contracts.contains_key(&declaration) {
                continue;
            }
            let signature =
                self.catalog
                    .trait_(&declaration)
                    .ok_or(MirLoweringError::MissingBinding(
                        "checked interface ancestry declaration",
                    ))?;
            let parameters: Vec<_> = signature
                .generic_params
                .iter()
                .map(NamedGenericParam::identity)
                .collect();
            let outputs: Vec<_> = signature
                .associated_types
                .keys()
                .map(|member| AssociatedTypeDef {
                    declaration: member.clone(),
                    generic_params: signature
                        .associated_type_parameters
                        .get(member)
                        .map(|inputs| {
                            inputs
                                .parameters
                                .iter()
                                .map(NamedGenericParam::identity)
                                .collect()
                        })
                        .unwrap_or_default(),
                    parameter_bounds: vec![],
                    bounds: vec![],
                })
                .collect();
            contracts.insert(declaration, (parameters, &signature.supertraits, outputs));
        }
        interface_upcast_targets(
            source,
            receiver,
            cancel,
            &|id| {
                let (generic_params, supertraits, associated_types) = contracts.get(id)?;
                Some(TraitAncestry {
                    generic_params,
                    supertraits,
                    associated_types,
                })
            },
            &|ty| {
                self.normalize_instance(ty).map_err(|error| match error {
                    ImplementationSearchError::Cancelled => TypeTransformError::Cancelled,
                    ImplementationSearchError::LimitExceeded => TypeTransformError::LimitExceeded,
                })
            },
        )
        .map_err(|error| match error {
            TypeTransformError::Cancelled => MirLoweringError::Cancelled,
            TypeTransformError::LimitExceeded => {
                MirLoweringError::ImplementationSearchLimitExceeded
            }
            _ => MirLoweringError::MissingBinding("exact interface ancestry"),
        })
    }

    // A concrete application can constrain one output while projecting
    // another. The impl's substituted output may itself need normalization.
    pub(super) fn normalize_instance(&self, ty: &Ty) -> Result<Ty, ImplementationSearchError> {
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        self.catalog.normalize_application(
            ty,
            ImplementationSearchContext {
                assumptions: &GenericBounds::default(),
                limits: ImplementationSearchLimits {
                    max_checks: self.options.max_type_nodes,
                    max_depth: self.options.max_type_depth,
                },
                cancel: &self.options.cancel,
            },
        )
    }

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
        self.normalize_instance(
            &method
                .return_type
                .with_self(&method.owner, receiver)
                .with_associated_types(interface, receiver),
        )
        .map_err(Into::into)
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
            self.dynamic_ancestry(child, ty)?
                .iter()
                .any(|parent| Protocol::from_definition(&parent.declaration) == Some(protocol))
        } else {
            false
        };
        if !matches!((ty).kind(), TyKind::Parameter(_))
            && !dynamic
            && !self.has_custom_protocol(ty, bounds)?
        {
            let members = match protocol {
                Protocol::PartialEq => match ty.kind() {
                    TyKind::Tuple(_) => true,
                    TyKind::Enum(nominal) => member_comparison(&nominal.declaration),
                    _ => false,
                },
                // A Core enum's selected variant uses a symbolic tag. Lower it
                // explicitly even inside an otherwise primitive tuple.
                Protocol::Hash => contains_core_enum(ty),
                _ => false,
            };
            return if members {
                self.member_protocol_plan(ty)
            } else {
                Ok(ProtocolPlan::Primitive)
            };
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
        self.member_protocol_plan(ty)
    }

    fn member_protocol_plan(&self, ty: &Ty) -> Result<ProtocolPlan, MirLoweringError> {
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
            let actual = self.normalize_instance(&ty.substitute(substitution))?;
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

fn contains_core_enum(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Enum(nominal) => member_comparison(&nominal.declaration),
        TyKind::Tuple(fields) => fields.iter().any(contains_core_enum),
        _ => false,
    }
}
