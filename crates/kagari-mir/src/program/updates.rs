//! Publication evidence is produced explicitly, then checked against immutable MIR.
mod canonical;
mod context;
pub mod edges;
use crate::program::updates::context::Context;
#[cfg(test)]
pub(crate) mod fixtures;
mod inventory;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn empty() -> UpdateEvidence {
    UpdateEvidence {
        reloadable: true,
        source_manifest: None,
        sources: vec![],
        bodies: vec![],
        initializers: vec![],
        targets: vec![],
        selections: vec![],
    }
}

use crate::function::MirModule;
use indexmap::IndexSet;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, InitializerCode, SourceRecord,
        StaticInitializer, UpdateError, UpdateEvidence, admission,
    },
};
use std::{collections::HashMap, mem};

/// Checked source templates and explicit compiler instance classifications.
/// Call before optimization; source-free producers must supply the same contracts.
pub struct EvidenceInputs {
    pub sources: Vec<SourceRecord>,
    pub initializers: Vec<StaticInitializer>,
    pub selections: Vec<CallRequirement>,
    pub classifications: HashMap<ConcreteFunctionIdentity, BodyClassification>,
}

/// Capture independently editable evidence for the given complete executable.
pub fn build(
    modules: &[MirModule],
    inputs: EvidenceInputs,
    cancel: &CancellationToken,
) -> Result<UpdateEvidence, UpdateError> {
    let modules = modules.iter().collect::<Vec<_>>();
    let context = Context::new(&modules, cancel)?;
    let mut evidence = capture(&context, inputs, true)?;
    admit_generated(&context, &mut evidence)?;
    Ok(evidence)
}

pub(super) fn capture_before_optimization(
    modules: &[MirModule],
    inputs: EvidenceInputs,
    cancel: &CancellationToken,
) -> Result<UpdateEvidence, UpdateError> {
    let modules = modules.iter().collect::<Vec<_>>();
    let context = Context::new(&modules, cancel)?;
    capture(&context, inputs, false)
}

