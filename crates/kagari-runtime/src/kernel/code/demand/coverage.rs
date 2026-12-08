//! Candidate coverage is projected from admitted tables, not inferred from code.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::compact::{
    program::{CompactModule, CompactProgram, CompactTarget},
    verify::VerifiedVTableAbi,
};
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    declarations::NativeDeclaration,
    exec_types::{
        InterfaceTable, InterfaceTableApplication, PublicItem, TraitContract,
        proofs::{ProofCatalog, implementation::Implementation},
    },
    layout::EnumLayout,
    updates::{
        demands::NativeClosure,
        limits::{Budget, UpdateError},
    },
};
use kagari_types::ty::{NominalTy, Ty, TyKind};

use crate::kernel::code::{native::NativeAdmission, reload::Projection};

#[derive(Default)]
pub(super) struct CoverageFacts {
    pub(super) methods: Vec<ConstructionMethod>,
    pub(super) constructions: Vec<InterfaceTableApplication>,
    pub(super) layouts: Vec<Ty>,
    pub(super) natives: Vec<NativeClosure<'static>>,
    interfaces: Vec<InterfaceTable>,
    enumerations: Vec<EnumLayout>,
    traits: Vec<TraitContract>,
    native_declarations: Vec<NativeDeclaration>,
}

impl CoverageFacts {
    pub(super) fn project(
        program: &CompactProgram,
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        native_imports: &[Box<[NativeAdmission]>],
        projection: &Projection,
        budget: &mut Budget<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, UpdateError> {
        let mut coverage = Self::default();
        for (owner, module) in program.modules.iter().enumerate() {
            budget.visit()?;
            for layout in &module.structures {
                budget.records(1)?;
                coverage.layouts.push(Ty::structure(NominalTy {
                    declaration: projection.normalize(&layout.declaration, cancel)?,
                    arguments: projection.normalize(&layout.arguments, cancel)?,
                    associated_types: Default::default(),
                }));
            }
            for layout in &module.enumerations {
                budget.records(1)?;
                let layout = projection.normalize(layout, cancel)?;
                coverage.layouts.push(Ty::enumeration(NominalTy {
                    declaration: layout.declaration.clone(),
                    arguments: layout.arguments.clone(),
                    associated_types: Default::default(),
                }));
                coverage.enumerations.push(layout);
            }
            for (import, admission) in module.native_imports.iter().zip(&native_imports[owner]) {
                budget.visit()?;
                if matches!(admission, NativeAdmission::Unavailable(_)) {
                    continue;
                }
                budget.records(1)?;
                coverage.natives.push(NativeClosure::owned(
                    module.identity.clone(),
                    projection.normalize(import, cancel)?,
                ));
            }
            // Verification closed the implementation's binders before admission.
            // Templates would give historical calls the wrong coverage for generic impls.
            for (table, abi) in module.vtables.iter().zip(&vtable_abis[owner]) {
                budget.visit()?;
                if abi.supplier.is_some() {
                    continue;
                }
                budget.records(1)?;
                coverage
                    .constructions
                    .push(projection.normalize(&table.application, cancel)?);
                let TyKind::Trait(interface) = abi.interface.kind() else {
                    return Err(UpdateError::InvalidEvidence);
                };
                let interface = projection.normalize(interface, cancel)?;
                let receiver = projection.normalize(&abi.receiver, cancel)?;
                for (slot, target) in table.targets.iter().enumerate() {
                    budget.records(1)?;
                    let instance = match *target {
                        CompactTarget::Function(target) => {
                            &program.functions[target.index()].identity
                        }
                        CompactTarget::Native(index) => {
                            let index = index as usize;
                            if !matches!(native_imports[owner][index], NativeAdmission::Ordinary(_))
                            {
                                return Err(UpdateError::InvalidEvidence);
                            }
                            &module.native_imports[index].instance
                        }
                    };
                    coverage.methods.push(ConstructionMethod {
                        interface: interface.clone(),
                        receiver: receiver.clone(),
                        slot: slot as u32,
                        body: projection.normalize(instance, cancel)?,
                        parameters: Vec::new(),
                        arguments: Vec::new(),
                    });
                }
            }
            coverage.capture_proofs(module, projection, budget, cancel)?;
        }
        Ok(coverage)
    }

    fn capture_proofs(
        &mut self,
        module: &CompactModule,
        projection: &Projection,
        budget: &mut Budget<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        let contract = &module.contract;
        let root = DefinitionId::root(module.identity.clone())
            .map_err(|_| UpdateError::InvalidEvidence)?;
        for item in &contract.public_items {
            budget.visit()?;
            match item {
                PublicItem::Trait(abi) => {
                    let declaration = root
                        .child(DefinitionKind::Trait, &abi.name, 0)
                        .map_err(|_| UpdateError::InvalidEvidence)?;
                    self.traits.push(TraitContract {
                        declaration,
                        abi: projection.normalize(abi, cancel)?,
                    });
                }
                PublicItem::InterfaceTable(table) => self
                    .interfaces
                    .push(projection.normalize(table.as_ref(), cancel)?),
                _ => {}
            }
        }
        budget.records(contract.trait_contracts.len() + contract.native_declarations.len())?;
        self.traits
            .extend(projection.normalize(&contract.trait_contracts, cancel)?);
        self.native_declarations
            .extend(projection.normalize(&contract.native_declarations, cancel)?);
        Ok(())
    }

    pub(super) fn catalog(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ProofCatalog<'_>, UpdateError> {
        Ok(ProofCatalog::new(
            self.interfaces
                .iter()
                .map(Implementation::Interface)
                .collect(),
            &self.enumerations,
            self.traits
                .iter()
                .map(|record| (record.declaration.clone(), &record.abi)),
            &self.native_declarations,
            cancel,
        )?)
    }
}
