//! Inventory reconciliation and local evidence validation, shared by extractors.
use crate::{
    call_contracts::construction::evidence::ConstructionSelection,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    updates::{
        BodyClassification, BodyRecord, CallRequirement, CanonicalOperand, CurrentTarget,
        StaticInitializer, UpdateError, UpdateEvidence, shape::LeafShape,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::TyKind;
use std::collections::{HashMap, HashSet};

/// Independent inventories obtained from checked declarations and actual executable
/// placements. Never construct these lists by enumerating the certificate itself.
pub struct Inventory<'a> {
    pub sources: &'a [DefinitionId],
    pub bodies: &'a [ConcreteFunctionIdentity],
    pub targets: &'a [CurrentTarget],
    pub initializers: &'a [StaticInitializer],
    /// Concrete interface applications used by the MIR program.
    pub constructions: &'a [&'a InterfaceTableApplication],
}

/// Reject omitted, duplicated and invented records. Return the checked
/// source owner of each authored body for provenance checks by the extractor.
pub fn validate_inventory<'a>(
    evidence: &'a UpdateEvidence,
    inventory: &Inventory<'_>,
    cancel: &CancellationToken,
) -> Result<HashMap<&'a ConcreteFunctionIdentity, &'a DefinitionId>, UpdateError> {
    let owners = validate_shape(evidence, cancel)?;
    let mut sources = evidence
        .sources
        .iter()
        .map(|source| &source.declaration)
        .collect::<HashSet<_>>();
    if sources.len() != inventory.sources.len() {
        return Err(UpdateError::InvalidEvidence);
    }
    for source in inventory.sources {
        cancel.check()?;
        if !sources.remove(source) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    if evidence.bodies.len() != inventory.bodies.len()
        || inventory
            .bodies
            .iter()
            .zip(&evidence.bodies)
            .any(|(body, record)| *body != record.requirement.origin)
    {
        let supplied = evidence
            .bodies
            .iter()
            .map(|body| &body.requirement.origin)
            .collect::<HashSet<_>>();
        for body in inventory.bodies {
            cancel.check()?;
            if !supplied.contains(body) {
                return Err(UpdateError::MissingBody(body.clone()));
            }
        }
        return Err(UpdateError::InvalidEvidence);
    }
    cancel.check()?;
    if evidence.targets != inventory.targets || evidence.initializers != inventory.initializers {
        return Err(UpdateError::InvalidEvidence);
    }
    validate_selections(&evidence.selections, inventory, cancel)?;
    Ok(owners)
}

/// A candidate can carry an extra boxing demand independent of any surviving
/// caller. Its proof cannot introduce a callable, a table or a nested table.
fn validate_selections(
    selections: &[CallRequirement],
    inventory: &Inventory<'_>,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    if selections.is_empty() {
        return Ok(());
    }
    let mut supplied = HashSet::new();
    for &application in inventory.constructions {
        cancel.check()?;
        application.check_leaf(cancel)?;
        supplied.insert(application);
    }
    let mut seen = HashSet::new();
    for call in selections {
        cancel.check()?;
        call.check_leaf(cancel)?;
        if !seen.insert(call) {
            return Err(UpdateError::InvalidEvidence);
        }
        let root = match call {
            CallRequirement::Construction(root) => root,
            CallRequirement::Direct(_) | CallRequirement::Native(_) => continue,
            CallRequirement::Layout(ty)
                if matches!(ty.kind(), TyKind::Struct(_) | TyKind::Enum(_)) =>
            {
                continue;
            }
            _ => return Err(UpdateError::InvalidEvidence),
        };
        if !matches!(root.selection, ConstructionSelection::Declared { .. }) {
            return Err(UpdateError::InvalidEvidence);
        }
        for witness in root.tree() {
            cancel.check()?;
            if let ConstructionSelection::Declared { implementation, .. } = &witness.selection
                && !supplied.contains(implementation)
            {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    Ok(())
}

/// Compare independently extracted emitted instructions with the declared actual
/// executable, as well as signature/classification and surviving semantic edges.
/// Extra preserved edges are permitted; edge equality alone never proves executable
/// equality. The backend owns opcode/operand vocabulary and local numbering.
pub fn validate_executable_edges(
    declared: &BodyRecord,
    actual: &BodyRecord,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    if !declared.same_contract(actual)
        || declared.actual_instructions.len() != actual.actual_instructions.len()
    {
        return Err(UpdateError::InvalidEvidence);
    }
    if declared.actual_format != actual.actual_format {
        return Err(UpdateError::InvalidEvidence);
    }
    for (expected, extracted) in declared
        .actual_instructions
        .iter()
        .zip(&actual.actual_instructions)
    {
        cancel.check()?;
        if expected != extracted {
            return Err(UpdateError::InvalidEvidence);
        }
        for operand in &extracted.operands {
            if let CanonicalOperand::Call(index) = operand {
                let index = *index as usize;
                let expected = declared
                    .requirement
                    .calls
                    .get(index)
                    .ok_or(UpdateError::InvalidEvidence)?;
                if actual.requirement.calls.get(index) != Some(expected) {
                    return Err(UpdateError::InvalidEvidence);
                }
            }
        }
    }
    Ok(())
}

/// Local bound on individual operand records and independently encoded leaf facts.
pub const MAX_NESTED: usize = 4_096;

fn call_directory_len(length: usize) -> Result<(), UpdateError> {
    if length
        .checked_sub(1)
        .is_some_and(|index| u32::try_from(index).is_err())
    {
        return Err(UpdateError::LimitExceeded);
    }
    Ok(())
}

pub(crate) fn nested(length: usize) -> Result<(), UpdateError> {
    if length > MAX_NESTED {
        Err(UpdateError::LimitExceeded)
    } else {
        Ok(())
    }
}

pub(super) fn validate_shape<'a>(
    evidence: &'a UpdateEvidence,
    cancel: &CancellationToken,
) -> Result<HashMap<&'a ConcreteFunctionIdentity, &'a DefinitionId>, UpdateError> {
    cancel.check()?;
    if let Some(manifest) = &evidence.source_manifest {
        manifest.validate(cancel)?;
        let declarations = manifest
            .declarations
            .iter()
            .map(|record| record.declaration.clone())
            .collect::<HashSet<_>>();
        for source in &evidence.sources {
            cancel.check()?;
            if !declarations.contains(&source.declaration) {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    for source in &evidence.sources {
        cancel.check()?;
        call_directory_len(source.calls.len())?;
        for call in &source.calls {
            call.check_leaf(cancel)?;
        }
        for operand in &source.inputs {
            cancel.check()?;
            operand_valid(operand, source.calls.len(), cancel)?;
        }
    }
    let mut body_ids = HashMap::new();
    // A compiler inventory preserves every lexical initializer body.
    // Compact obtains all of them from the executable instead.
    let mut preserved = None;
    for body in &evidence.bodies {
        cancel.check()?;
        body.requirement.origin.check_leaf(cancel)?;
        match &body.classification {
            BodyClassification::Closure(key)
            | BodyClassification::Async(key)
            | BodyClassification::Resume(key)
            | BodyClassification::Adapter(key)
            | BodyClassification::IntrinsicAdapter(key) => key.check_leaf(cancel)?,
            BodyClassification::Named(_) | BodyClassification::StaticInitializer(_) => {}
        }
        if !body.classification.matches_key(&body.requirement.origin)
            || body_ids.insert(&body.requirement.origin, body).is_some()
        {
            return Err(UpdateError::InvalidEvidence);
        }
        nested(body.captures.len())?;
        call_directory_len(body.requirement.calls.len())?;
        for call in &body.requirement.calls {
            call.check_leaf(cancel)?;
        }
        for capture in &body.captures {
            capture.check_leaf(cancel)?;
        }
        body.signature.check_leaf(cancel)?;
        let owned = body.belongs_to_initializer();
        if owned
            && preserved
                .replace(body.initializer_code.is_some())
                .is_some_and(|has_code| has_code != body.initializer_code.is_some())
        {
            return Err(UpdateError::InvalidEvidence);
        }
        match &body.initializer_code {
            Some(recipe) if owned && !recipe.instructions.is_empty() => {}
            None => {}
            _ => return Err(UpdateError::InvalidEvidence),
        }
        for instruction in body.instruction_streams().flatten() {
            cancel.check()?;
            nested(instruction.operands.len())?;
            for operand in &instruction.operands {
                operand_valid(operand, body.requirement.calls.len(), cancel)?;
            }
        }
    }
    let mut targets = HashSet::new();
    let mut slots = HashSet::new();
    for target in &evidence.targets {
        cancel.check()?;
        target.application.check_leaf(cancel)?;
        target.body.check_leaf(cancel)?;
        if !targets.insert(&target.application) || !slots.insert((target.module, target.function)) {
            return Err(UpdateError::InvalidEvidence);
        }
        let body = body_ids
            .get(&target.body)
            .ok_or_else(|| UpdateError::MissingBody(target.body.clone()))?;
        if !matches!(&body.classification, BodyClassification::Named(id) if id == &target.application.declaration)
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let source_ids: HashMap<_, _> = evidence
        .sources
        .iter()
        .map(|source| (source.declaration.clone(), source))
        .collect();
    if source_ids.len() != evidence.sources.len() {
        return Err(UpdateError::InvalidEvidence);
    }
    let mut owners = HashMap::new();
    for source in &evidence.sources {
        for body in &source.bodies {
            cancel.check()?;
            body.check_leaf(cancel)?;
            if !body_ids.contains_key(body) {
                return Err(UpdateError::MissingBody(body.clone()));
            }
            if owners.insert(body, &source.declaration).is_some() {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    let mut initializers = HashSet::new();
    for initializer in &evidence.initializers {
        cancel.check()?;
        if !initializers.insert(initializer.declaration.clone())
            || !source_ids.contains_key(&initializer.declaration)
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let mut recipes = HashSet::new();
    for body in &evidence.bodies {
        cancel.check()?;
        if body.belongs_to_initializer() {
            let owner = owners
                .get(&body.requirement.origin)
                .ok_or(UpdateError::InvalidEvidence)?;
            let source = source_ids.get(*owner).ok_or(UpdateError::InvalidEvidence)?;
            if !initializers.contains(*owner)
                || (body.initializer_code.is_some() && source.tokens.is_empty())
                || (source.tokens.is_empty()
                    && (!source.inputs.is_empty() || !source.calls.is_empty()))
            {
                return Err(UpdateError::InvalidEvidence);
            }
        }
        match &body.classification {
            BodyClassification::StaticInitializer(declaration) => {
                if !initializers.contains(declaration)
                    || owners.get(&body.requirement.origin).copied() != Some(declaration)
                {
                    return Err(UpdateError::InvalidEvidence);
                }
                recipes.insert(declaration.clone());
            }
            BodyClassification::Closure(parent)
            | BodyClassification::Async(parent)
            | BodyClassification::Resume(parent)
            | BodyClassification::Adapter(parent) => {
                if !body_ids.contains_key(parent) {
                    return Err(UpdateError::MissingBody(parent.clone()));
                }
                if let Some(owner) = owners.get(&body.requirement.origin)
                    && owners.get(parent) != Some(owner)
                {
                    return Err(UpdateError::InvalidEvidence);
                }
            }
            BodyClassification::Named(_) | BodyClassification::IntrinsicAdapter(_) => {}
        }
    }
    if recipes != initializers {
        return Err(UpdateError::InvalidEvidence);
    }
    Ok(owners)
}

fn operand_valid(
    operand: &CanonicalOperand,
    calls: usize,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    match operand {
        CanonicalOperand::Call(index) if *index as usize >= calls => {
            Err(UpdateError::InvalidEvidence)
        }
        CanonicalOperand::Type(ty) => ty.check_leaf(cancel),
        CanonicalOperand::Application(application) => application.check_leaf(cancel),
        CanonicalOperand::Table(application) => application.check_leaf(cancel),
        CanonicalOperand::Bytes(bytes) => nested(bytes.len()),
        _ => Ok(()),
    }
}
