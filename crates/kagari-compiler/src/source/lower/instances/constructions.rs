//! Prepare constructor capabilities beside the existing bound method environment.
use crate::source::lower::{BoxingProofs, MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::InterfaceTableApplication,
    native_import::callables::NativeCallableApplication,
};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchLimits,
    typeck::table::ResolvedInterfaceImplementation,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::cmp::Ordering;

pub(in crate::source::lower) struct BoundEvidence {
    pub(in crate::source::lower) operations: Vec<NativeCallableApplication>,
    pub(in crate::source::lower) constructions: Vec<ConstructionWitness>,
}

impl InstancePlanner<'_> {
    pub(in crate::source::lower) fn prepare_boxing_proofs(
        &mut self,
        application: &InterfaceTableApplication,
    ) -> Result<(), MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("owner boxing application");
        if application.key.module() != self.owner_identity() {
            return Err(invalid());
        }
        let declaration = application.key.authored().ok_or_else(invalid)?;
        let contract = self
            .catalog
            .implementation_signature(declaration)
            .ok_or_else(invalid)?;
        if contract.generic_params.len() != application.arguments.len() {
            return Err(invalid());
        }
        let substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(application.arguments.iter().cloned())
            .collect();
        let receiver = contract.for_type.substitute(&substitution);
        let interface = contract.trait_type.substitute(&substitution);
        let Some(required) = self.construction_requirement(&receiver, &interface)? else {
            return Err(invalid());
        };
        let mut proofs = Vec::new();
        let span = Span::default();
        if !contract.bounds.is_empty() {
            let selection =
                self.declared_construction(declaration, &application.arguments, span)?;
            proofs.push(ConstructionWitness {
                requirement: required.clone(),
                selection,
            });
        }
        for parent in self
            .dynamic_ancestry(&required.interface, &required.receiver)?
            .into_iter()
            .skip(1)
        {
            self.check()?;
            let parent = self.bind_construction(
                ConstructionRequirement {
                    receiver: required.receiver.clone(),
                    interface: parent,
                },
                span,
            )?;
            if !matches!(parent.selection, ConstructionSelection::Declared { .. }) {
                return Err(MirLoweringError::MissingBinding(
                    "parent boxing application",
                ));
            }
            // Even an unbounded parent may be selected through a projection.
            // Carry its exact application so emission never reselects a table.
            proofs.push(parent);
        }
        if !proofs.is_empty() {
            self.boxing_proofs.push(BoxingProofs {
                retained: false,
                application: application.clone(),
                witnesses: proofs,
            });
        }
        Ok(())
    }

    pub(super) fn construction_requirement(
        &self,
        receiver: &Ty,
        interface: &NominalTy,
    ) -> Result<Option<ConstructionRequirement>, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("construction bound declaration");
        let contract = self
            .catalog
            .trait_(&interface.declaration)
            .ok_or_else(invalid)?;
        let mut applied = interface.clone();
        for member in contract.associated_types.keys() {
            if !contract.associated_type_parameters.contains_key(member) {
                applied
                    .associated_types
                    .entry(member.clone())
                    .or_insert_with(|| {
                        Ty::new(TyKind::Projection {
                            receiver: Box::new(receiver.clone()),
                            interface: Box::new(interface.clone()),
                            member: member.clone(),
                            arguments: vec![],
                        })
                    });
            }
        }
        let TyKind::Trait(applied) = self
            .normalize_instance(&Ty::interface(applied))?
            .into_kind()
        else {
            return Err(invalid());
        };
        if self
            .catalog
            .interface_incompatibility(&applied, &self.options.cancel)
            .map_err(|_| invalid())?
            .is_some()
        {
            return Ok(None);
        }
        Ok(Some(ConstructionRequirement {
            receiver: self.encode_type(&self.normalize_instance(receiver)?),
            interface: self.encode_nominal(&applied),
        }))
    }

    pub(crate) fn bind_constructions(
        &mut self,
        mut requirements: Vec<ConstructionRequirement>,
        span: Span,
    ) -> Result<Vec<ConstructionWitness>, MirLoweringError> {
        if self.operation_depth >= 64 {
            return Err(MirLoweringError::MissingBinding(
                "construction composition depth",
            ));
        }
        let mut failure = None;
        requirements.sort_by(|left, right| {
            let order = left
                .receiver
                .canonical_cmp(&right.receiver, &self.options.cancel)
                .and_then(|order| {
                    if order.is_eq() {
                        Ty::interface(left.interface.clone()).canonical_cmp(
                            &Ty::interface(right.interface.clone()),
                            &self.options.cancel,
                        )
                    } else {
                        Ok(order)
                    }
                });
            order.unwrap_or_else(|error| {
                failure = Some(error);
                Ordering::Equal
            })
        });
        if failure.is_some() {
            return Err(MirLoweringError::MissingBinding(
                "construction requirement ordering",
            ));
        }
        requirements.dedup();
        self.operation_depth += 1;
        let result = requirements
            .into_iter()
            .map(|required| self.bind_construction(required, span))
            .collect();
        self.operation_depth -= 1;
        result
    }

    fn bind_construction(
        &mut self,
        required: ConstructionRequirement,
        span: Span,
    ) -> Result<ConstructionWitness, MirLoweringError> {
        self.check()?;
        let receiver = &required.receiver;
        let interface = &required.interface;
        let selection = match self.select_construction(receiver, interface)? {
            Some(ResolvedInterfaceImplementation::Upcast) => ConstructionSelection::Interface,
            Some(ResolvedInterfaceImplementation::Declared {
                declaration,
                arguments,
            }) => self.declared_construction(&declaration, &arguments, span)?,
            Some(ResolvedInterfaceImplementation::Intrinsic) => {
                let key = self.intrinsic_interface_bridge(receiver, interface, span)?;
                ConstructionSelection::Declared {
                    implementation: InterfaceTableApplication {
                        key,
                        arguments: vec![],
                    },
                    operations: vec![],
                    constructions: vec![],
                }
            }
            Some(ResolvedInterfaceImplementation::Bound { .. }) | None => {
                return Err(MirLoweringError::MissingBinding(
                    "selected interface construction",
                ));
            }
        };
        Ok(ConstructionWitness {
            requirement: required,
            selection,
        })
    }

    /// Replayed requests and new constructions must agree on the supplier
    /// before materializing any witnesses.
    pub(super) fn select_construction(
        &self,
        receiver: &Ty,
        interface: &NominalTy,
    ) -> Result<Option<ResolvedInterfaceImplementation>, MirLoweringError> {
        if !receiver.is_concrete()
            || !interface
                .arguments
                .iter()
                .chain(interface.associated_types.values())
                .all(Ty::is_concrete)
        {
            return Err(MirLoweringError::MissingBinding(
                "closed construction requirement",
            ));
        }
        if let TyKind::Trait(source) = receiver.kind()
            && self.dynamic_ancestry(source, receiver)?.contains(interface)
        {
            return Ok(Some(ResolvedInterfaceImplementation::Upcast));
        }
        if let Some((declaration, arguments)) = self.catalog.concrete_interface_implementation(
            interface,
            receiver,
            &Default::default(),
            ImplementationSearchLimits {
                max_checks: 100_000,
                max_depth: 64,
            },
            &self.options.cancel,
        )? {
            return Ok(Some(ResolvedInterfaceImplementation::Declared {
                declaration,
                arguments,
            }));
        }
        let applies = self.catalog.intrinsic_implementation(
            interface,
            receiver,
            &Default::default(),
            &self.options.cancel,
        );
        self.check()?;
        Ok(applies.then_some(ResolvedInterfaceImplementation::Intrinsic))
    }

    fn declared_construction(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<ConstructionSelection, MirLoweringError> {
        let evidence = self.implementation_evidence(declaration, arguments, span)?;
        self.record_interface(declaration, arguments, span)?;
        Ok(ConstructionSelection::Declared {
            implementation: InterfaceTableApplication {
                key: declaration.clone().into(),
                arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
            },
            operations: evidence.operations,
            constructions: evidence.constructions,
        })
    }
}
