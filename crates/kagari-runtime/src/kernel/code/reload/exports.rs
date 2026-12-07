//! Compact public-namespace inclusion, independent of executable indices.
use std::collections::{BTreeMap, HashMap, HashSet};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_exec::{
    declarations::{FnDecl, TypeDefKind},
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        ModuleContract, PublicItem,
        named::{
            NamedContract,
            correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
        },
    },
    exports::{ProgramExports, TypeExport},
};
use kagari_types::{
    callable::Signature,
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericBound, NominalTy, Ty},
};

use crate::kernel::code::{LinkError, poll};

type Modules<'a> = HashMap<&'a ModuleIdentity, &'a ModuleContract>;

pub(super) fn check(
    root: &ModuleIdentity,
    old: &ProgramExports,
    new: &ProgramExports,
    old_modules: &Modules<'_>,
    new_modules: &Modules<'_>,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let binder = DefinitionId::root(ModuleIdentity::single_file("compact-reload-export-binder"))
        .and_then(|root| root.child(DefinitionKind::Function, "binder", 0))
        .map_err(|_| DefinitionReferenceError::InvalidContract)?;
    let old_symbols = Symbols::new(old, old_modules, &binder, cancel)?;
    let new_symbols = Symbols::new(new, new_modules, &binder, cancel)?;
    if let Some(old_entry) = &old.entry {
        let new_entry = new.entry.as_ref().ok_or(LinkError::IncompatibleExports)?;
        if old_symbols.functions[old_entry] != new_symbols.functions[new_entry] {
            return Err(LinkError::IncompatibleExports);
        }
    }
    if old.namespaces.is_empty() {
        return Ok(());
    }
    let mut walk = Walk {
        remaining: MAX_TABLE_RECORDS,
        seen: HashSet::new(),
        pending: Vec::new(),
        cancel,
    };
    walk.enqueue(root, root)?;
    // Old canonical namespaces must remain query starts even when aliases now
    // lead somewhere else. Directional inclusion is bounded in cyclic graphs.
    for identity in old.namespaces.keys() {
        walk.enqueue(identity, identity)?;
    }
    while let Some((left, right)) = walk.pending.pop() {
        let a = &old.namespaces[left];
        let b = new
            .namespaces
            .get(right)
            .ok_or(LinkError::IncompatibleExports)?;
        for (name, target) in &a.functions {
            walk.charge()?;
            let next = b
                .functions
                .get(name)
                .ok_or(LinkError::IncompatibleExports)?;
            if old_symbols.functions[target] != new_symbols.functions[next] {
                return Err(LinkError::IncompatibleExports);
            }
        }
        for (name, target) in &a.types {
            walk.charge()?;
            let next = b.types.get(name).ok_or(LinkError::IncompatibleExports)?;
            if old_symbols.normalize_type(target)? != new_symbols.normalize_type(next)? {
                return Err(LinkError::IncompatibleExports);
            }
        }
        for (name, left) in &a.modules {
            let right = b.modules.get(name).ok_or(LinkError::IncompatibleExports)?;
            walk.enqueue(left, right)?;
        }
    }
    Ok(())
}

struct Walk<'a> {
    remaining: usize,
    seen: HashSet<(&'a ModuleIdentity, &'a ModuleIdentity)>,
    pending: Vec<(&'a ModuleIdentity, &'a ModuleIdentity)>,
    cancel: &'a CancellationToken,
}

impl<'a> Walk<'a> {
    fn charge(&mut self) -> Result<(), LinkError> {
        poll(self.cancel)?;
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(LinkError::ExportComparisonLimit)?;
        Ok(())
    }

