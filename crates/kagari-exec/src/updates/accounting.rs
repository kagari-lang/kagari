//! Work limits for MIR extraction. Traverse the actual data without building a
//! delivery record. Fixed logical sizes make the limits independent of the host.
use super::{
    BodyClassification, CallRequirement, CanonicalOperand, UpdateEvidence,
    admission::nested,
    limits::{Budget, MAX_APPLICATIONS, UpdateError},
    shape::LeafShape,
};
use crate::exec_types::InterfaceTableApplication;
use kagari_base::identity::references::{DefinitionReferenceError, DefinitionReferences};

fn identities(
    value: &impl DefinitionReferences,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    let cancel = budget.cancel;
    value.visit_definition_ids(
        &mut |_| {
            budget.visit().map_err(|error| match error {
                UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
                _ => DefinitionReferenceError::LimitExceeded,
            })
        },
        cancel,
    )?;
    Ok(())
}

fn item_call(value: &CallRequirement, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    budget.records(1)?;
    match value {
        CallRequirement::Direct(id) | CallRequirement::RetainedBody(id) => id.check_leaf(budget),
        CallRequirement::Interface(call) => call.check_leaf(budget),
        CallRequirement::Native(witness) => witness.import.check_leaf(budget),
        CallRequirement::Operation(operation) => operation.check_leaf(budget),
        CallRequirement::Construction(witness) => witness.check_leaf(budget),
        CallRequirement::Layout(ty) => ty.check_leaf(budget),
        CallRequirement::Unknown(_) => Ok(()),
    }
}

pub(super) fn account_call(
    value: &CallRequirement,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    budget.measure(|budget| {
        item_call(value, budget)?;
        identities(value, budget)
    })
}

pub(super) fn account_construction_request(
    value: &InterfaceTableApplication,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    budget.measure(|budget| {
        budget.records(1)?;
        value.check_leaf(budget)?;
        identities(value, budget)
    })
}

fn operands(values: &[CanonicalOperand], budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    budget.records(values.len())?;
    for operand in values {
        budget.check()?;
        match operand {
            CanonicalOperand::Type(ty) => ty.check_leaf(budget)?,
            CanonicalOperand::Application(value) => value.check_leaf(budget)?,
            CanonicalOperand::Table(value) => value.check_leaf(budget)?,
            CanonicalOperand::Bytes(bytes) => {
                nested(bytes.len())?;
                budget.bytes(bytes.len())?;
            }
            CanonicalOperand::Local(_)
            | CanonicalOperand::Block(_)
            | CanonicalOperand::Call(_)
            | CanonicalOperand::Representation(_)
            | CanonicalOperand::Unsigned(_)
            | CanonicalOperand::Signed(_)
            | CanonicalOperand::Declaration(_) => {}
        }
    }
    Ok(())
}

pub(super) fn measure(value: &UpdateEvidence, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    if value.bodies.len() > MAX_APPLICATIONS || value.targets.len() > MAX_APPLICATIONS {
        return Err(UpdateError::LimitExceeded);
    }
    if let Some(manifest) = &value.source_manifest {
        manifest.validate_limits(budget.cancel)?;
        budget.records(manifest.documents.len() + manifest.declarations.len())?;
        for doc in &manifest.documents {
            budget.bytes(doc.uri.len())?;
            budget.records(doc.modules.len())?;
        }
    }
    budget.records(value.sources.len())?;
    for source in &value.sources {
        budget.records(source.tokens.len())?;
        for token in &source.tokens {
            budget.bytes(token.text.len())?;
        }
        nested(source.calls.len())?;
        nested(source.bodies.len())?;
        operands(&source.inputs, budget)?;
        for key in &source.bodies {
            key.check_leaf(budget)?;
        }
        for call in &source.calls {
            item_call(call, budget)?;
        }
    }
    for body in &value.bodies {
        budget.records(1)?;
        body.requirement.origin.check_leaf(budget)?;
        match &body.classification {
            BodyClassification::Closure(key)
            | BodyClassification::Resume(key)
            | BodyClassification::Async(key)
            | BodyClassification::IntrinsicAdapter(key)
            | BodyClassification::Adapter(key) => key.check_leaf(budget)?,
            BodyClassification::Named(_) | BodyClassification::StaticInitializer(_) => {}
        }
        nested(body.requirement.calls.len())?;
        nested(body.captures.len())?;
        for call in &body.requirement.calls {
            item_call(call, budget)?;
        }
        for capture in &body.captures {
            capture.check_leaf(budget)?;
        }
        body.signature.check_leaf(budget)?;
        for stream in body.instruction_streams() {
            budget.records(stream.len())?;
            for op in stream {
                nested(op.operands.len())?;
                operands(&op.operands, budget)?;
            }
        }
    }
    budget.records(value.initializers.len())?;
    for target in &value.targets {
        budget.records(1)?;
        target.application.check_leaf(budget)?;
        target.body.check_leaf(budget)?;
    }
    for call in &value.selections {
        item_call(call, budget)?;
    }
    identities(value, budget)
}
