//! Cold, installation-relative identity of already admitted library applications.

mod ranges;

use super::{LinkError, poll, reload::ReloadPlan};
use crate::native::binding::NativeBindings;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    updates::{BodyRecord, UpdateEvidence},
};
use std::collections::HashMap;

#[derive(Debug)]
pub(super) struct FixedBodies {
    pub(super) records: Vec<(DefinitionId, BodyRecord)>,
    // A retained caller can still execute a previously selected counted
    // loop. Recheck its complete proof, including non-authored edges.
    iterations: Vec<(ConcreteFunctionIdentity, ConcreteFunctionIdentity)>,
}

/// Increasing indices into this exact verified inventory. Move the records
/// only after consumers of the complete product have finished projection.
#[derive(Default)]
pub(super) struct FixedSelection {
    records: Vec<(usize, DefinitionId)>,
    pub(super) iterations: HashMap<FunctionRef, FunctionRef>,
}

impl FixedSelection {
    pub(super) fn admit(
        bindings: Option<&NativeBindings>,
        product: &VerifiedCompactProgram,
        optimize_iterations: bool,
        previous: Option<(&FixedBodies, &ReloadPlan)>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut selected = Self::default();
        let Some(bindings) = bindings.filter(|b| !b.library_modules.is_empty()) else {
            return Ok(selected);
        };
        let evidence = &product.program().update_evidence;
        // Verification reconciled each authored declaration with all its
        // placements, including inherited defaults and generated children.
        // Static recipes already compare their entire lexical body set.
        let mut authors = HashMap::new();
        for source in &evidence.sources {
            poll(cancel)?;
            if !source.bodies.is_empty()
                && bindings
                    .library_modules
                    .contains(source.declaration.module())
            {
                for origin in &source.bodies {
                    poll(cancel)?;
                    authors.insert(origin, &source.declaration);
                }
            }
        }
        if !authors.is_empty() {
            for (index, body) in evidence.bodies.iter().enumerate() {
                poll(cancel)?;
                if let Some(&author) = authors.get(&body.requirement.origin)
                    && !body.belongs_to_initializer()
                {
                    selected.records.push((index, author.clone()));
                }
            }
        }
        if optimize_iterations {
            selected.iterations = ranges::admit(product, bindings.official_core, cancel)?;
        }
        if let Some((old, plan)) = previous {
            if !old.records.is_empty() {
                selected.check(evidence, old, plan, cancel)?;
            }
            'prior: for (old_open, old_pull) in &old.iterations {
                poll(cancel)?;
                for (&open, &pull) in &selected.iterations {
                    let open = product.function(open).expect("verified range opener");
                    let pull = product.function(pull).expect("verified range pull");
                    if plan.equivalent(old_open, &open.identity, cancel)?
                        && plan.equivalent(old_pull, &pull.identity, cancel)?
                    {
                        continue 'prior;
                    }
                }
                return Err(LinkError::FixedImplementation(old_open.declaration.clone()));
            }
        }
        Ok(selected)
    }

    fn check(
        &self,
        evidence: &UpdateEvidence,
        previous: &FixedBodies,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut incoming = HashMap::with_capacity(self.records.len());
        for &(index, ref author) in &self.records {
            let body = &evidence.bodies[index];
            let key = plan.candidate.normalize(&body.requirement.origin, cancel)?;
            if incoming.insert(key, (author, body)).is_some() {
                return Err(DefinitionReferenceError::InvalidContract.into());
            }
        }
        for (author, prior) in &previous.records {
            let changed = || LinkError::FixedImplementation(author.clone());
            let old = plan.previous.normalize(prior, cancel)?;
            let (next_author, body) = incoming
                .remove(&old.requirement.origin)
                .ok_or_else(changed)?;
            let new = plan.candidate.normalize(body, cancel)?;
            // Compact encodes callees as canonical applications, declarations
            // and table operands. The separately validated demand list can
            // also contain non-executed obligations and supplier witnesses.
            if !plan.equivalent(author, next_author, cancel)?
                || !old.same_contract(&new)
                || old.actual_format != new.actual_format
                || old.actual_instructions != new.actual_instructions
            {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub(super) fn take(
        self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<FixedBodies, LinkError> {
        let iterations = self
            .iterations
            .into_iter()
            .map(|(open, pull)| {
                (
                    program.functions[open.index()].identity.clone(),
                    program.functions[pull.index()].identity.clone(),
                )
            })
            .collect();
        let mut bodies = Vec::with_capacity(self.records.len());
        for (index, author) in self.records.into_iter().rev() {
            poll(cancel)?;
            let mut body = program.update_evidence.bodies.swap_remove(index);
            // PublicationDemands owns the checked obligations from here on.
            body.requirement.calls = Vec::new();
            bodies.push((author, body));
        }
        Ok(FixedBodies {
            records: bodies,
            iterations,
        })
    }
}
