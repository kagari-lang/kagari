//! Direct module edges include the concrete types introduced by substitution.
//! Retain declared edges as well, including modules without executable bodies.
use super::{Links, definitions::declaration, invalid};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{
    CompactFunction, CompactModule, CompactProgram, CompactTarget, CompactVTable, ModuleRef,
    contract::{ExportTarget, Shape},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::visibility::Visibility;
use std::collections::{BTreeSet, HashSet};

impl Links<'_> {
    /// A relocated trait default can call a private helper in its authored
    /// module. Project that reach from the emitted operand on both paths.
    /// P3 obtains the original access of replacements from the installation.
    pub(in crate::bytecode::compact_emit) fn direct_edges(
        &self,
        modules: &mut [CompactModule],
        functions: &mut [CompactFunction],
        foreign: Vec<(usize, HashSet<FunctionRef>)>,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for (caller, targets) in foreign {
            let module = &mut modules[caller];
            for target in targets {
                check_cancel(cancel)?;
                let body = &mut functions[target.index()];
                let supplier = body.identity.module();
                if supplier == &module.identity {
                    continue;
                }
                module.dependencies.push(self.module_ref(supplier));
                if supplier.package() != module.identity.package() {
                    body.access = Visibility::Public;
                } else if body.access == Visibility::Private {
                    body.access = Visibility::PublicCrate;
                }
            }
        }
        Ok(())
    }

    pub(super) fn dependencies(
        &self,
        program: &mut CompactProgram,
        references: &[Option<ConcreteFunctionIdentity>],
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        if self.delta.is_none() {
            assign_realizations(program, cancel)?;
        }
        let mut functions = vec![Vec::new(); program.modules.len()];
        for body in &program.functions {
            check_cancel(cancel)?;
            functions[self.modules[body.identity.module()]].push(body);
        }
        let owner = |id: FunctionRef| match program.functions.get(id.index()) {
            Some(body) => self.modules[body.identity.module()],
            None => {
                let key = references[id.index() - program.functions.len()]
                    .as_ref()
                    .expect("dense patch references");
                self.modules[key.module()]
            }
        };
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
            }
            module.visit_types(&mut |ty| pending.push(ty.clone()));
            let mut seen = HashSet::new();
            while let Some(ty) = pending.pop() {
                check_cancel(cancel)?;
                if seen.insert(ty.clone()) {
                    if let Some((id, _)) = declaration(&ty) {
                        // ABI completion can resolve an installed type whose
                        // supplier has no ordinal in this sparse emission.
                        if let Some(&owner) = self.modules.get(id.module()) {
                            edges.insert(owner);
                        } else if self.delta.is_none() {
                            return Err(invalid(cancel, "missing type supplier"));
                        }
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
