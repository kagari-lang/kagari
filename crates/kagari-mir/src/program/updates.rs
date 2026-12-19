//! Publication evidence is produced explicitly, then checked against immutable MIR.
mod canonical;
mod context;
pub mod edges;
pub mod planning;
use crate::program::updates::{canonical::Rows, context::Context};
#[cfg(test)]
pub(crate) mod fixtures;
mod inventory;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn empty() -> EditableEvidence {
    EditableEvidence {
        listings: Vec::new(),
        publication: UpdateEvidence {
            reloadable: true,
            source_manifest: None,
            sources: vec![],
            bodies: vec![],
            initializers: vec![],
            targets: vec![],
            selections: vec![],
        },
    }
}

use crate::function::MirModule;
use indexmap::IndexSet;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    source::manifest::SourceManifest,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, CanonicalInstruction, InitializerCode,
        SourceRecord, StaticInitializer, UpdateError, UpdateEvidence, admission,
        demands::DemandBody,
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

/// Exact normalized rows belong only to the editable input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditableEvidence {
    pub publication: UpdateEvidence,
    pub listings: Vec<Vec<CanonicalInstruction>>,
}

/// A source producer may append obligations without changing pre-existing
/// indices, origins, ownership or initializer recipes.
pub struct Completion<'a>(pub(super) &'a mut UpdateEvidence);

impl Completion<'_> {
    pub fn manifest(&mut self, manifest: SourceManifest) {
        self.0.source_manifest = Some(manifest);
    }

    pub fn select(&mut self, call: CallRequirement) {
        self.0.selections.push(call);
    }

    pub fn extend_calls(
        &mut self,
        mut extra: impl FnMut(&[CallRequirement]) -> Result<Vec<CallRequirement>, UpdateError>,
    ) -> Result<(), UpdateError> {
        for body in &mut self.0.bodies {
            let calls = &mut body.requirement.calls;
            calls.extend(extra(calls)?);
        }
        Ok(())
    }
}

/// Capture independently editable evidence for the given complete executable.
pub fn build(
    modules: &[MirModule],
    inputs: EvidenceInputs,
    cancel: &CancellationToken,
) -> Result<EditableEvidence, UpdateError> {
    let modules = modules.iter().collect::<Vec<_>>();
    let context = Context::new(&modules, cancel)?;
    let mut listings = Vec::new();
    let mut publication = capture(&context, inputs, &[], Vec::new(), Some(&mut listings))?;
    admit_generated(&context, &mut publication)?;
    Ok(EditableEvidence {
        publication,
        listings,
    })
}

