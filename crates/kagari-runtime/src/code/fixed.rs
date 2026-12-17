//! Cold, installation-relative identity of already admitted library applications.

use super::{LinkError, poll, reload::ReloadPlan};
use crate::native::binding::NativeBindings;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_exec::updates::{BodyRecord, UpdateEvidence};
use std::collections::HashMap;

pub(super) type FixedBodies = Vec<(DefinitionId, BodyRecord)>;

/// Increasing indices into this exact verified inventory. Move the records
/// only after consumers of the complete product have finished projection.
#[derive(Default)]
pub(super) struct FixedSelection(Vec<(usize, DefinitionId)>);

impl FixedSelection {
    pub(super) fn admit(
        bindings: Option<&NativeBindings>,
        evidence: &UpdateEvidence,
        previous: Option<(&FixedBodies, &ReloadPlan)>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut selected = Self::default();
        let Some(bindings) = bindings.filter(|b| !b.library_modules.is_empty()) else {
            return Ok(selected);
        };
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
                    selected.0.push((index, author.clone()));
                }
            }
        }
        if let Some((old, plan)) = previous.filter(|(old, _)| !old.is_empty()) {
            selected.check(evidence, old, plan, cancel)?;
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
        let mut incoming = HashMap::with_capacity(self.0.len());
        for &(index, ref author) in &self.0 {
            let body = &evidence.bodies[index];
            let key = plan.candidate.normalize(&body.requirement.origin, cancel)?;
            if incoming.insert(key, (author, body)).is_some() {
                return Err(DefinitionReferenceError::InvalidContract.into());
            }
        }
        for (author, prior) in previous {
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
        evidence: &mut UpdateEvidence,
        cancel: &CancellationToken,
    ) -> Result<FixedBodies, LinkError> {
        let mut bodies = Vec::with_capacity(self.0.len());
        for (index, author) in self.0.into_iter().rev() {
            poll(cancel)?;
            let mut body = evidence.bodies.swap_remove(index);
            // PublicationDemands owns the checked obligations from here on.
            body.requirement.calls = Vec::new();
            bodies.push((author, body));
        }
        Ok(bodies)
    }
}
