//! Carry the installation's provider matches and frozen initializer inputs.
//! Comparing an initializer follows its direct inputs, never callee bodies.

use super::{AdmissionError, Baseline, CheckedCompilation, CheckedModule, StaticInput};
use crate::bytecode::symbols::Symbols;
use crate::source::{
    lower::abi::{const_abi_value, named},
    provenance::update::{SourceBody, SourceBodyKind, SourceEvidence, collect_statics},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::collections::HashMap;
use kagari_sema::{
    compile_input::{declarations::ImplementationInput, program::CheckedSourceModule},
    program::{
        CheckedProgram,
        exports::{ExportNamespace, TypeExport},
        update::SourceChanges,
    },
    resolver::resolved::ResolvedName,
};
use rpds::{HashTrieMapSync, VectorSync};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl Baseline {
    fn add_aliases(
        &mut self,
        names: &BTreeMap<ModuleIdentity, Arc<ExportNamespace>>,
        cancel: &CancellationToken,
    ) -> Result<(), AdmissionError> {
        for (owner, namespace) in names {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let types = namespace
                .types
                .iter()
                .filter_map(|(name, export)| match export {
                    TypeExport::Declaration(id) => Some((name, id)),
                    _ => None,
                });
            for (name, id) in namespace.functions.iter().chain(types) {
                cancel.check().map_err(|_| AdmissionError::Cancelled)?;
                if owner != id.module() || Some(name.as_str()) != id.name() {
                    let mut paths = self
                        .aliases
                        .get(id)
                        .cloned()
                        .unwrap_or_else(VectorSync::new_sync);
                    paths.push_back_mut((owner.clone(), name.clone()));
                    self.aliases.insert_mut(id.clone(), paths);
                }
            }
        }
        Ok(())
    }
}

impl<'a> CheckedCompilation<'a> {
    /// Project replacement roots from this complete, freshly admitted source.
    /// The caller has already proved all demand-producing inputs unchanged.
    pub(in crate::source) fn pin_current(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), AdmissionError> {
        self.successor = Some(self.baseline(cancel)?);
        Ok(())
    }

    /// Pin authorizations and static expressions after complete admission.
    /// A successor already shares unaffected contracts with its predecessor.
    pub fn baseline(&self, cancel: &CancellationToken) -> Result<Baseline, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if let Some(next) = &self.successor {
            return Ok(next.clone());
        }
        let mut providers = HashMap::default();
        let mut statics = HashTrieMapSync::new_sync();
        let mut symbols = HashTrieMapSync::new_sync();
        for module in self.modules() {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let declarations = module.environment().declarations();
            if !module.headers().impls.is_empty() || declarations.derived_impls().next().is_some() {
                symbols.insert_mut(
                    module.source().module_identity().clone(),
                    implementation_symbols(module, cancel)?,
                );
            }
            providers.insert(
                module.source().module_identity().clone(),
                Arc::clone(&module.provider),
            );
            for body in &module.provenance.bodies {
                if body.kind == SourceBodyKind::StaticInitializer {
                    statics.insert_mut(body.declaration.clone(), self.static_input(body, cancel)?);
                }
            }
        }
        let mut baseline = Baseline {
            aliases: HashTrieMapSync::new_sync(),
            platform: self.platform.clone(),
            providers: Arc::new(providers),
            statics,
            symbols,
        };
        baseline.add_aliases(self.exports().namespaces(), cancel)?;
        Ok(baseline)
    }

    /// Pair an admitted source edit with its installation's provider contracts.
    /// Only new cells need provenance for subsequent emission.
    pub fn for_changes(
        program: &'a CheckedProgram,
        baseline: &Baseline,
        changes: &SourceChanges,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        let sources = CheckedSourceModule::for_program(program, cancel)?;
        let mut modules = Vec::with_capacity(sources.len());
        let mut by_identity = HashMap::default();
        for source in sources {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let identity = source.source().module_identity();
            let provider =
                baseline
                    .providers
                    .get(identity)
                    .ok_or(AdmissionError::InvalidModule(
                        "source update outside installed owners",
                    ))?;
            by_identity.insert(identity, modules.len());
            modules.push(CheckedModule {
                source,
                provider: Arc::clone(provider),
                provenance: SourceEvidence::default(),
            });
        }
        let mut compilation = Self {
            program,
            modules,
            by_identity,
            successor: None,
            platform: baseline.platform.clone(),
            collection_demands: HashMap::default(),
        };
        let mut next = baseline.clone();
        next.add_aliases(&changes.export_paths, cancel)?;
        let mut updated = BTreeSet::new();
        let mut statics = HashMap::default();
        for id in &changes.changed {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let Some(kind @ (DefinitionKind::Static | DefinitionKind::Impl)) = id.kind() else {
                continue;
            };
            let &index =
                compilation
                    .by_identity
                    .get(id.module())
                    .ok_or(AdmissionError::InvalidModule(
                        "missing declaration supplier",
                    ))?;
            let module = &compilation.modules[index];
            if kind == DefinitionKind::Static {
                let Some(ResolvedName::Static(cell)) =
                    module.environment().declarations().definition_target(id)
                else {
                    return Err(AdmissionError::InvalidModule("missing static initializer"));
                };
                statics.entry(index).or_insert_with(Vec::new).push(cell);
            } else if updated.insert(id.module()) {
                next.symbols
                    .insert_mut(id.module().clone(), implementation_symbols(module, cancel)?);
            }
        }
        for (index, cells) in statics {
            let module = &mut compilation.modules[index];
            module.provenance = collect_statics(
                module.checked_analysis(),
                SourceEvidence::default(),
                cells,
                cancel,
            )
            .map_err(AdmissionError::invalid_evidence)?;
            for body in &compilation.modules[index].provenance.bodies {
                let input = compilation.static_input(body, cancel)?;
                if let Some(old) = baseline.statics.get(&body.declaration) {
                    if input != *old {
                        return Err(AdmissionError::InvalidModule(
                            "installed static initializer changed",
                        ));
                    }
                } else {
                    next.statics.insert_mut(body.declaration.clone(), input);
                }
            }
            let module = &mut compilation.modules[index];
            let added = |id: &DefinitionId| !baseline.statics.contains_key(id);
            module
                .provenance
                .bodies
                .retain(|body| added(&body.declaration));
            module
                .provenance
                .initializers
                .retain(|item| added(&item.declaration));
        }
        compilation.successor = Some(next);
        Ok(compilation)
    }

    pub(in crate::source) fn aliases(
        &self,
        id: &DefinitionId,
    ) -> impl Iterator<Item = &(ModuleIdentity, String)> {
        self.successor
            .as_ref()
            .and_then(|base| base.aliases.get(id))
            .into_iter()
            .flatten()
    }

    pub(in crate::source) fn implementation_symbols(
        &self,
    ) -> Option<&HashTrieMapSync<ModuleIdentity, Symbols>> {
        Some(&self.successor.as_ref()?.symbols)
    }

    fn static_input(
        &self,
        body: &SourceBody,
        cancel: &CancellationToken,
    ) -> Result<StaticInput, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let mut constants = Vec::new();
        for target in body.facts.iter().flat_map(|fact| &fact.targets) {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if let Some(owner) = self.module(target.module())
                && let Some(ResolvedName::Const(id)) =
                    owner.environment().declarations().definition_target(target)
                && let Some(value) = owner.environment().local_constant(id)
            {
                constants.push(const_abi_value(value.value));
            }
        }
        Ok(StaticInput {
            source: body.clone(),
            constants,
        })
    }
}

fn implementation_symbols(
    module: &CheckedModule<'_>,
    cancel: &CancellationToken,
) -> Result<Symbols, AdmissionError> {
    let catalog = module
        .environment()
        .aggregates()
        .scope(cancel)
        .map_err(|_| AdmissionError::Cancelled)?;
    let mut declarations = Vec::new();
    for header in &module.headers().impls {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        declarations.push(named::implementation(
            module.implementation(header.id)?.as_ref(),
            &catalog,
        ));
    }
    for (owner, _) in module.environment().declarations().derived_impls() {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let signature =
            catalog
                .implementation_signature(owner)
                .ok_or(AdmissionError::InvalidModule(
                    "missing derived implementation",
                ))?;
        declarations.push(named::implementation(
            &ImplementationInput::trait_implementation(signature),
            &catalog,
        ));
    }
    Symbols::new(declarations.iter(), cancel).map_err(AdmissionError::invalid_evidence)
}