pub(super) fn capture_before_optimization(
    modules: &[MirModule],
    plans: Vec<Vec<DemandBody>>,
    inputs: EvidenceInputs,
    owners: &[(DefinitionId, ConcreteFunctionIdentity)],
    optimize: bool,
    complete: impl FnOnce(&mut Completion<'_>) -> Result<(), UpdateError>,
    cancel: &CancellationToken,
) -> Result<UpdateEvidence, UpdateError> {
    let modules = modules.iter().collect::<Vec<_>>();
    let context = Context::new(&modules, cancel)?;
    let mut evidence = capture(&context, inputs, owners, plans, None)?;
    complete(&mut Completion(&mut evidence))?;
    if !optimize {
        admit_generated(&context, &mut evidence)?;
    }
    Ok(evidence)
}

fn capture(
    context: &Context<'_>,
    inputs: EvidenceInputs,
    associations: &[(DefinitionId, ConcreteFunctionIdentity)],
    plans: Vec<Vec<DemandBody>>,
    mut editable: Option<&mut Vec<Vec<CanonicalInstruction>>>,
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
    let mut plans = plans.into_iter();
    for module in context.modules {
        let mut summaries = plans.next().unwrap_or_default().into_iter();
        for function in &module.functions {
            cancel.check()?;
            let classification = classifications
                .remove(&function.instance)
                .ok_or(UpdateError::InvalidEvidence)?;
            let recipe = function
                .instance
                .enclosing_declaration()
                .is_some_and(|id| id.kind() == Some(DefinitionKind::Static));
            if let Some(summary) = summaries.next() {
                if summary.classification != classification {
                    return Err(UpdateError::InvalidEvidence);
                }
                if !recipe {
                    let mut body = canonical::contract(context, module, function, classification)?;
                    body.requirement = summary.requirement;
                    evidence.bodies.push(body);
                    continue;
                }
            }
            let mut rows = Vec::new();
            let output = (recipe || editable.is_some()).then_some(Rows::Capture(&mut rows));
            let mut body =
                canonical::extract(context, module, function, classification, None, output)?;
            if recipe {
                body.initializer_code = Some(InitializerCode {
                    format: canonical::FORMAT,
                    instructions: if editable.is_some() {
                        rows.clone()
                    } else {
                        mem::take(&mut rows)
                    },
                });
            }
            if let Some(listings) = &mut editable {
                listings.push(rows);
            }
            evidence.bodies.push(body);
        }
    }
    if !classifications.is_empty() {
        return Err(UpdateError::InvalidEvidence);
    }
    associate(
        &mut evidence.sources,
        associations.iter().map(|(id, origin)| (id, origin)).chain(
            evidence
                .bodies
                .iter()
                .filter_map(|body| Some((source(context, body)?, &body.requirement.origin))),
        ),
        cancel,
    )?;
    Ok(evidence)
}

fn associate<'a>(
    sources: &mut [SourceRecord],
    associations: impl Iterator<Item = (&'a DefinitionId, &'a ConcreteFunctionIdentity)>,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    let mut source_indices = HashMap::new();
    let mut owners = HashMap::new();
    for (index, source) in sources.iter().enumerate() {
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
    for (source, origin) in associations {
        cancel.check()?;
        let index = *source_indices
            .get(source)
            .ok_or(UpdateError::InvalidEvidence)?;
        if let Some(previous) = owners.insert(origin, index) {
            if previous != index {
                return Err(UpdateError::InvalidEvidence);
            }
        } else {
            additions.push((index, origin.clone()));
        }
    }
    for (index, body) in additions {
        sources[index].bodies.push(body);
    }
    Ok(())
}

/// Explicit refresh preserves original recipes and call indices.
pub fn refresh(
    modules: &[MirModule],
    previous: &EditableEvidence,
    cancel: &CancellationToken,
) -> Result<EditableEvidence, UpdateError> {
    let mut listings = Vec::new();
    let publication = refresh_borrowed(
        &modules.iter().collect::<Vec<_>>(),
        previous.publication.clone(),
        Some(&mut listings),
        cancel,
    )?;
    Ok(EditableEvidence {
        publication,
        listings,
    })
}

/// Only the editable rows are new. The verified modules and publication
/// still agree on function order, contracts and every call directory.
pub(super) fn editable(
    modules: &[MirModule],
    publication: UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<EditableEvidence, UpdateError> {
    let modules = modules.iter().collect::<Vec<_>>();
    let context = Context::new(&modules, cancel)?;
    let mut listings = Vec::new();
    listings
        .try_reserve(publication.bodies.len())
        .map_err(|_| UpdateError::LimitExceeded)?;
    let functions = modules
        .iter()
        .flat_map(|module| module.functions.iter().map(move |f| (*module, f)));
    for ((module, function), body) in functions.zip(&publication.bodies) {
        cancel.check()?;
        let mut calls = CallDirectory::with_previous(&body.requirement.calls, cancel)?;
        let mut rows = Vec::new();
        canonical::listing(
            &context,
            module,
            function,
            &mut calls,
            Rows::Capture(&mut rows),
        )?;
        listings.push(rows);
    }
    Ok(EditableEvidence {
        publication,
        listings,
    })
}

pub(super) fn refresh_borrowed(
    modules: &[&MirModule],
    mut evidence: UpdateEvidence,
    mut listings: Option<&mut Vec<Vec<CanonicalInstruction>>>,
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
            let mut rows = Vec::new();
            let mut body = canonical::extract(
                &context,
                module,
                function,
                previous.classification.clone(),
                Some(&previous.requirement.calls),
                listings.is_some().then_some(Rows::Capture(&mut rows)),
            )?;
            if let Some(listings) = &mut listings {
                listings.push(rows);
            }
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

pub(super) fn verify(
    modules: &[&MirModule],
    evidence: &UpdateEvidence,
    listings: &[Vec<CanonicalInstruction>],
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    let context = Context::new(modules, cancel)?;
    let index = inventory::collect(&context)?;
    validate(&context, evidence, &index.borrowed())?;
    if index.targets != evidence.targets || listings.len() != evidence.bodies.len() {
        return Err(UpdateError::InvalidEvidence);
    }
    let functions = modules
        .iter()
        .flat_map(|module| module.functions.iter().map(move |f| (*module, f)));
    for (((module, function), declared), rows) in functions.zip(&evidence.bodies).zip(listings) {
        cancel.check()?;
        let actual = canonical::extract(
            &context,
            module,
            function,
            declared.classification.clone(),
            Some(&declared.requirement.calls),
            Some(Rows::Compare(rows)),
        )?;
        if !declared.same_contract(&actual)
            || actual.requirement.calls != declared.requirement.calls
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    Ok(())
}

fn admit_generated(
    context: &Context<'_>,
    evidence: &mut UpdateEvidence,
) -> Result<(), UpdateError> {
    let mut index = inventory::collect(context)?;
    evidence.targets = mem::take(&mut index.targets);
    validate(context, evidence, &index.borrowed())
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
