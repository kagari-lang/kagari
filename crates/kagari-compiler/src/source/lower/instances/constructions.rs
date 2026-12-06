//! Prepare constructor capabilities beside the existing bound method environment.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::span::Span;
use kagari_exec::{
    call_contracts::{
        construction::evidence::{
            ConstructionRequirement, ConstructionSelection, ConstructionWitness,
        },
        witness::OperationWitness,
    },
    exec_types::InterfaceTableApplication,
};
use kagari_sema::aggregates::implementations::ImplementationSearchLimits;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};
use std::cmp::Ordering;

pub(in crate::source::lower) struct BoundEvidence {
    pub(in crate::source::lower) operations: Vec<OperationWitness>,
    pub(in crate::source::lower) constructions: Vec<ConstructionWitness>,
}

impl InstancePlanner<'_> {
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
            .catalog
            .normalize_type(&Ty::interface(applied))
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
            receiver: self.encode_type(&self.catalog.normalize_type(receiver)),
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
        let invalid = || MirLoweringError::MissingBinding("selected interface construction");
        let receiver = required.receiver.clone();
        let interface = required.interface.clone();
        if let TyKind::Tuple(items) = receiver.kind()
            && !receiver.is_concrete()
            && matches!(
                Protocol::from_definition(&interface.declaration),
                Some(Protocol::PartialEq | Protocol::Eq | Protocol::Hash)
            )
        {
            let implementation = self.tuple_interface_bridge(items, &interface, span)?;
            let bounds = items
                .iter()
                .cloned()
                .map(|item| (item, vec![interface.clone()]))
                .collect();
            let evidence = self.bound_evidence(&bounds, &Default::default(), span)?;
            return Ok(ConstructionWitness {
                requirement: required,
                selection: ConstructionSelection::Declared {
                    implementation,
                    operations: evidence.operations,
                    constructions: evidence.constructions,
                },
            });
        }
        if let TyKind::Trait(source) = receiver.kind()
            && self
                .catalog
                .interface_closure(source, &receiver, &self.options.cancel)
                .map_err(|_| invalid())?
                .iter()
                .any(|view| view.satisfies(&interface))
        {
            return Ok(ConstructionWitness {
                requirement: required,
                selection: ConstructionSelection::Interface,
            });
        }
        if matches!(
            (receiver).kind(),
            TyKind::Parameter(_) | TyKind::Projection { .. } | TyKind::SelfType(_)
        ) {
            return Ok(ConstructionWitness {
                requirement: required,
                selection: ConstructionSelection::Forward,
            });
        }
        let mut selected = self
            .catalog
            .concrete_interface_implementation(
                &interface,
                &receiver,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 100_000,
                    max_depth: 64,
                },
                &self.options.cancel,
            )
            .map_err(|_| invalid())?;
        if selected.is_none() && !receiver.is_concrete() {
            selected = self.implementation_candidate(&required.receiver, &required.interface)?;
        }
        let selection = if let Some((declaration, arguments)) = selected {
            let evidence = self.implementation_evidence(&declaration, &arguments, span)?;
            self.record_interface(&declaration, &arguments, span)?;
            ConstructionSelection::Declared {
                implementation: InterfaceTableApplication {
                    key: declaration.into(),
                    arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
                },
                operations: evidence.operations,
                constructions: evidence.constructions,
            }
        } else if self.catalog.intrinsic_implementation(
            &interface,
            &receiver,
            &Default::default(),
            &self.options.cancel,
        ) {
            let key = self.intrinsic_interface_bridge(&receiver, &interface, span)?;
            ConstructionSelection::Declared {
                implementation: InterfaceTableApplication {
                    key,
                    arguments: vec![],
                },
                operations: vec![],
                constructions: vec![],
            }
        } else if !receiver.is_concrete() {
            ConstructionSelection::Forward
        } else {
            return Err(invalid());
        };
        Ok(ConstructionWitness {
            requirement: required,
            selection,
        })
    }
}
