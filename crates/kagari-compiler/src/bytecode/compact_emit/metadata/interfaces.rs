use super::Links;
use crate::bytecode::compact_emit::{EmitError, check_cancel, check_limit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::program::{CompactTarget, CompactVTable};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    declarations::{TraitDef, callable::CallableImplementation},
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem,
        bridges::InterfaceTableKey, trait_contract,
    },
    updates::CallRequirement,
};
use kagari_mir::{
    instruction::{ConstructionTarget, Instruction},
    program::VerifiedMirProgram,
    verify::VerifiedMirModule,
};
use kagari_types::language::Protocol;
use kagari_types::ty::{
    NominalTy, Ty, TyKind, inheritance::trait_closure, substitution::TypeTransformError,
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

pub(super) fn default_sources<'a>(
    mir: &'a VerifiedMirProgram,
    cancel: &CancellationToken,
) -> Result<HashMap<&'a DefinitionId, &'a DefinitionId>, EmitError> {
    let mut sources = HashMap::new();
    for module in mir.modules() {
        for item in &module.abi.public_items {
            check_cancel(cancel)?;
            if let PublicItem::InterfaceTable(table) = item {
                for origin in &table.method_origins {
                    check_cancel(cancel)?;
                    sources.insert(&origin.placement, &origin.authored);
                }
            }
        }
    }
    Ok(sources)
}

