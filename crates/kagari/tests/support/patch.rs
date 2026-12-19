//! Independent producer for selected bodies with installed operand targets.
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    edit::rewrite,
    patch::{Directory, Function, Part, Patch},
    program::{CompactProgram, CompactVTable, contract::BodyRole},
    word::Operands,
};
use kagari_types::ty::Ty;
use std::collections::HashSet;

/// Relocate direct calls to patch-local function numbers. These fixtures
/// supply no exact children and add no declarations or access permissions.
pub fn replacement(
    product: &CompactProgram,
    index: usize,
    cancel: &CancellationToken,
) -> (Patch, HashSet<ModuleIdentity>) {
    bodies(product, &[index], cancel)
}

/// The caller explicitly supplies each exact child of its selected roots.
pub fn bodies(
    product: &CompactProgram,
    selected: &[usize],
    cancel: &CancellationToken,
) -> (Patch, HashSet<ModuleIdentity>) {
    let owner = product.functions[selected[0]].identity.module().clone();
    let module = product
        .modules
        .iter()
        .find(|m| m.identity == owner)
        .unwrap();
    let mut modules: Vec<_> = product
        .modules
        .iter()
        .map(|m| {
            let mut part = Part::new(m.identity.clone());
            part.module.realization_of = m.realization_of.clone();
            part
        })
        .collect();
    let part = modules
        .iter_mut()
        .find(|m| m.module.identity == owner)
        .unwrap();
    part.module.constants = module.constants.clone();
    part.module.structures = module.structures.clone();
    part.module.enumerations = module.enumerations.clone();
    part.module.host_fields = module.host_fields.clone();
    part.import_refs = module
        .native_imports
        .iter()
        .map(|import| import.instance.clone())
        .collect();
    part.cell_refs = module
        .statics
        .iter()
        .map(|cell| Directory::cell_key(&cell.contract.declaration, &cell.arguments).unwrap())
        .collect();
    part.row_refs = module
        .vtables
        .iter()
        .map(|v| {
            let table = match v {
                CompactVTable::Definition(table) => table,
                CompactVTable::Alias(row) => product.modules[row.owner.index()].vtables
                    [row.index as usize]
                    .definition()
                    .unwrap(),
            };
            (table.receiver.clone(), Ty::interface(table.view.clone()))
        })
        .collect();
    let mut functions: Vec<_> = selected
        .iter()
        .map(|&i| Function::Reference(product.functions[i].identity.clone()))
        .collect();
    for (slot, &index) in selected.iter().enumerate() {
        let mut body = product.functions[index].clone();
        assert_eq!(body.identity.module(), &owner);
        rewrite(&mut body, cancel, |mut op| {
            if let Operands::CallDirect { target, .. }
            | Operands::MakeClosure { target, .. }
            | Operands::MakeFuture { target, .. } = &mut op.operands
            {
                let id = &product.functions[*target as usize].identity;
                *target = functions
                    .iter()
                    .position(|f| f.identity() == id)
                    .unwrap_or_else(|| {
                        functions.push(Function::Reference(id.clone()));
                        functions.len() - 1
                    }) as u32;
            }
            vec![(op.opcode, op.operands)]
        })
        .unwrap();
        body.debug = Default::default();
        functions[slot] = match body.role {
            BodyRole::Ordinary => Function::Replace(body),
            _ => Function::Add(body),
        };
    }
    (
        Patch {
            modules,
            functions,
            ..Patch::default()
        },
        HashSet::from([owner]),
    )
}