    fn enqueue(
        &mut self,
        left: &'a ModuleIdentity,
        right: &'a ModuleIdentity,
    ) -> Result<(), LinkError> {
        self.charge()?;
        if self.seen.insert((left, right)) {
            self.pending.push((left, right));
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct FunctionContract {
    signature: Signature,
    generic_count: usize,
    bounds: Vec<GenericBound>,
}

struct Symbols<'a> {
    functions: HashMap<&'a DefinitionId, FunctionContract>,
    types: HashMap<(&'a ModuleIdentity, DefinitionKind, &'a str), &'a PublicItem>,
}

impl<'a> Symbols<'a> {
    fn new(
        exports: &'a ProgramExports,
        modules: &Modules<'a>,
        binder: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut declarations = HashMap::new();
        let mut types = HashMap::new();
        for (&identity, &module) in modules {
            for record in &module.named_declarations {
                poll(cancel)?;
                if let NamedContract::Function(function) = &record.contract {
                    declarations.insert(&record.declaration, function);
                }
            }
            for item in &module.public_items {
                poll(cancel)?;
                let kind = match item {
                    PublicItem::Type(record) => record.kind.definition_kind(),
                    PublicItem::Trait(_) => DefinitionKind::Trait,
                    _ => continue,
                };
                types.insert((identity, kind, item.name()), item);
            }
        }
        let mut functions = HashMap::new();
        for id in exports
            .namespaces
            .values()
            .flat_map(|namespace| namespace.functions.values())
            .chain(&exports.entry)
        {
            poll(cancel)?;
            if !functions.contains_key(id) {
                let declaration = declarations.get(id).ok_or(LinkError::IncompatibleExports)?;
                functions.insert(id, function_contract(declaration, binder, cancel)?);
            }
        }
        Ok(Self { functions, types })
    }

    fn normalize_type(&self, export: &TypeExport) -> Result<TypeExport, LinkError> {
        let TypeExport::Declaration(id) = export else {
            return Ok(export.clone());
        };
        let name = id.name().ok_or(LinkError::IncompatibleExports)?;
        let kind = id.kind().ok_or(LinkError::IncompatibleExports)?;
        let item = self
            .types
            .get(&(id.module(), kind, name))
            .ok_or(LinkError::IncompatibleExports)?;
        let nominal = NominalTy {
            declaration: id.clone(),
            arguments: Vec::new(),
            associated_types: BTreeMap::new(),
        };
        let ty = match item {
            PublicItem::Type(record) if record.generic_params.is_empty() => match record.kind {
                TypeDefKind::Struct => Ty::structure(nominal),
                TypeDefKind::Enum => Ty::enumeration(nominal),
                TypeDefKind::NativeStorage(_) => Ty::native_object(nominal),
                TypeDefKind::Host(_) => Ty::host(id.clone()),
                TypeDefKind::Native(NativeTypeConstructor::String) => {
                    Ty::builtin(BuiltinType::String)
                }
                TypeDefKind::Native(NativeTypeConstructor::Range(RangeKind::Full)) => {
                    Ty::range(Box::new(Ty::builtin(BuiltinType::Unit)), RangeKind::Full)
                }
                TypeDefKind::Native(_) => return Err(LinkError::IncompatibleExports),
            },
            PublicItem::Trait(record) if record.generic_params.is_empty() => Ty::interface(nominal),
            PublicItem::Type(_) | PublicItem::Trait(_) => return Ok(export.clone()),
            _ => return Err(LinkError::IncompatibleExports),
        };
        Ok(TypeExport::Closed(ty))
    }
}

fn function_contract(
    function: &FnDecl,
    binder: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<FunctionContract, LinkError> {
    let owners = function
        .signature
        .generic_params
        .iter()
        .map(|parameter| {
            parameter
                .owner
                .authored()
                .ok_or(LinkError::IncompatibleExports)
        })
        .collect::<Result<HashSet<_>, _>>()?;
    let signature = if owners.is_empty() {
        function.signature.clone()
    } else {
        function
            .normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| Ok(if owners.contains(id) { binder } else { id }.clone()),
                cancel,
            ))?
            .signature
    };
    Ok(FunctionContract {
        generic_count: signature.generic_params.len(),
        signature: Signature {
            params: signature.params.into_iter().map(|param| param.ty).collect(),
            result: signature.return_type,
        },
        bounds: signature.bounds,
    })
}
