//! Traverse references and normalize semantic implementation owners for reload.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use crate::native_import::callables::NativeCallableApplication;
use crate::updates::{
    BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
    CanonicalOperand, CurrentTarget, DemandEnvelope, DemandRequests, InitializerCode,
    NativeWitness, SourceRecord, StaticInitializer, UpdateEvidence,
    admission::nested,
    limits::{Budget, Limits, MAX_APPLICATIONS, UpdateError},
};
use crate::{
    call_contracts::{
        construction::evidence::ConstructionWitness, interface::InterfaceCallContract,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::NativeImport,
    source::manifest::SourceManifest,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_types::{callable::Signature, ty::Ty};

trait Value: Sized {
    fn visit_value(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError>;

    fn map_value(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError>;
}

macro_rules! delegate {
    ($($ty:ty),*) => { $(
        impl Value for $ty {
            fn visit_value(&self, visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>, cancel: &CancellationToken) -> Result<(), DefinitionReferenceError> {
                self.visit_definition_ids(visit, cancel)
            }

            fn map_value(&self, mapper: &mut DefinitionNormalization<'_>) -> Result<Self, DefinitionReferenceError> {
                self.normalize_definitions(mapper)
            }
        }
    )* };
}

delegate!(
    SourceManifest,
    DemandRequests,
    Ty,
    Signature,
    ConcreteFunctionIdentity,
    InterfaceTableApplication,
    InterfaceCallContract,
    NativeImport,
    NativeWitness,
    NativeCallableApplication,
    ConstructionWitness,
    UpdateEvidence,
    SourceRecord,
    BodyRecord,
    InitializerCode,
    BodyRequirement,
    CanonicalInstruction,
    StaticInitializer,
    CurrentTarget,
    DemandEnvelope,
    BodyClassification,
    CanonicalOperand,
    CallRequirement
);

impl Value for DefinitionId {
    fn visit_value(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(self)
    }

    fn map_value(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.reference(self)
    }
}

impl<T: Value> Value for Vec<T> {
    fn visit_value(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if self.len() > 1_000_000 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        for value in self {
            check_cancel(cancel)?;
            value.visit_value(visit, cancel)?;
        }
        Ok(())
    }

    fn map_value(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        if self.len() > 1_000_000 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        self.iter().map(|value| value.map_value(mapper)).collect()
    }
}

impl<T: Value> Value for Option<T> {
    fn visit_value(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if let Some(value) = self {
            value.visit_value(visit, cancel)?;
        }
        Ok(())
    }

    fn map_value(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        self.as_ref()
            .map(|value| value.map_value(mapper))
            .transpose()
    }
}

impl<T: Value> Value for Box<T> {
    fn visit_value(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.as_ref().visit_value(visit, cancel)
    }

    fn map_value(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Box::new(self.as_ref().map_value(mapper)?))
    }
}

fn guard_error(error: UpdateError) -> DefinitionReferenceError {
    match error {
        UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
        _ => DefinitionReferenceError::LimitExceeded,
    }
}

fn evidence_guard(
    value: &UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    if let Some(manifest) = &value.source_manifest {
        manifest.validate_limits(cancel)?;
    }
    let mut budget = Budget::new(Limits::default(), cancel).map_err(guard_error)?;
    if value.bodies.len() > MAX_APPLICATIONS || value.targets.len() > MAX_APPLICATIONS {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    for count in [
        value.sources.len(),
        value.bodies.len(),
        value.initializers.len(),
        value.targets.len(),
        value.selections.len(),
    ] {
        budget.records(count).map_err(guard_error)?;
    }
    for source in &value.sources {
        source_plain(source, &mut budget).map_err(guard_error)?;
    }
    for body in &value.bodies {
        body_plain(body, &mut budget).map_err(guard_error)?;
    }
    Ok(())
}

fn source_guard(
    value: &SourceRecord,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    source_plain(
        value,
        &mut Budget::new(Limits::default(), cancel).map_err(guard_error)?,
    )
    .map_err(guard_error)
}

fn body_guard(
    value: &BodyRecord,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    body_plain(
        value,
        &mut Budget::new(Limits::default(), cancel).map_err(guard_error)?,
    )
    .map_err(guard_error)
}

fn source_plain(value: &SourceRecord, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    budget.records(value.tokens.len())?;
    budget.records(value.inputs.len())?;
    nested(value.calls.len())?;
    nested(value.bodies.len())?;
    for token in &value.tokens {
        budget.bytes(token.text.len())?;
    }
    for operand in &value.inputs {
        operand_plain(operand, budget)?;
    }
    Ok(())
}

fn body_plain(value: &BodyRecord, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    for stream in value.instruction_streams() {
        budget.records(stream.len())?;
    }
    nested(value.requirement.calls.len())?;
    for instruction in value.instruction_streams().flatten() {
        nested(instruction.operands.len())?;
        budget.records(instruction.operands.len())?;
        for operand in &instruction.operands {
            operand_plain(operand, budget)?;
        }
    }
    Ok(())
}

fn operand_plain(value: &CanonicalOperand, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    budget.check()?;
    if let CanonicalOperand::Bytes(bytes) = value {
        nested(bytes.len())?;
        budget.bytes(bytes.len())?;
    }
    Ok(())
}

macro_rules! record {
    ($name:ident { $($mapped:ident),* ; $($plain:ident),* } $(guard $guard:ident)?) => {
        impl DefinitionReferences for $name {
            fn visit_definition_ids(
                &self,
                visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
                cancel: &CancellationToken,
            ) -> Result<(), DefinitionReferenceError> {
                check_cancel(cancel)?;
                $($guard(self, cancel)?;)?
                $(self.$mapped.visit_value(visit, cancel)?;)*
                Ok(())
            }
        }

        impl NormalizeDefinitions for $name {
            fn normalize_definitions(&self, mapper: &mut DefinitionNormalization<'_>) -> Result<Self, DefinitionReferenceError> {
                mapper.check()?;
                $($guard(self, mapper.cancellation())?;)?
                Ok(Self {
                    $($mapped: self.$mapped.map_value(mapper)?,)*
                    $($plain: self.$plain.clone(),)*
                })
            }
        }
    };
}

macro_rules! variants {
    ($name:ident { $($mapped:ident),* ; $($plain:ident),* }) => {
        impl DefinitionReferences for $name {
            fn visit_definition_ids(
                &self,
                visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
                cancel: &CancellationToken,
            ) -> Result<(), DefinitionReferenceError> {
                check_cancel(cancel)?;
                match self {
                    $(Self::$mapped(value) => value.visit_value(visit, cancel),)*
                    $(Self::$plain(_) => Ok(()),)*
                }
            }
        }

        impl NormalizeDefinitions for $name {
            fn normalize_definitions(&self, mapper: &mut DefinitionNormalization<'_>) -> Result<Self, DefinitionReferenceError> {
                mapper.check()?;
                Ok(match self {
                    $(Self::$mapped(value) => Self::$mapped(value.map_value(mapper)?),)*
                    $(Self::$plain(value) => Self::$plain(value.clone()),)*
                })
            }
        }
    };
}

record!(UpdateEvidence { source_manifest, sources, bodies, initializers, targets, selections; reloadable } guard evidence_guard);
record!(SourceRecord { declaration, inputs, calls, bodies; tokens } guard source_guard);

record!(BodyRecord { requirement, classification, signature, captures, initializer_code, actual_instructions; actual_format } guard body_guard);

record!(InitializerCode { instructions; format });
record!(BodyRequirement { origin, calls; });
record!(CanonicalInstruction { operands; opcode });
record!(StaticInitializer { declaration; });
record!(CurrentTarget { application, body; module, function });
record!(DemandEnvelope { requirements; });
record!(DemandRequests { functions, native_witnesses, constructions, layouts; });

impl DefinitionReferences for NativeWitness {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let root = DefinitionId::root(self.importer.clone())
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        visit(&root)?;
        self.import.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for NativeWitness {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        let root = DefinitionId::root(self.importer.clone())
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        let root = mapper.reference(&root)?;
        if !root.is_root() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        Ok(Self::new(
            root.module(),
            self.import.normalize_definitions(mapper)?,
        ))
    }
}
variants!(BodyClassification { Named, Closure, Async, Resume, Adapter, StaticInitializer, IntrinsicAdapter; });
variants!(CanonicalOperand { Declaration, Type, Application, Table; Local, Block, Representation, Unsigned, Signed, Bytes, Call });
variants!(CallRequirement { Direct, Interface, RetainedBody, Native, Operation, Construction, Layout; Unknown });