fn capture(
    context: &Context<'_>,
    inputs: EvidenceInputs,
    actual: bool,
) -> Result<UpdateEvidence, UpdateError> {
    let cancel = context.cancel;
    let mut evidence = UpdateEvidence {
        reloadable: true,
        source_manifest: None,
        sources: inputs.sources,
        bodies: vec![],
        initializers: inputs.initializers,
        targets: vec![],
        selections: inputs.selections,
    };
    let mut classifications = inputs.classifications;
    for module in context.modules {
        for function in &module.functions {
            cancel.check()?;
            let classification = classifications
                .remove(&function.instance)
                .ok_or(UpdateError::InvalidEvidence)?;
            let mut body =
                canonical::extract(context, module, function, classification, None, actual)?;
            if body.belongs_to_initializer() {
                let instructions = if actual {
                    body.actual_instructions.clone()
                } else {
                    mem::take(&mut body.actual_instructions)
                };
                body.initializer_code = Some(InitializerCode {
                    format: body.actual_format,
                    instructions,
                });
            }
            evidence.bodies.push(body);
        }
    }
    if !classifications.is_empty() {
        return Err(UpdateError::InvalidEvidence);
    }
    let mut source_indices = HashMap::new();
    let mut owners = HashMap::new();
    for (index, source) in evidence.sources.iter().enumerate() {
        cancel.check()?;
        if source_indices.insert(&source.declaration, index).is_some() {
            return Err(UpdateError::InvalidEvidence);
        }
        for body in &source.bodies {
            cancel.check()?;
            if owners.insert(body, index).is_some() {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    let mut additions = Vec::new();
    for body in &evidence.bodies {
        cancel.check()?;
        let Some(source) = source(context, body) else {
            continue;
        };
        let index = *source_indices
            .get(source)
            .ok_or(UpdateError::InvalidEvidence)?;
        let origin = &body.requirement.origin;
        if let Some(previous) = owners.insert(origin, index) {
            if previous != index {
                return Err(UpdateError::InvalidEvidence);
            }
        } else {
            additions.push((index, origin.clone()));
        }
    }
    for (index, body) in additions {
        evidence.sources[index].bodies.push(body);
    }
    Ok(evidence)
}

/// Rebuild emitted MIR while retaining pre-optimization edges and exact static recipes.
pub fn refresh(
    modules: &[MirModule],
    previous: &UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<UpdateEvidence, UpdateError> {
    refresh_borrowed(
        &modules.iter().collect::<Vec<_>>(),
        previous.clone(),
        cancel,
    )
}

pub(super) fn refresh_borrowed(
    modules: &[&MirModule],
    mut evidence: UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<UpdateEvidence, UpdateError> {
    let context = Context::new(modules, cancel)?;
    let mut declared = HashMap::new();
    for body in mem::take(&mut evidence.bodies) {
        cancel.check()?;
        if declared
            .insert(body.requirement.origin.clone(), body)
            .is_some()
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    for module in modules {
        for function in &module.functions {
            cancel.check()?;
            let previous = declared
                .remove(&function.instance)
                .ok_or_else(|| UpdateError::MissingBody(function.instance.clone()))?;
            let mut body = canonical::extract(
                &context,
                module,
                function,
                previous.classification.clone(),
                Some(&previous.requirement.calls),
                true,
            )?;
            if !previous.same_contract(&body) {
                return Err(UpdateError::InvalidEvidence);
            }
            body.initializer_code = previous.initializer_code;
            evidence.bodies.push(body);
        }
    }
    if !declared.is_empty() {
        return Err(UpdateError::InvalidEvidence);
    }
    admit_generated(&context, &mut evidence)?;
    Ok(evidence)
}

pub(crate) fn verify(
    modules: &[&MirModule],
    evidence: &UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    let context = Context::new(modules, cancel)?;
    let index = inventory::collect(&context)?;
    validate(&context, evidence, &index.borrowed())?;
    let functions = modules
        .iter()
        .flat_map(|module| module.functions.iter().map(move |f| (*module, f)));
    for ((module, function), declared) in functions.zip(&evidence.bodies) {
        cancel.check()?;
        let actual = canonical::extract(
            &context,
            module,
            function,
            declared.classification.clone(),
            Some(&declared.requirement.calls),
            true,
        )?;
        admission::validate_executable_edges(declared, &actual, cancel)?;
    }
    Ok(())
}

fn admit_generated(
    context: &Context<'_>,
    evidence: &mut UpdateEvidence,
) -> Result<(), UpdateError> {
    let mut index = inventory::collect(context)?;
    mem::swap(&mut index.targets, &mut evidence.targets);
    let mut inventory = index.borrowed();
    inventory.targets = &evidence.targets;
    validate(context, evidence, &inventory)
}

fn validate(
    context: &Context<'_>,
    evidence: &UpdateEvidence,
    inventory: &admission::Inventory<'_>,
) -> Result<(), UpdateError> {
    let owners = admission::validate_inventory(evidence, inventory, context.cancel)?;
    for body in &evidence.bodies {
        context.cancel.check()?;
        if let Some(source) = source(context, body)
            && owners.get(&body.requirement.origin).copied() != Some(source)
        {
            return Err(UpdateError::InvalidEvidence);
        }
        if body.belongs_to_initializer() && body.initializer_code.is_none() {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    Ok(())
}

fn source<'a>(context: &'a Context<'_>, body: &'a BodyRecord) -> Option<&'a DefinitionId> {
    match &body.classification {
        BodyClassification::Named(id) => Some(context.source(id)),
        BodyClassification::StaticInitializer(id) => Some(id),
        _ => None,
    }
}

/// First-use order is also the order of the serialized call directory.
#[derive(Default)]
struct CallDirectory(IndexSet<CallRequirement>);

impl CallDirectory {
    fn with_previous(
        previous: &[CallRequirement],
        cancel: &CancellationToken,
    ) -> Result<Self, UpdateError> {
        let mut directory = Self::default();
        directory
            .0
            .try_reserve(previous.len())
            .map_err(|_| UpdateError::LimitExceeded)?;
        for requirement in previous {
            cancel.check()?;
            if !directory.0.insert(requirement.clone()) {
                return Err(UpdateError::InvalidEvidence);
            }
        }
        Ok(directory)
    }

    fn insert(&mut self, requirement: CallRequirement) -> Result<u32, UpdateError> {
        if let Some(index) = self.0.get_index_of(&requirement) {
            return u32::try_from(index).map_err(|_| UpdateError::LimitExceeded);
        }
        let index = u32::try_from(self.0.len()).map_err(|_| UpdateError::LimitExceeded)?;
        self.0
            .try_reserve(1)
            .map_err(|_| UpdateError::LimitExceeded)?;
        self.0.insert(requirement);
        Ok(index)
    }

    fn into_calls(self) -> Vec<CallRequirement> {
        self.0.into_iter().collect()
    }
}
