//! Exact native call evidence and application-only dependencies use different keys.
use crate::{
    exec_types::ConcreteFunctionIdentity,
    native_import::{NativeImport, foundation::FoundationNative},
    updates::{
        NativeWitness,
        demands::{CoverageCheck, NativeClosure, requests::Request},
        limits::{Budget, UpdateError},
        shape::LeafShape,
    },
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::callable::Signature;
use std::{collections::HashMap, mem};

pub(super) struct NativeIndex<'a> {
    exact: HashMap<&'a ModuleIdentity, HashMap<&'a NativeImport, Vec<usize>>>,
    applications: HashMap<&'a ConcreteFunctionIdentity, Application>,
}

struct Application {
    first: usize,
    pending: Vec<usize>,
}

impl<'a> NativeIndex<'a> {
    pub(super) fn new(
        natives: &'a [NativeClosure<'_>],
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        let mut index = Self {
            exact: HashMap::new(),
            applications: HashMap::new(),
        };
        for (position, native) in natives.iter().enumerate() {
            budget.visit()?;
            let import = native.import.as_ref();
            import.check_leaf(budget)?;
            let exact = index
                .exact
                .entry(native.importer.as_ref())
                .or_default()
                .entry(import)
                .or_default();
            // Distinct trusted closures may carry additional callbacks even for the same import.
            if !exact.is_empty() && native.callbacks.is_none() {
                continue;
            }
            budget.records(1)?;
            exact.push(position);
            index
                .applications
                .entry(&import.instance)
                .or_insert_with(|| Application {
                    first: position,
                    pending: Vec::new(),
                })
                .pending
                .push(position);
        }
        Ok(index)
    }
}

impl CoverageCheck<'_> {
    pub(super) fn native_witness(
        &mut self,
        witness: &NativeWitness,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        witness.import.check_leaf(budget)?;
        let Some(matches) = self
            .natives
            .exact
            .get_mut(&witness.importer)
            .and_then(|imports| imports.get_mut(&witness.import))
        else {
            if !self.requests.is_collecting()
                && self
                    .natives
                    .applications
                    .contains_key(&witness.import.instance)
            {
                return Err(UpdateError::InvalidEvidence);
            }
            return self
                .requests
                .missing(Request::NativeWitness(Box::new(witness.clone())), budget);
        };
        // Keep the key for repeated edges, but only traverse its closures once.
        for index in mem::take(matches) {
            self.native(index, budget)?;
        }
        Ok(())
    }

    /// Application-only edges can enter every checked witness environment. They
    /// carry no importer or selected witnesses, but may require a particular ABI.
    pub(super) fn native_application(
        &mut self,
        instance: &ConcreteFunctionIdentity,
        contract: Option<(&DefinitionId, &Signature)>,
        budget: &mut Budget<'_>,
    ) -> Result<bool, UpdateError> {
        budget.key(instance)?;
        let Some(application) = self.natives.applications.get_mut(instance) else {
            return Ok(false);
        };
        let first = &self.coverage.natives[application.first].import;
        if contract.is_some_and(|(binding, signature)| {
            &first.binding != binding || &first.signature != signature
        }) {
            return Err(UpdateError::InvalidEvidence);
        }
        for index in mem::take(&mut application.pending) {
            budget.visit()?;
            let import = &self.coverage.natives[index].import;
            if first.binding != import.binding
                || first.signature != import.signature
                || first.requirements != import.requirements
                || first.receiver_access != import.receiver_access
            {
                return Err(UpdateError::InvalidEvidence);
            }
            self.native(index, budget)?;
        }
        Ok(true)
    }

    fn native(&mut self, index: usize, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
        let native = &self.coverage.natives[index];
        let import = native.import.as_ref();
        budget.application(&import.instance)?;
        if !self.native_seen.insert(index) {
            return Ok(());
        }
        // The planner supplies provisional imports. Final coverage uses only
        // imports admitted by the candidate verifier and provider linker.
        // Here the key is the exact checked import in its importing module.
        if !FoundationNative::import_allowed(import, &native.importer)
            || !import.structurally_valid_with(budget.cancel)
        {
            budget.check()?;
            return Err(UpdateError::InvalidEvidence);
        }
        if let Some(callbacks) = native.callbacks {
            for callback in callbacks {
                self.call(callback, budget)?;
            }
        }
        // None remains unknown. This traversal proves coverage, not sealed closure.
        for operation in &import.callables {
            self.operation(operation, budget)?;
        }
        if let Some(adapter) = &import.result_adapter {
            self.construction(&adapter.implementation, budget)?;
        }
        Ok(())
    }
}
