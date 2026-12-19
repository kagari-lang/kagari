//! Editable whole-Program records retain root and exports through transformations.

use crate::{function::MirModule, program::updates::EditableEvidence};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_exec::exports::ProgramExports;
use kagari_types::{arithmetic::OverflowPolicy, callable::Signature, ty::NominalTy};
use std::collections::{BTreeMap, HashSet};

/// One applied value interface, including views used only in exported types.
/// Parents are direct edges in declaration order. Slots exclude the boxed
/// receiver, whose exact source view is checked at each call or upcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceView {
    pub parents: Vec<NominalTy>,
    pub slots: Vec<Signature>,
}

impl InterfaceView {
    /// Concrete parent edges in first declaration order, shared by the
    /// Compact view and every table that implements it.
    pub fn distinct_parents(&self) -> impl Iterator<Item = &NominalTy> {
        let mut seen = HashSet::new();
        self.parents
            .iter()
            .filter(move |&parent| seen.insert(parent))
    }
}

/// Whole-program MIR facts without verification evidence.
#[derive(Debug, Clone)]
pub struct MirProgram<E = EditableEvidence, M = MirModule> {
    /// Shared by all executable bodies, including static initializers and helpers.
    pub overflow: OverflowPolicy,
    pub root: ModuleIdentity,
    pub modules: Vec<M>,
    pub exports: ProgramExports,
    /// Sema's closed choices for dynamic values, keyed by the whole application.
    pub interface_views: BTreeMap<NominalTy, InterfaceView>,
    pub update_evidence: E,
}

impl DefinitionReferences for MirProgram {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for module in &self.modules {
            module.visit_definition_ids(visit, cancel)?;
        }
        for (application, view) in &self.interface_views {
            check_cancel(cancel)?;
            application.visit_definition_ids(visit, cancel)?;
            for parent in &view.parents {
                parent.visit_definition_ids(visit, cancel)?;
            }
            for signature in &view.slots {
                signature.visit_definition_ids(visit, cancel)?;
            }
        }
        self.exports.visit_definition_ids(visit, cancel)?;
        self.update_evidence
            .publication
            .visit_definition_ids(visit, cancel)?;
        for row in self.update_evidence.listings.iter().flatten() {
            row.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
