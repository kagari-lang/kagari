//! Lower public bindings by canonical declaration, independently of source addresses.

use crate::source::{admission::CheckedCompilation, lower::ModuleLoweringProducts};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_bytecode::patch::Contracts;
use kagari_exec::exports::{ExportNamespace, ProgramExports, TypeExport};
use kagari_sema::program::{
    exports::{ExportNamespace as SourceNamespace, TypeExport as SourceTypeExport},
    update::SourceChanges,
};
use kagari_types::ty::{Ty, TyKind, substitution::TypeTransformError};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

pub(super) fn lower(
    program: &CheckedCompilation<'_>,
    cancel: &CancellationToken,
) -> Result<ProgramExports, DefinitionReferenceError> {
    Ok(ProgramExports {
        namespaces: project(program.exports().namespaces(), cancel)?,
        entry: program.exports().entry().cloned(),
    })
}

/// Include new bindings and all paths to newly materialized applications.
/// Replacing an installed function needs no new public names.
pub(super) fn for_changes<'a>(
    program: &CheckedCompilation<'_>,
    products: impl Iterator<Item = ModuleLoweringProducts<'a>>,
    base: &Contracts,
    changes: &SourceChanges,
    cancel: &CancellationToken,
) -> Result<ProgramExports, DefinitionReferenceError> {
    let mut namespaces = project(&changes.export_paths, cancel)?;
    let mut emitted = HashSet::new();
    for module in products {
        for body in module.functions {
            check_cancel(cancel)?;
            let key = &body.instance;
            if key.generated.is_none()
                && key.declaration.kind() == Some(DefinitionKind::Function)
                && base.slot(key).is_none()
            {
                emitted.insert(&key.declaration);
            }
        }
        for declaration in module
            .structures
            .iter()
            .map(|layout| &layout.declaration)
            .chain(module.enumerations.iter().map(|layout| &layout.declaration))
        {
            check_cancel(cancel)?;
            emitted.insert(declaration);
        }
    }
    for id in emitted {
        check_cancel(cancel)?;
        let function = id.kind() == Some(DefinitionKind::Function);
        let mut expose = |owner: &ModuleIdentity, name: &str| {
            let namespace = namespaces.entry(owner.clone()).or_default();
            if function {
                namespace.functions.insert(name.to_owned(), id.clone());
            } else {
                namespace
                    .types
                    .insert(name.to_owned(), TypeExport::Declaration(id.clone()));
            }
        };
        if let Some(name) = id.name()
            && let Some(namespace) = program.exports().namespaces().get(id.module())
            && (if function {
                namespace.functions.get(name) == Some(id)
            } else {
                matches!(namespace.types.get(name), Some(SourceTypeExport::Declaration(target)) if target == id)
            })
        {
            expose(id.module(), name);
        }
        for (owner, name) in program.aliases(id) {
            check_cancel(cancel)?;
            expose(owner, name);
        }
    }
    Ok(ProgramExports {
        namespaces,
        entry: None,
    })
}

fn project(
    names: &BTreeMap<ModuleIdentity, Arc<SourceNamespace>>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<ModuleIdentity, ExportNamespace>, DefinitionReferenceError> {
    let mut result = BTreeMap::new();
    for (owner, namespace) in names {
        check_cancel(cancel)?;
        // Constructor paths are source-only. Only the Type winner can expose a layout.
        let mut projected = ExportNamespace {
            modules: namespace.modules.clone(),
            data: namespace.data.clone(),
            ..Default::default()
        };
        for (name, id) in &namespace.functions {
            check_cancel(cancel)?;
            projected.functions.insert(name.clone(), id.clone());
        }
        for (name, export) in &namespace.types {
            check_cancel(cancel)?;
            let export = match export {
                SourceTypeExport::Declaration(id) => TypeExport::Declaration(id.clone()),
                SourceTypeExport::Closed(ty) => TypeExport::Closed(ty.clone()),
                SourceTypeExport::OpenAlias { arity } => TypeExport::OpenAlias { arity: *arity },
            };
            projected.types.insert(name.clone(), export);
        }
        result.insert(owner.clone(), projected);
    }
    Ok(result)
}

/// Export-only applications use the supplying module's ordinary bounded layout queue.
/// Structs need binding layouts; enums also supply payload evidence for structural
/// application-bound proofs. This includes nested applications without granting
/// object authority to non-object aliases. Open aliases never contribute a template.
pub(super) fn layout_requests(
    exports: &ProgramExports,
    cancel: &CancellationToken,
) -> Result<Vec<Ty>, DefinitionReferenceError> {
    requested_types(
        exports
            .namespaces
            .values()
            .flat_map(|ns| ns.types.values())
            .filter_map(|export| match export {
                TypeExport::Closed(ty) => Some(ty),
                _ => None,
            }),
        cancel,
    )
}

pub(super) fn requested_types<'a>(
    types: impl Iterator<Item = &'a Ty>,
    cancel: &CancellationToken,
) -> Result<Vec<Ty>, DefinitionReferenceError> {
    let mut roots = HashSet::new();
    for ty in types {
        check_cancel(cancel)?;
        if !ty.within_wire_limits() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            check_cancel(cancel)?;
            match ty.kind() {
                TyKind::Struct(nominal)
                | TyKind::ValueStruct(nominal)
                | TyKind::Enum(nominal)
                | TyKind::Trait(nominal)
                | TyKind::NativeObject(nominal) => {
                    if matches!(
                        (ty).kind(),
                        TyKind::Struct(_) | TyKind::ValueStruct(_) | TyKind::Enum(_)
                    ) {
                        roots.insert(ty.clone());
                    }
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Array(target) => pending.push(target),

                TyKind::Builtin(_) | TyKind::Host(_) => {}
                TyKind::Parameter(_)
                | TyKind::SelfType(_)
                | TyKind::Projection { .. }
                | TyKind::Infer(_)
                | TyKind::Unknown
                | TyKind::Error => {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
            }
        }
    }
    let mut roots = roots.into_iter().collect::<Vec<_>>();
    let mut failure = None;
    roots.sort_by(|left, right| {
        left.canonical_cmp(right, cancel).unwrap_or_else(|error| {
            failure = Some(error);
            Ordering::Equal
        })
    });
    if let Some(error) = failure {
        return Err(match error {
            TypeTransformError::Cancelled => DefinitionReferenceError::Cancelled,
            _ => DefinitionReferenceError::InvalidContract,
        });
    }

    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        source::unit,
        tests::common::{bare_compilation, bare_program},
    };

    #[test]
    fn unit_constructor_changes_the_library_interface_but_not_executable_exports() {
        let cancel = CancellationToken::default();
        let project = |text| {
            let program = bare_program(text);
            let checked = bare_compilation(&program);
            let library = unit::project(&checked, checked.root().package(), &cancel).unwrap();
            (library.interface, lower(&checked, &cancel).unwrap())
        };
        let (record, before) = project("pub struct Token {}");
        let (unit, after) = project("pub struct Token;");
        assert_ne!(record, unit);
        assert_eq!(before, after);
    }
}
