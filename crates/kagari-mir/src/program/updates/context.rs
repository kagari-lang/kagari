//! Invocation-local indexes over immutable executable/declaration records.
use crate::function::MirModule;
use crate::instruction::Instruction;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{ConcreteFunctionIdentity, PublicItem, named::NamedContract, trait_contract},
    updates::UpdateError,
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet};

pub(super) struct Creation {
    pub parent: ConcreteFunctionIdentity,
    pub future: bool,
    pub captures: Vec<Ty>,
}

pub(super) struct Context<'a> {
    pub modules: &'a [&'a MirModule],
    pub cancel: &'a CancellationToken,
    pub named: HashSet<DefinitionId>,
    pub bodies: HashSet<ConcreteFunctionIdentity>,
    pub bridges: HashSet<ConcreteFunctionIdentity>,

    default_sources: HashMap<DefinitionId, DefinitionId>,
    pub creations: HashMap<ConcreteFunctionIdentity, Vec<Creation>>,
}

impl<'a> Context<'a> {
    pub fn new(
        modules: &'a [&'a MirModule],
        cancel: &'a CancellationToken,
    ) -> Result<Self, UpdateError> {
        let mut value = Self {
            modules,
            cancel,
            named: HashSet::new(),
            bodies: HashSet::new(),
            bridges: HashSet::new(),

            default_sources: HashMap::new(),
            creations: HashMap::new(),
        };
        for module in modules {
            cancel.check()?;
            for record in &module.abi.named_declarations {
                cancel.check()?;
                if matches!(record.contract, NamedContract::Function(_)) {
                    value.named.insert(record.declaration.clone());
                }
            }

            for function in &module.functions {
                cancel.check()?;
                if !value.bodies.insert(function.instance.clone()) {
                    return Err(UpdateError::InvalidEvidence);
                }
            }
        }
        value.index_table_methods()?;
        for module in modules {
            for owner in &module.functions {
                for instruction in owner.blocks.iter().flat_map(|block| &block.instructions) {
                    cancel.check()?;
                    let (target, values, future) = match instruction {
                        Instruction::MakeClosure {
                            function, captures, ..
                        } => (function, captures, false),
                        Instruction::MakeFuture {
                            function,
                            arguments,
                            ..
                        } => (function, arguments, true),
                        _ => continue,
                    };
                    let target = module
                        .functions
                        .get(target.index())
                        .ok_or(UpdateError::InvalidEvidence)?;
                    let captures = values
                        .iter()
                        .map(|value| {
                            cancel.check()?;
                            let ty = owner
                                .semantic
                                .registers
                                .get(&value.temp.index())
                                .ok_or(UpdateError::InvalidEvidence)?;
                            if !ty.within_wire_limits() {
                                return Err(UpdateError::LimitExceeded);
                            }
                            Ok(ty.clone())
                        })
                        .collect::<Result<_, UpdateError>>()?;
                    value
                        .creations
                        .entry(target.instance.clone())
                        .or_default()
                        .push(Creation {
                            parent: owner.instance.clone(),
                            future,
                            captures,
                        });
                }
            }
        }
        Ok(value)
    }

    fn index_table_methods(&mut self) -> Result<(), UpdateError> {
        let cancel = self.cancel;
        let owners = self
            .modules
            .iter()
            .map(|module| (&module.identity, *module))
            .collect::<HashMap<_, _>>();
        for module in self.modules {
            let mut local_bodies = HashSet::new();
            for function in &module.functions {
                cancel.check()?;
                local_bodies.insert(&function.instance);
            }
            for item in &module.abi.public_items {
                cancel.check()?;
                let PublicItem::InterfaceTable(table) = item else {
                    continue;
                };

                let TyKind::Trait(interface) = table.trait_type.kind() else {
                    return Err(UpdateError::InvalidEvidence);
                };
                for method in &table.methods {
                    cancel.check()?;
                    if method.implementation != CallableImplementation::Script {
                        continue;
                    }
                    if table.key.is_bridge() {
                        let member = interface
                            .declaration
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .map_err(|_| UpdateError::InvalidEvidence)?;
                        let instance = table
                            .key
                            .wrapper(&member)
                            .ok_or(UpdateError::InvalidEvidence)?;
                        if !local_bodies.contains(&instance) {
                            return Err(UpdateError::InvalidEvidence);
                        }
                        self.bridges.insert(instance);
                        continue;
                    }
                    let declaration = table
                        .key
                        .authored()
                        .ok_or(UpdateError::InvalidEvidence)?
                        .child(DefinitionKind::Method, &method.signature.name, 0)
                        .map_err(|_| UpdateError::InvalidEvidence)?;
                    if self.named.contains(&declaration) {
                        continue;
                    }
                    let contract = owners
                        .get(interface.declaration.module())
                        .and_then(|owner| {
                            trait_contract(
                                &owner.identity,
                                &owner.abi.public_items,
                                &owner.abi.trait_contracts,
                                &interface.declaration,
                            )
                        })
                        .ok_or(UpdateError::InvalidEvidence)?;
                    let mut has_default = false;
                    for required in &contract.methods {
                        cancel.check()?;
                        if required.signature.name == method.signature.name {
                            has_default = required.implementation == CallableImplementation::Script;
                            break;
                        }
                    }
                    let source = interface
                        .declaration
                        .child(DefinitionKind::Method, &method.signature.name, 0)
                        .map_err(|_| UpdateError::LimitExceeded)?;
                    if !has_default || !self.named.contains(&source) {
                        return Err(UpdateError::InvalidEvidence);
                    }
                    // The impl owns current-call selection; the trait owns the source.
                    // This is not an authored function or an imported-local origin.
                    self.named.insert(declaration.clone());
                    self.default_sources.insert(declaration, source);
                }
            }
        }
        Ok(())
    }

    pub fn source<'b>(&'b self, declaration: &'b DefinitionId) -> &'b DefinitionId {
        self.default_sources.get(declaration).unwrap_or(declaration)
    }

    pub fn is_named(&self, body: &ConcreteFunctionIdentity) -> bool {
        body.named_declaration()
            .is_some_and(|id| self.named.contains(id))
    }

    pub fn named_application(
        &self,
        body: &ConcreteFunctionIdentity,
    ) -> Option<ConcreteFunctionIdentity> {
        let declaration = body
            .named_declaration()
            .filter(|id| self.named.contains(*id))?;
        Some(ConcreteFunctionIdentity {
            generated: None,
            declaration: declaration.clone(),
            arguments: body.arguments.clone(),
        })
    }
}