impl Links<'_> {
    pub(in crate::bytecode::compact_emit) fn authored_source<'a>(
        &'a self,
        body: &'a ConcreteFunctionIdentity,
    ) -> Option<&'a DefinitionId> {
        let placement = body.enclosing_declaration()?;
        Some(
            self.default_sources
                .get(placement)
                .copied()
                .unwrap_or(placement),
        )
    }

    pub(in crate::bytecode::compact_emit) fn vtable_index(
        &self,
        module: usize,
        app: &InterfaceTableApplication,
    ) -> Option<usize> {
        self.vtables[module]
            .iter()
            .position(|entry| &entry.application == app)
    }

    pub(in crate::bytecode::compact_emit) fn interface_trait(
        &self,
        id: &DefinitionId,
    ) -> Option<&TraitDef> {
        let module = &self.mir.modules()[*self.modules.get(id.module())?];
        trait_contract(
            &module.identity,
            &module.abi.public_items,
            &module.abi.trait_contracts,
            id,
        )
    }

    pub(super) fn project_vtables(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<CompactVTable>>, EmitError> {
        let mut requests = vec![Vec::new(); self.mir.modules().len()];
        let mut seen = HashSet::new();
        let mut required = HashSet::new();
        let evidence = self.mir.update_evidence();
        let calls = evidence
            .bodies
            .iter()
            .flat_map(|body| &body.requirement.calls)
            .chain(evidence.sources.iter().flat_map(|source| &source.calls))
            .chain(&evidence.selections);
        for call in calls {
            check_cancel(cancel)?;
            if let CallRequirement::Construction(witness) = call {
                let mut pending = vec![witness.as_ref()];
                while let Some(witness) = pending.pop() {
                    check_cancel(cancel)?;
                    if let ConstructionSelection::Declared {
                        implementation,
                        constructions,
                        ..
                    } = &witness.selection
                    {
                        required.insert(implementation);
                        pending.extend(constructions);
                    }
                }
            }
        }
        for table in &self.natives {
            for import in &table.values {
                check_cancel(cancel)?;
                if let Some(adapter) = &import.result_adapter {
                    required.insert(&adapter.implementation);
                }
            }
        }
        // MIR requests can be recorded by an importer (notably a Native result
        // adapter). Only the declaring module can supply a physical table.
        for module in self.mir.modules() {
            for app in &module.interface_instances {
                check_cancel(cancel)?;
                if seen.insert(app) {
                    let owner = self.modules.get(app.key.module()).ok_or(
                        EmitError::UnsupportedMetadata("compact interface application owner"),
                    )?;
                    requests[*owner].push(app);
                }
            }
        }
        let mut tables = self
            .mir
            .modules()
            .iter()
            .zip(requests)
            .map(|(module, apps)| self.project_module_vtables(module, apps, &required, cancel))
            .collect::<Result<Vec<_>, _>>()?;
        let aliases = self.vtable_aliases(&tables, cancel)?;
        for (tables, imports) in tables.iter_mut().zip(aliases) {
            tables.extend(imports);
        }
        Ok(tables)
    }

    fn vtable_aliases(
        &self,
        tables: &[Vec<CompactVTable>],
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<CompactVTable>>, EmitError> {
        let mut supplied = HashSet::new();
        for table in tables.iter().flatten() {
            check_cancel(cancel)?;
            supplied.insert(&table.application);
        }
        self.mir
            .modules()
            .iter()
            .zip(tables)
            .map(|(module, tables)| {
                let mut seen = HashSet::new();
                let mut aliases = Vec::new();
                for op in module
                    .functions
                    .iter()
                    .flat_map(|body| body.blocks.iter().flat_map(|block| &block.instructions))
                {
                    check_cancel(cancel)?;
                    let Instruction::MakeInterface {
                        target:
                            ConstructionTarget::Declared {
                                implementation,
                                arguments,
                                ..
                            },
                        ..
                    } = op
                    else {
                        continue;
                    };
                    if implementation.module() == &module.identity {
                        continue;
                    }
                    let application = InterfaceTableApplication {
                        key: implementation.clone(),
                        arguments: arguments.clone(),
                    };
                    let application =
                        supplied
                            .get(&application)
                            .ok_or(EmitError::UnsupportedMetadata(
                                "missing supplier interface table for foreign construction",
                            ))?;
                    if seen.insert(*application) {
                        check_limit(
                            tables.len() + aliases.len() + 1,
                            usize::from(u16::MAX),
                            "compact vtables",
                        )?;
                        // Only the supplier can provide method bodies or Native imports.
                        aliases.push(CompactVTable {
                            application: (*application).clone(),
                            targets: vec![],
                        });
                    }
                }
                Ok(aliases)
            })
            .collect()
    }

    fn project_module_vtables(
        &self,
        module: &VerifiedMirModule,
        apps: Vec<&InterfaceTableApplication>,
        required: &HashSet<&InterfaceTableApplication>,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompactVTable>, EmitError> {
        if apps.is_empty() {
            return Ok(vec![]);
        }
        let unsupported =
            || EmitError::UnsupportedMetadata("compact vtables require closed method applications");
        let mut declarations = HashMap::new();
        for item in &module.abi.public_items {
            check_cancel(cancel)?;
            if let PublicItem::InterfaceTable(table) = item {
                declarations.insert(&table.key, table);
            }
        }
        let mut candidates = Vec::new();
        let mut required_parents = HashMap::<Ty, HashSet<NominalTy>>::new();
        for app in apps {
            check_cancel(cancel)?;
            if app.key.module() != &module.identity {
                return Err(unsupported());
            }
            let abi = declarations
                .get(&app.key)
                .ok_or(EmitError::UnsupportedMetadata(
                    "compact interface application has no declaration in its owner module",
                ))?;
            // A bounded specialization selected only by static dispatch has no
            // boxed construction witness. Keep its authored proof, not a vtable.
            if !abi.generic_params.is_empty() && !abi.bounds.is_empty() && !required.contains(app) {
                continue;
            }
            let abi = if abi.generic_params.is_empty() && app.arguments.is_empty() {
                Cow::Borrowed(abi.as_ref())
            } else {
                Cow::Owned(abi.instantiate(&app.arguments, &[]).ok_or(
                    EmitError::UnsupportedMetadata(
                        "compact interface application has invalid implementation arguments",
                    ),
                )?)
            };
            let TyKind::Trait(interface) = abi.trait_type.kind() else {
                return Err(unsupported());
            };
            let contract = self.interface_trait(&interface.declaration).ok_or(
                EmitError::UnsupportedMetadata(
                    "compact interface application has no trait declaration",
                ),
            )?;
            let Some(parents) = self.boxed_parents(interface, &abi.for_type, contract, cancel)?
            else {
                continue;
            };
            // Static selection needs the authored proof and body, not a boxed
            // dispatch table. `PartialEq::eq` can, for example, take a second
            // exact `Self` even when the implementation is closed and all Script.
            let demanded = required.contains(app);
            if demanded && !parents.is_empty() {
                required_parents
                    .entry(abi.for_type.clone())
                    .or_default()
                    .extend(parents);
            }
            candidates.push((app, abi, contract, demanded));
        }

        let mut tables = Vec::new();
        for (app, abi, contract, demanded) in candidates {
            check_cancel(cancel)?;
            // Ordinary static selection of a generic impl is not a boxing demand.
            if !demanded && !required_parents.get(&abi.for_type).is_some_and(|parents| {
                matches!(abi.trait_type.kind(), TyKind::Trait(view) if parents.contains(view))
            }) {
                continue;
            }
            check_limit(tables.len() + 1, u16::MAX as usize, "compact vtables")?;
            check_limit(
                contract.methods.len(),
                MAX_NESTED_RECORDS,
                "compact vtable targets",
            )?;
            if abi.methods.len() != contract.methods.len() {
                return Err(EmitError::UnsupportedMetadata(
                    "compact interface application method arity differs from its trait",
                ));
            }
            let mut methods = HashMap::new();
            for method in &abi.methods {
                check_cancel(cancel)?;
                if !method.signature.generic_params.is_empty()
                    || !method.signature.bounds.is_empty()
                {
                    return Err(unsupported());
                }
                methods.insert(method.signature.name.as_str(), &method.implementation);
            }
            let mut targets = Vec::with_capacity(contract.methods.len());
            // The checked trait order, not the implementation order, defines method slots.
            for method in &contract.methods {
                check_cancel(cancel)?;
                let identity = match &app.key {
                    InterfaceTableKey::Authored(owner) => ConcreteFunctionIdentity {
                        declaration: owner
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .map_err(|_| unsupported())?,
                        arguments: app.arguments.clone(),
                        generated: None,
                    },
                    InterfaceTableKey::Intrinsic(key) => {
                        if !matches!(
                            Protocol::from_definition(&key.interface.declaration),
                            Some(Protocol::Hash | Protocol::Debug)
                        ) {
                            return Err(EmitError::UnsupportedMetadata(
                                "unsupported compact intrinsic interface bridge",
                            ));
                        }
                        let member = key
                            .interface
                            .declaration
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .map_err(|_| unsupported())?;
                        app.key.wrapper(&member).ok_or_else(unsupported)?
                    }
                };
                let target = match methods.get(method.signature.name.as_str()) {
                    Some(CallableImplementation::Script) => {
                        let function =
                            self.mir
                                .function(&identity)
                                .ok_or(EmitError::UnsupportedMetadata(
                                    "compact interface application has no selected script body",
                                ))?;
                        CompactTarget::Function(
                            self.function_ref(function.module, function.function),
                        )
                    }
                    Some(CallableImplementation::Native(binding)) => {
                        let imports = &self.natives[self.modules[&module.identity]];
                        let index = imports
                            .indices
                            .get(&identity)
                            .copied()
                            .filter(|&index| imports.values[index].binding == *binding)
                            .ok_or(EmitError::UnsupportedMetadata(
                                "missing owner-local Native vtable application",
                            ))?;
                        CompactTarget::Native(u16::try_from(index).map_err(|_| unsupported())?)
                    }
                    _ => return Err(unsupported()),
                };
                targets.push(target);
            }
            tables.push(CompactVTable {
                application: app.clone(),
                targets,
            });
        }
        Ok(tables)
    }

    fn boxed_parents(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        contract: &TraitDef,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<NominalTy>>, EmitError> {
        if static_surface(interface, contract, cancel)? {
            return Ok(None);
        }
        if contract.supertraits.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut parents = trait_closure(interface, receiver, cancel, &|id| {
            self.interface_trait(id).map(TraitDef::ancestry)
        })
        .map_err(|error| match error {
            TypeTransformError::Cancelled => EmitError::Cancelled,
            _ => EmitError::UnsupportedMetadata("compact interface ancestry"),
        })?;
        for parent in parents.iter().skip(1) {
            let contract =
                self.interface_trait(&parent.declaration)
                    .ok_or(EmitError::UnsupportedMetadata(
                        "compact interface parent declaration",
                    ))?;
            if static_surface(parent, contract, cancel)? {
                return Ok(None);
            }
        }
        parents.remove(0);
        Ok(Some(parents))
    }
}

fn static_surface(
    interface: &NominalTy,
    contract: &TraitDef,
    cancel: &CancellationToken,
) -> Result<bool, EmitError> {
    // This is only a materialization filter. A table we do emit must still
    // pass the linked dynamic-surface and construction proofs independently.
    if !contract.associated_consts.is_empty()
        || contract
            .associated_types
            .iter()
            .any(|member| !member.generic_params.is_empty())
    {
        return Ok(true);
    }
    for method in &contract.methods {
        check_cancel(cancel)?;
        if !method.signature.generic_params.is_empty()
            || !method.signature.params.first().is_some_and(|p| {
                p.name == "self"
                    && matches!(p.ty.kind(), TyKind::SelfType(id) if id == &interface.declaration)
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}
