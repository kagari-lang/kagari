//! Section 03 carries only commitments not recoverable from executable words.
use super::{Links, invalid};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use bincode::serialize;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, wire::PortableDefinitionTable},
};
use kagari_bytecode::program::{
    CompactProgram, ModuleRef,
    contract::{BodyRole, Key, Row},
    sections::{Demand, Recipe, Reload},
};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    exec_types::named::NamedContract,
    updates::{CallRequirement, CanonicalOperand, SourceRecord},
};
use kagari_types::ty::Ty;
use std::collections::{HashMap, HashSet};

impl Links<'_> {
    pub(super) fn publish(
        &self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let evidence = self.mir.update_evidence();
        if !evidence.reloadable {
            return Ok(());
        }
        let mut reload = Reload::default();
        let mut seen = HashSet::new();
        // Bodies, imports and dispatch obligations survive instruction
        // elimination as definitions. Only a type can lose its final operand.
        for call in evidence.preserved_calls() {
            check_cancel(cancel)?;
            if let CallRequirement::Layout(ty) = call
                && seen.insert(ty)
            {
                reload.demands.push(Demand::Layout(ty.clone()));
            }
        }
        // Check selected rows even for optimized-out boxes. Physical table
        // projection uses the exact views from these construction witnesses.
        for call in &evidence.selections {
            check_cancel(cancel)?;
            if let CallRequirement::Construction(boxed) = call {
                for item in boxed.tree() {
                    check_cancel(cancel)?;
                    if let ConstructionSelection::Declared { implementation, .. } = &item.selection
                    {
                        self.table(implementation)?;
                    }
                }
            }
        }
        if !program
            .modules
            .iter()
            .any(|module| !module.statics.is_empty())
        {
            program.reload = Some(reload);
            return Ok(());
        }
        let mut sources = HashMap::new();
        for source in &evidence.sources {
            check_cancel(cancel)?;
            if !source.tokens.is_empty() {
                sources.insert(&source.declaration, source);
            }
        }
        let mut constants = HashMap::new();
        for named in self
            .mir
            .modules()
            .iter()
            .flat_map(|m| &m.abi.named_declarations)
        {
            check_cancel(cancel)?;
            if let NamedContract::Constant(value) = &named.contract {
                constants.insert(&named.declaration, value.value.as_bytes());
            }
        }
        for (owner, module) in self.mir.modules().iter().enumerate() {
            for (index, slot) in module.module_slots.iter().enumerate() {
                check_cancel(cancel)?;
                if slot.contract.supplier != module.identity || self.cell_reference(owner, index) {
                    continue;
                }
                let source = sources
                    .get(&slot.contract.declaration)
                    .ok_or_else(|| invalid(cancel, "missing static commitment"))?;
                let cell = Row::new(ModuleRef::new(owner), self.cell_index(owner, index));
                reload
                    .recipes
                    .push(self.recipe(source, cell, &constants, cancel)?);
            }
        }
        program.reload = Some(reload);
        Ok(())
    }

    fn recipe(
        &self,
        source: &SourceRecord,
        cell: Row,
        constants: &HashMap<&DefinitionId, &[u8]>,
        cancel: &CancellationToken,
    ) -> Result<Recipe, EmitError> {
        let mut direct = b"kagari.tokens.1\0".to_vec();
        direct.extend((source.tokens.len() as u32).to_le_bytes());
        for token in &source.tokens {
            check_cancel(cancel)?;
            direct.extend(token.kind.to_le_bytes());
            direct.extend((token.text.len() as u32).to_le_bytes());
            direct.extend(token.text.as_bytes());
        }
        let mut bindings = Vec::new();
        for input in &source.inputs {
            check_cancel(cancel)?;
            if let CanonicalOperand::Declaration(id) = input {
                let symbol = self
                    .symbols
                    .definition(id)
                    .map_err(|_| invalid(cancel, "recipe reference"))?;
                bindings.push(key(&symbol, &[])?);
                if let Some(value) = constants.get(id) {
                    direct.extend((bindings.len() as u32).to_le_bytes());
                    direct.extend((value.len() as u32).to_le_bytes());
                    direct.extend(*value);
                }
            }
        }
        for call in &source.calls {
            check_cancel(cancel)?;
            match call {
                CallRequirement::Direct(body) | CallRequirement::RetainedBody(body)
                    if self.role(body) == BodyRole::Ordinary =>
                {
                    let instance = self.symbol(body, cancel)?;
                    bindings.push(key(&instance.declaration, &instance.arguments)?);
                }
                CallRequirement::Native(witness) => bindings.push(key(
                    &witness.import.binding,
                    &witness.import.instance.arguments,
                )?),
                CallRequirement::Interface(call) => bindings.push(Key {
                    owner: call.interface.declaration.module().clone(),
                    symbol: format!("slot.{}", call.method_slot),
                    arguments: vec![Ty::interface(call.interface.clone())],
                }),
                CallRequirement::Operation(call) => {
                    let instance = self.symbol(&call.instance, cancel)?;
                    bindings.push(key(&instance.declaration, &instance.arguments)?);
                }
                CallRequirement::Construction(boxed) => bindings.push(Key {
                    owner: boxed.requirement.interface.declaration.module().clone(),
                    symbol: "dispatch".to_string(),
                    arguments: vec![
                        boxed.requirement.receiver.clone(),
                        Ty::interface(boxed.requirement.interface.clone()),
                    ],
                }),
                _ => {}
            }
        }
        Ok(Recipe {
            cell,
            direct,
            bindings,
        })
    }
}

fn key(id: &DefinitionId, arguments: &[Ty]) -> Result<Key, EmitError> {
    let error = EmitError::UnsupportedMetadata("static binding key");
    let encoding = PortableDefinitionTable::encode([id]).map_err(|_| error)?;
    let data = serialize(&encoding.table)
        .map_err(|_| EmitError::UnsupportedMetadata("static key encoding"))?;
    Ok(Key {
        owner: id.module().clone(),
        symbol: format!("definition.{}", blake3::hash(&data).to_hex()),
        arguments: arguments.to_vec(),
    })
}
