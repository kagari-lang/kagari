//! Instantiate assumptions and select implementations within the compilation budget.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::word::hashing::HashInput;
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
use std::collections::HashMap;

/// Select primitive, explicit or memberwise lowering for a checked equality/hash operation.
pub(crate) enum ProtocolPlan {
    Primitive,
    Method {
        interface: NominalTy,
        method: DefinitionId,
    },
    Members,
}

impl ProtocolPlan {
    /// Classify an already selected intrinsic without repeating nominal lookup.
    pub(in crate::source::lower) fn intrinsic(protocol: Protocol, ty: &Ty) -> Self {
        match ty.kind() {
            TyKind::Builtin(_) => Self::Primitive,
            TyKind::Tuple(_)
                if protocol == Protocol::Hash && HashInput::tuple_parts(ty).is_some() =>
            {
                Self::Primitive
            }
            _ => Self::Members,
        }
    }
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
        self.options.resolve_application(self.catalog, ty)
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
        if matches!(ty.kind(), TyKind::Builtin(_) | TyKind::Tuple(_)) {
            return Ok(ProtocolPlan::intrinsic(protocol, ty));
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
        // Only Core enums can supply an intrinsic fallback to a nominal method.
        if let TyKind::Enum(nominal) = ty.kind()
            && member_comparison(&nominal.declaration)
            && self
                .implementation_method(&method, &interface, ty, bounds)?
                .is_none()
        {
            return Ok(ProtocolPlan::Members);
        }
        Ok(ProtocolPlan::Method { interface, method })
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
}
