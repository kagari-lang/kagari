//! Inventory reconciliation and local evidence validation, shared by extractors.
mod semantic;
use crate::{
    call_contracts::construction::evidence::ConstructionSelection,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, proofs::ProofCatalog},
    native_import::NativeImport,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, CanonicalOperand, CurrentTarget,
        StaticInitializer, UpdateEvidence,
        limits::{Budget, MAX_APPLICATIONS, MAX_NESTED, UpdateError},
        wire::{UpdateEvidenceRecord, shape::LeafShape},
    },
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
};

/// Independent inventories obtained from checked declarations and actual executable
/// placements. Never construct these lists by enumerating the certificate itself.
pub struct Inventory<'a> {
    pub sources: &'a [DefinitionId],
    pub bodies: &'a [ConcreteFunctionIdentity],
    pub targets: &'a [CurrentTarget],
    pub initializers: &'a [StaticInitializer],
    /// Checked MIR applications or physical supplier tables in delivered code.
    pub constructions: &'a [&'a InterfaceTableApplication],
}

/// Reject omitted, duplicated and invented records, then charge the complete wire
/// representation. This does not authenticate source text or installed native code.
pub fn validate_inventory(
    evidence: &UpdateEvidence,
    inventory: &Inventory<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    validate_inventory_and_commit(evidence, inventory, budget, None)
}

