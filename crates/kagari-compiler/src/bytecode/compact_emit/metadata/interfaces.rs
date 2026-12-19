use super::Links;
use crate::bytecode::compact_emit::{EmitError, check_cancel, check_limit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::program::{
    CompactTarget, ModuleRef,
    contract::{Row, Table},
};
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
    program::MirChanges,
    verify::VerifiedMirModule,
};
use kagari_types::{
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

pub(super) struct ApplicationTable {
    pub(super) application: InterfaceTableApplication,
    pub(super) entry: Entry,
}

pub(super) enum Entry {
    Definition(Table),
    Alias,
    Installed(Ty, Ty),
}

pub(super) fn default_sources<'a>(
    mir: &'a MirChanges,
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
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<ApplicationTable>>, EmitError> {
        let mut requests = vec![Vec::new(); self.mir.modules().len()];
        let mut seen = HashSet::new();
        let mut required = HashMap::new();
        let evidence = self.mir.update_evidence();
        for call in evidence.preserved_calls() {
            check_cancel(cancel)?;
            if let CallRequirement::Construction(witness) = call {
                for witness in witness.tree() {
                    check_cancel(cancel)?;
                    if let ConstructionSelection::Declared { implementation, .. } =
                        &witness.selection
                        && let Some(prior) =
                            required.insert(implementation, &witness.requirement.interface)
                        && prior != &witness.requirement.interface
                    {
                        return Err(EmitError::UnsupportedMetadata(
                            "conflicting interface applications",
                        ));
                    }
                }
            }
        }
        for table in &self.natives {
            for import in &table.values {
                check_cancel(cancel)?;
                if let Some(adapter) = &import.result_adapter {
                    let TyKind::Trait(view) = import.signature.result.kind() else {
                        return Err(EmitError::UnsupportedMetadata("native interface result"));
                    };
                    required.insert(&adapter.implementation, view);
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
        // A source intrinsic may have a wrapper in every importing module.
        // Compact defines one row per concrete receiver and view. Only these
        // language-defined wrappers are interchangeable. Authored conflicts
        // must remain visible to verification.
        let mut intrinsic = HashMap::new();
        for (owner, rows) in tables.iter_mut().enumerate() {
            for (index, table) in rows.iter_mut().enumerate() {
                check_cancel(cancel)?;
                if let InterfaceTableKey::Intrinsic(key) = &table.application.key {
                    let supplier = *intrinsic
                        .entry((key.receiver.clone(), key.interface.clone()))
                        .or_insert_with(|| Row::new(ModuleRef::new(owner), index));
                    if supplier.owner.index() != owner {
                        table.entry = Entry::Alias;
                        self.suppliers.insert(table.application.clone(), supplier);
                    }
                }
            }
        }
        let aliases = self.vtable_aliases(&tables, cancel)?;
        for (tables, imports) in tables.iter_mut().zip(aliases) {
            tables.extend(imports);
        }
        Ok(tables)
    }

    fn vtable_aliases(
        &self,
        tables: &[Vec<ApplicationTable>],
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<ApplicationTable>>, EmitError> {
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
                        aliases.push(ApplicationTable {
                            entry: Entry::Alias,
                            application: (*application).clone(),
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
        required: &HashMap<&InterfaceTableApplication, &NominalTy>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ApplicationTable>, EmitError> {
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
        let mut tables = Vec::new();
        for app in apps {
            check_cancel(cancel)?;
            if app.key.module() != &module.identity {
                return Err(unsupported());
            }
            // The construction inventory includes the selected transitive
            // parent applications. Static demands have no physical table.
            let Some(&view) = required.get(app) else {
                continue;
            };
            let abi = declarations
                .get(&app.key)
                .ok_or(EmitError::UnsupportedMetadata(
                    "compact interface application has no declaration in its owner module",
                ))?;
            let abi = if abi.generic_params.is_empty() && app.arguments.is_empty() {
                Cow::Borrowed(abi.as_ref())
            } else {
                Cow::Owned(abi.instantiate(&app.arguments, &[]).ok_or(
                    EmitError::UnsupportedMetadata(
                        "compact interface application has invalid implementation arguments",
                    ),
                )?)
            };
            check_limit(tables.len() + 1, u16::MAX as usize, "compact vtables")?;
            if let Some(base) = self.base() {
                let interface = Ty::interface(view.clone());
                if base.has_table(&abi.for_type, &interface) {
                    tables.push(ApplicationTable {
                        application: app.clone(),
                        entry: Entry::Installed(abi.for_type.clone(), interface),
                    });
                    continue;
                }
            }
            let TyKind::Trait(interface) = abi.trait_type.kind() else {
                return Err(unsupported());
            };
            let contract = self.interface_trait(&interface.declaration).ok_or(
                EmitError::UnsupportedMetadata(
                    "compact interface application has no trait declaration",
                ),
            )?;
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
                if !method.signature.generic_params.is_empty() {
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
                        CompactTarget::Function(self.script_ref(&identity, cancel)?)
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
                        CompactTarget::Native(Row::new(self.module_ref(&module.identity), index))
                    }
                    _ => return Err(unsupported()),
                };
                targets.push(target);
            }
            tables.push(ApplicationTable {
                application: app.clone(),
                entry: Entry::Definition(Table {
                    access: Visibility::Public,
                    receiver: abi.for_type.clone(),
                    view: view.clone(),
                    targets,
                    parents: vec![],
                }),
            });
        }
        Ok(tables)
    }
}
