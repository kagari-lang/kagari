//! Lower nominal declarations once, independently of public export authority.

use crate::source::{
    admission::CheckedModule,
    lower::{
        MirLoweringError,
        abi::{abi_parameters, abi_type, checked_bounds},
    },
    types::native_representation,
};
use kagari_exec::declarations::{FieldDef, TypeDeclaration, TypeDef, TypeDefKind};
use kagari_hir::hir::item::Item;
use kagari_sema::{aggregates::CatalogView, resolver::resolved::ResolvedName};
use kagari_types::{declaration::VariantDef, visibility::Visibility};

pub(super) fn lower(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    item: Item,
) -> Result<(Visibility, TypeDeclaration), MirLoweringError> {
    let headers = module.headers();
    let environment = module.environment();

    let identity = |name| {
        environment
            .definition(name)
            .expect("admitted nominal identity")
    };
    let (declaration, visibility, definition) = match item {
        Item::Struct(id) => {
            let item = &headers.structs[id.index()];
            let declaration = identity(ResolvedName::Struct(id));
            let signature = catalog
                .structure(declaration)
                .expect("admitted struct contract");
            (
                declaration,
                item.visibility,
                TypeDef {
                    name: item.name.clone(),
                    kind: if signature.is_value {
                        TypeDefKind::ValueStruct
                    } else {
                        TypeDefKind::Struct
                    },
                    generic_params: abi_parameters(&signature.generic_params),
                    bounds: checked_bounds(catalog, &signature.bounds),
                    fields: signature
                        .fields
                        .iter()
                        .map(|field| FieldDef {
                            host_policy: None,
                            visibility: field.visibility,
                            name: field.name.clone(),
                            ty: abi_type(catalog, &field.ty),
                            mutable: field.writeability.is_var(),
                        })
                        .collect(),
                    variants: Vec::new(),
                },
            )
        }
        Item::Enum(id) => {
            let item = &headers.enums[id.index()];
            let declaration = identity(ResolvedName::Enum(id));
            let signature = catalog
                .enumeration(declaration)
                .expect("admitted enum contract");
            (
                declaration,
                item.visibility,
                TypeDef {
                    name: item.name.clone(),
                    kind: TypeDefKind::Enum,
                    generic_params: abi_parameters(&signature.generic_params),
                    bounds: checked_bounds(catalog, &signature.bounds),
                    fields: Vec::new(),
                    variants: signature
                        .variants
                        .iter()
                        .map(|variant| VariantDef {
                            shape: variant.shape.clone(),
                            name: variant.name.clone(),
                            payload: variant
                                .payload
                                .iter()
                                .map(|ty| abi_type(catalog, ty))
                                .collect(),
                        })
                        .collect(),
                },
            )
        }
        Item::NativeType(id) => {
            let item = &headers.native_types[id.index()];
            let declaration = identity(ResolvedName::NativeType(id));
            let signature = catalog
                .native_type(declaration)
                .expect("admitted native type contract");
            let definition = if signature.is_host {
                let schema = module
                    .registered_host_schemas()
                    .iter()
                    .find(|schema| &schema.declaration == declaration)
                    .ok_or_else(|| MirLoweringError::MissingHostDeclaration(declaration.clone()))?;
                schema.definition.clone()
            } else {
                TypeDef {
                    name: item.name.clone(),
                    kind: native_representation(declaration),
                    generic_params: abi_parameters(&signature.generic_params),
                    bounds: checked_bounds(catalog, &signature.bounds),
                    fields: Vec::new(),
                    variants: Vec::new(),
                }
            };
            (declaration, item.visibility, definition)
        }
        _ => unreachable!("nominal type declaration"),
    };
    Ok((
        visibility,
        TypeDeclaration {
            declaration: declaration.clone(),
            definition,
        },
    ))
}