/// The same inventory checks and charges as [`validate_inventory`]. A delivery
/// reader can reconcile the independently projected instructions with the
/// producer's commitment during the accounting walk.
pub fn validate_inventory_and_commit(
    evidence: &UpdateEvidence,
    inventory: &Inventory<'_>,
    budget: &mut Budget<'_>,
    commitment: Option<&mut dyn Write>,
) -> Result<(), UpdateError> {
    validate_shape(evidence, budget)?;
    let mut sources = HashSet::new();
    for source in &evidence.sources {
        budget.visit()?;
        if !sources.insert(source.declaration.clone()) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    if sources.len() != inventory.sources.len() {
        return Err(UpdateError::InvalidEvidence);
    }
    for source in inventory.sources {
        budget.visit()?;
        if !sources.remove(source) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let mut bodies = HashSet::new();
    for body in &evidence.bodies {
        budget.visit()?;
        if !bodies.insert(&body.requirement.origin) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    for body in inventory.bodies {
        budget.visit()?;
        budget.key(body)?;
        if !bodies.remove(body) {
            return Err(UpdateError::MissingBody(body.clone()));
        }
    }
    if !bodies.is_empty()
        || evidence.bodies.len() != inventory.bodies.len()
        || evidence.targets != inventory.targets
        || evidence.initializers != inventory.initializers
    {
        return Err(UpdateError::InvalidEvidence);
    }
    validate_selections(&evidence.selections, inventory, budget)?;
    UpdateEvidenceRecord::account(evidence, budget, commitment)
}

/// A candidate can carry an extra boxing demand independent of any surviving
/// caller. Its proof cannot introduce a callable, a table or a nested table.
fn validate_selections(
    selections: &[CallRequirement],
    inventory: &Inventory<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    if selections.is_empty() {
        return Ok(());
    }
    let mut supplied = HashSet::new();
    for &application in inventory.constructions {
        budget.visit()?;
        application.check_leaf(budget)?;
        supplied.insert(application);
    }
    let mut seen = HashSet::new();
    for call in selections {
        budget.visit()?;
        let CallRequirement::Construction(root) = call else {
            return Err(UpdateError::InvalidEvidence);
        };
        root.check_leaf(budget)?;
        if !matches!(root.selection, ConstructionSelection::Declared { .. }) || !seen.insert(root) {
            return Err(UpdateError::InvalidEvidence);
        }
        for witness in root.tree() {
            budget.visit()?;
            if let ConstructionSelection::Declared { implementation, .. } = &witness.selection
                && !supplied.contains(implementation)
            {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    Ok(())
}

/// Validate signature scopes and every executable semantic call/witness using the
/// existing linked proof catalog. Source templates remain the checked collector's
/// responsibility; independent inventory reconciliation is also mandatory.
/// `direct_declarations` must come from checked named callable records and
/// verified inherited method records, not from call edges or materialized targets.
/// `native_imports` must enumerate the actual executable native-import inventory,
/// paired with the module that installed each import, including applications used
/// only through function values. Every variant is checked against its registered
/// declaration; explicit native edges must retain an exact importer-owned import.
pub fn validate_semantics<'a>(
    evidence: &'a UpdateEvidence,
    direct_declarations: &HashSet<DefinitionId>,
    native_imports: impl IntoIterator<Item = (&'a ModuleIdentity, &'a NativeImport)>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    semantic::validate(
        evidence,
        direct_declarations,
        native_imports,
        catalog,
        budget,
    )
}

/// Compare independently extracted emitted instructions with the declared actual
/// executable, as well as signature/classification and surviving semantic edges.
/// Extra preserved edges are permitted; edge equality alone never proves executable
/// equality. The backend owns opcode/operand vocabulary and local numbering.
pub fn validate_executable_edges(
    declared: &BodyRecord,
    actual: &BodyRecord,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    if !declared.same_contract(actual)
        || declared.actual_instructions.len() != actual.actual_instructions.len()
    {
        return Err(UpdateError::InvalidEvidence);
    }
    compare_edges(declared, actual, true, budget)
}

/// Validate the surviving calls and retained contract of a projected body.
/// This does not establish equality of the projected signature, captures or
/// instructions. Delivery must reconcile the producer's commitment over the
/// complete canonical evidence before publishing any of these fields.
pub fn validate_projected_edges(
    declared: &BodyRecord,
    actual: &BodyRecord,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    if declared.requirement.origin != actual.requirement.origin
        || declared.classification != actual.classification
        || !declared.signature.params.is_empty()
        || declared.signature.result != actual.signature.result
        || !declared.captures.is_empty()
        || !declared.actual_instructions.is_empty()
    {
        return Err(UpdateError::InvalidEvidence);
    }
    compare_edges(declared, actual, false, budget)
}

fn compare_edges(
    declared: &BodyRecord,
    actual: &BodyRecord,
    compare_instructions: bool,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    if declared.actual_format != actual.actual_format {
        return Err(UpdateError::InvalidEvidence);
    }
    for (index, extracted) in actual.actual_instructions.iter().enumerate() {
        budget.visit()?;
        nested(extracted.operands.len())?;
        if compare_instructions {
            let expected = &declared.actual_instructions[index];
            nested(expected.operands.len())?;
            if expected != extracted {
                return Err(UpdateError::InvalidEvidence);
            }
        }
        for operand in &extracted.operands {
            budget.visit()?;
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
    for call in &actual.requirement.calls {
        let mut found = false;
        for expected in &declared.requirement.calls {
            budget.visit()?;
            if call == expected {
                found = true;
                break;
            }
        }
        if !found {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    Ok(())
}

pub(crate) fn charge_evidence(
    evidence: &UpdateEvidence,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    UpdateEvidenceRecord::account(evidence, budget, None)
}

pub(crate) fn nested(length: usize) -> Result<(), UpdateError> {
    if length > MAX_NESTED {
        Err(UpdateError::LimitExceeded)
    } else {
        Ok(())
    }
}

pub(crate) fn validate_shape(
    evidence: &UpdateEvidence,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    budget.check()?;
    if let Some(manifest) = &evidence.source_manifest {
        manifest.validate(budget.cancel)?;
        let declarations = manifest
            .declarations
            .iter()
            .map(|record| record.declaration.clone())
            .collect::<HashSet<_>>();
        for source in &evidence.sources {
            budget.visit()?;
            if !declarations.contains(&source.declaration) {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    if evidence.bodies.len() > MAX_APPLICATIONS || evidence.targets.len() > MAX_APPLICATIONS {
        return Err(UpdateError::LimitExceeded);
    }
    for source in &evidence.sources {
        budget.visit()?;
        budget.records(source.inputs.len())?;
        nested(source.calls.len())?;
        nested(source.bodies.len())?;
        for operand in &source.inputs {
            budget.visit()?;
            operand_valid(operand, source.calls.len())?;
        }
    }
    let mut body_ids = HashMap::new();
    for body in &evidence.bodies {
        budget.visit()?;
        budget.key(&body.requirement.origin)?;
        match &body.classification {
            BodyClassification::Closure(key)
            | BodyClassification::Async(key)
            | BodyClassification::Resume(key)
            | BodyClassification::Adapter(key)
            | BodyClassification::IntrinsicAdapter(key) => budget.key(key)?,
            BodyClassification::Named(_) | BodyClassification::StaticInitializer(_) => {}
        }
        if !body.classification.matches_key(&body.requirement.origin)
            || body_ids.insert(&body.requirement.origin, body).is_some()
        {
            return Err(UpdateError::InvalidEvidence);
        }
        nested(body.captures.len())?;
        nested(body.requirement.calls.len())?;
        nested(body.signature.params.len())?;
        let owned = body.belongs_to_initializer();
        match &body.initializer_code {
            Some(recipe) if owned && !recipe.instructions.is_empty() => {}
            None if !owned => {}
            _ => return Err(UpdateError::InvalidEvidence),
        }
        for instruction in body.instruction_streams().flatten() {
            budget.visit()?;
            nested(instruction.operands.len())?;
            for operand in &instruction.operands {
                operand_valid(operand, body.requirement.calls.len())?;
            }
        }
    }
    let mut targets = HashSet::new();
    let mut slots = HashSet::new();
    for target in &evidence.targets {
        budget.visit()?;
        budget.key(&target.application)?;
        budget.key(&target.body)?;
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
            budget.visit()?;
            budget.key(body)?;
            if !body_ids.contains_key(body) {
                return Err(UpdateError::MissingBody(body.clone()));
            }
            if owners.insert(body, source.declaration.clone()).is_some() {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    let mut initializers = HashSet::new();
    for initializer in &evidence.initializers {
        budget.visit()?;
        if !initializers.insert(initializer.declaration.clone())
            || source_ids
                .get(&initializer.declaration)
                .is_none_or(|source| source.tokens.is_empty())
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let mut recipes = HashSet::new();
    for body in &evidence.bodies {
        budget.visit()?;
        match &body.classification {
            BodyClassification::StaticInitializer(declaration) => {
                if !initializers.contains(declaration)
                    || owners.get(&body.requirement.origin) != Some(declaration)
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
    Ok(())
}

fn operand_valid(operand: &CanonicalOperand, calls: usize) -> Result<(), UpdateError> {
    match operand {
        CanonicalOperand::Call(index) if *index as usize >= calls => {
            Err(UpdateError::InvalidEvidence)
        }
        CanonicalOperand::Type(ty) if !ty.within_wire_limits() => Err(UpdateError::LimitExceeded),
        CanonicalOperand::Application(application) => nested(application.arguments.len()),
        _ => Ok(()),
    }
}
