//! Direct module edges include the concrete types introduced by substitution.
//! Retain declared edges as well, including modules without executable bodies.
use super::{Links, definitions::declaration, invalid};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{
        CompactProgram, CompactTarget, CompactVTable, ModuleRef,
        contract::{ExportTarget, Shape},
    },
    word::{Operands, decode_at},
};
use kagari_exec::ids::FunctionRef;
use kagari_types::visibility::Visibility;
use std::collections::{BTreeSet, HashSet};

impl Links<'_> {
    pub(super) fn dependencies(
        &self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        assign_realizations(program, cancel)?;
        let mut reach = vec![None; program.functions.len()];
        let mut functions = vec![Vec::new(); program.modules.len()];
        for body in &program.functions {
            check_cancel(cancel)?;
            functions[self.modules[body.identity.module()]].push(body);
        }
        let owner = |id: FunctionRef| self.modules[program.functions[id.index()].identity.module()];
        let supplier = |target: CompactTarget| match target {
            CompactTarget::Function(id) => owner(id),
            CompactTarget::Native(row) => row.owner.index(),
        };
        for (index, module) in program.modules.iter_mut().enumerate() {
            check_cancel(cancel)?;
            let mut edges = module
                .dependencies
                .iter()
                .map(|id| id.index())
                .collect::<BTreeSet<_>>();
            let mut pending = Vec::new();
            for body in &functions[index] {
                body.visit_types(&mut |ty| pending.push(ty.clone()));
                let mut pc = 0;
                while pc < body.words.len() {
                    check_cancel(cancel)?;
                    let op = decode_at(&body.words, pc)
                        .map_err(|_| invalid(cancel, "instruction relocation"))?;
                    if let Operands::CallDirect { target, .. }
                    | Operands::MakeClosure { target, .. }
                    | Operands::MakeFuture { target, .. } = op.operands
                    {
                        let target = target as usize;
                        let to = owner(FunctionRef::new(target));
                        edges.insert(to);
                        // A default implementation can be emitted next to the
                        // receiver, away from helpers in its lexical module.
                        // Encode the minimum reach required by its checked calls.
                        if to != index {
                            if module.identity.package()
                                != program.functions[target].identity.module().package()
                            {
                                reach[target] = Some(Visibility::Public);
                            } else {
                                reach[target].get_or_insert(Visibility::PublicCrate);
                            }
                        }
                    }
                    pc = op.next_pc;
                }
            }
            module.visit_types(&mut |ty| pending.push(ty.clone()));
            let mut seen = HashSet::new();
            while let Some(ty) = pending.pop() {
                check_cancel(cancel)?;
                if seen.insert(ty.clone()) {
                    if let Some((id, _)) = declaration(&ty) {
                        edges.insert(self.modules[id.module()]);
                    }
                    ty.for_each_child(|child| pending.push(child.clone()));
                }
            }
            for table in &module.vtables {
                check_cancel(cancel)?;
                match table {
                    CompactVTable::Alias(row) => {
                        edges.insert(row.owner.index());
                    }
                    CompactVTable::Definition(table) => {
                        edges.extend(table.parents.iter().map(|row| row.owner.index()));
                        edges.extend(table.targets.iter().copied().map(supplier));
                    }
                }
            }
            for slot in &module.statics {
                check_cancel(cancel)?;
                edges.insert(owner(slot.initializer));
                edges.extend(slot.permitted.iter().flatten().copied().map(owner));
            }
            for native in &module.native_imports {
                check_cancel(cancel)?;
                edges.insert(
                    *self
                        .modules
                        .get(native.instance.module())
                        .ok_or_else(|| invalid(cancel, "missing native binding owner"))?,
                );
                edges.extend(native.callbacks.iter().copied().map(supplier));
                edges.extend(native.result_adapter.map(|row| row.owner.index()));
            }
            for export in &module.exports {
                check_cancel(cancel)?;
                edges.insert(match export.target {
                    ExportTarget::Module(id) => id.index(),
                    ExportTarget::Type { .. } => continue,
                    ExportTarget::Function(id) => owner(id),
                    ExportTarget::Constant(row)
                    | ExportTarget::Static(row)
                    | ExportTarget::Native(row) => row.owner.index(),
                    ExportTarget::Member { target, .. } => supplier(target),
                });
            }
            edges.remove(&index);
            module.dependencies = edges.into_iter().map(ModuleRef::new).collect();
        }
        for (body, needed) in program.functions.iter_mut().zip(reach) {
            check_cancel(cancel)?;
            if let Some(needed) = needed
                && (body.access == Visibility::Private || needed == Visibility::Public)
            {
                body.access = needed;
            }
        }
        Ok(())
    }
}

/// Select F4 ownership once, before verification and fingerprinting. An
/// installed namespace is a binding key within the client package. A
/// subsequent conversion between package and application keeps that choice.
fn assign_realizations(
    program: &mut CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), EmitError> {
    let root = program.modules[program.root.index()]
        .identity
        .package()
        .clone();
    let mut installed = HashSet::new();
    for module in &program.modules {
        check_cancel(cancel)?;
        for layout in &module.layouts {
            if let Shape::Service { binding, .. } = &layout.shape {
                installed.insert(binding.owner.package().clone());
            }
        }
        for import in &module.native_imports {
            installed.insert(import.instance.module().package().clone());
        }
    }
    for module in &mut program.modules {
        check_cancel(cancel)?;
        let id = module.identity.package();
        if id != &root
            && (matches!(id.as_str(), "kagari-core" | "kagari-alloc" | "kagari-std")
                || installed.contains(id))
        {
            module.realization_of = Some(root.clone());
        }
    }
    Ok(())
}
