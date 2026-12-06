//! Normalize verified declaration leaves without reconstructing alias syntax.

use crate::reload::ReloadValidationError;
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{declarations::TypeDefKind, exec_types::PublicItem, exports::TypeExport};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::collections::{BTreeMap, HashMap};

pub(super) struct TypeDeclarations<'a> {
    items: HashMap<(&'a ModuleIdentity, &'a str), &'a PublicItem>,
}

impl<'a> TypeDeclarations<'a> {
    pub(super) fn new(modules: impl Iterator<Item = &'a BytecodeModule>) -> Self {
        Self {
            items: modules
                .flat_map(|module| {
                    module.public_items.iter().filter_map(|item| {
                        matches!(item, PublicItem::Type(_) | PublicItem::Trait(_))
                            .then_some(((&module.identity, item.name()), item))
                    })
                })
                .collect(),
        }
    }

    pub(super) fn normalize(
        &self,
        export: &TypeExport,
    ) -> Result<TypeExport, ReloadValidationError> {
        let TypeExport::Declaration(id) = export else {
            return Ok(export.clone());
        };
        let invalid = ReloadValidationError::PublicExportMismatch;
        let segments = id.segments();
        let [segment] = segments.as_slice() else {
            return Err(invalid);
        };
        let item = self
            .items
            .get(&(id.module(), segment.name))
            .ok_or_else(|| invalid.clone())?;
        let nominal = NominalTy {
            declaration: id.clone(),
            arguments: Vec::new(),
            associated_types: BTreeMap::new(),
        };
        // Public ABI validation separately preserves the owning declaration's
        // binders, bounds and members. An open declaration must not collapse into
        // any one closed application, even if that application has the same owner.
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
                TypeDefKind::Native(_) => return Err(invalid),
            },
            PublicItem::Trait(record) if record.generic_params.is_empty() => Ty::interface(nominal),
            PublicItem::Type(_) | PublicItem::Trait(_) => return Ok(export.clone()),
            _ => return Err(invalid),
        };
        Ok(TypeExport::Closed(ty))
    }
}
