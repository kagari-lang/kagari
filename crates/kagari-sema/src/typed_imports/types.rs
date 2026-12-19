//! Nominal type imports are built from declarations, before signature checking.

use crate::{
    db::declarations::DeclaredModule,
    declarations::{Declaration, DeclarationId},
    language::types::TypeConstructor,
    resolver::resolved::ResolvedName,
    typeck::{associated, supertraits::trait_supertrait_surface},
    types::AssociatedTypeParameters,
};
use kagari_hir::{
    collections::HashMap,
    imports::scope::DeclarationNames,
    imports::{SourceDeclRef, SourceItem},
};
use kagari_types::ty::{NominalTy, Ty, TyKind};

use std::{collections::BTreeMap, sync::Arc};
use {
    kagari_base::{
        cancellation::{CancellationToken, Cancelled},
        identity::definition::DefinitionId,
    },
    kagari_source::identity::FileId,
};

/// A foreign nominal declaration surface prepared before function signature checking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedType {
    /// Installed storage/type descriptor when this is a registered native-backed type.
    pub(crate) native_type: Option<TypeConstructor>,
    /// Declaration-owned binders and constraints for parameterized associated types.
    pub family_inputs: BTreeMap<String, AssociatedTypeParameters>,
    /// Canonical source declaration address.
    pub id: SourceDeclRef,
    /// Definition and source-site metadata at the original declaration.
    pub declaration: Declaration,
    /// Semantic nominal/type surface with its generic arguments.
    pub ty: Ty,
    /// Trait method names and semantic identities.
    pub trait_methods: Vec<ImportedTraitMethod>,
    /// Names of declared associated types.
    pub associated_types: Vec<String>,
    /// Prepared parent trait applications.
    pub supertraits: Vec<NominalTy>,
}

/// A method-name/definition pair on an imported trait surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedTraitMethod {
    /// Member spelling within the trait.
    pub name: String,
    /// Canonical semantic identity of the method.
    pub declaration: DefinitionId,
}

/// Canonical type/variant projections shared across importer aliases.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedTypes {
    // Canonical declarations share one surface across local import spellings.
    resolutions: HashMap<DefinitionId, ImportedType>,
    nominal_types: HashMap<DefinitionId, ImportedType>,
    variants: HashMap<DefinitionId, Declaration>,
    /// Canonical templates, including this unit's aliases and dependency aliases.
    pub(crate) aliases: Arc<HashMap<DefinitionId, aliases::CanonicalAlias>>,
}

/// Complete type surfaces tied to the exact declaration-stage modules of one workspace.
pub(crate) struct WorkspaceTypeSurfaces<'a>(TypeSurfaceData<'a>);

struct TypeCatalogDraft<'a> {
    data: TypeSurfaceData<'a>,
}

struct TypeSurfaceData<'a> {
    modules: HashMap<FileId, &'a DeclaredModule>,
    surfaces: HashMap<DefinitionId, ImportedType>,
    aliases: Arc<HashMap<DefinitionId, aliases::CanonicalAlias>>,
}

/// Refined import data independent of declaration/navigation records.
#[derive(Debug, Default)]
pub(crate) struct PureTypeSurfaces {
    aliases: Arc<HashMap<DefinitionId, aliases::CanonicalAlias>>,
    traits: HashMap<DefinitionId, TraitPredicates>,
}

#[derive(Debug)]
struct TraitPredicates {
    parents: Vec<NominalTy>,
    families: BTreeMap<String, AssociatedTypeParameters>,
}

impl<'a> WorkspaceTypeSurfaces<'a> {
    /// Builds a complete snapshot. The second result reports whether replay bound
    /// successfully to the current declaration inventory.
    pub(crate) fn prepare(
        modules: impl IntoIterator<Item = &'a DeclaredModule>,
        replay: Option<&PureTypeSurfaces>,
        cancel: &CancellationToken,
    ) -> Result<(Self, bool), Cancelled> {
        cancel.check()?;
        let mut draft = TypeCatalogDraft {
            data: TypeSurfaceData {
                modules: modules
                    .into_iter()
                    .map(|module| (module.lowered.source.id(), module))
                    .collect(),
                surfaces: HashMap::default(),
                aliases: Arc::default(),
            },
        };
        let restored = match replay {
            Some(pure) => draft.restore_surfaces(pure, cancel)?,
            None => false,
        };
        if !restored {
            draft.prepare_surfaces(cancel)?;
        }
        cancel.check()?;
        Ok((Self(draft.data), restored))
    }

    /// Projects reachable type/variant declarations and required parent trait surfaces for an importer.
    pub(crate) fn bindings(
        &self,
        names: &DeclarationNames,
        cancel: &CancellationToken,
    ) -> Result<ImportedTypes, Cancelled> {
        self.0.bindings(names, cancel)
    }

    pub(crate) fn pure_surfaces(
        &self,
        cancel: &CancellationToken,
    ) -> Result<PureTypeSurfaces, Cancelled> {
        let traits = self
            .0
            .surfaces
            .iter()
            .map(|(id, surface)| {
                cancel.check()?;
                Ok((
                    id.clone(),
                    TraitPredicates {
                        parents: surface.supertraits.clone(),
                        families: surface.family_inputs.clone(),
                    },
                ))
            })
            .collect::<Result<_, Cancelled>>()?;
        let aliases = self.0.aliases.clone();
        cancel.check()?;
        Ok(PureTypeSurfaces { aliases, traits })
    }
}

impl TypeSurfaceData<'_> {
    fn bindings(
        &self,
        names: &DeclarationNames,
        cancel: &CancellationToken,
    ) -> Result<ImportedTypes, Cancelled> {
        let mut result = ImportedTypes {
            aliases: self.aliases.clone(),
            ..Default::default()
        };
        for source in names.imports.foreign_sources() {
            cancel.check()?;
            if let Some(ty) = self.resolve(&source, cancel)?
                && let DeclarationId::Definition(id) = &ty.declaration.id
            {
                result.resolutions.insert(id.clone(), ty);
            }
            if let SourceItem::Variant(variant) = source.item
                && let Some(module) = self.modules.get(&source.unit.file)
                && source
                    .unit
                    .matches(&module.lowered, &module.names.facts.catalog)
                && let Some(declaration) = module.declarations.variant(variant)
                && let DeclarationId::Definition(id) = &declaration.id
            {
                result.variants.insert(id.clone(), declaration.clone());
            }
        }
        let mut pending = result
            .resolutions
            .values()
            .filter_map(|item| match item.ty.kind() {
                TyKind::Trait(ty) => Some(ty.declaration.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        // Local projections must observe the same refined generation as imports,
        // including during alias preparation when the draft has only some aliases.
        if let Some(unit) = names.items.source_unit()
            && let Some(module) = self.modules.get(&unit.file)
        {
            pending.extend(
                module
                    .lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .filter_map(|trait_| {
                        module
                            .declarations
                            .definition(ResolvedName::Trait(trait_.id))
                            .cloned()
                    }),
            );
        }
        while let Some(id) = pending.pop() {
            cancel.check()?;
            if result.nominal_types.contains_key(&id) {
                continue;
            }
            let Some(item) = self.surfaces.get(&id) else {
                continue;
            };
            pending.extend(
                item.supertraits
                    .iter()
                    .map(|parent| parent.declaration.clone()),
            );
            for inputs in item.family_inputs.values() {
                for constraints in inputs.bounds.values() {
                    pending.extend(constraints.iter().map(|bound| bound.declaration.clone()));
                }
            }
            result.nominal_types.insert(id, item.clone());
        }
        Ok(result)
    }

    fn resolve(
        &self,
        target: &SourceDeclRef,
        cancel: &CancellationToken,
    ) -> Result<Option<ImportedType>, Cancelled> {
        cancel.check()?;
        let Some(module) = self.modules.get(&target.unit.file) else {
            return Ok(None);
        };
        if !target
            .unit
            .matches(&module.lowered, &module.names.facts.catalog)
        {
            return Ok(None);
        }
        let item = target.item;
        let source = *target;
        if let SourceItem::TypeAlias(id) = item {
            let declaration = module
                .declarations
                .target(ResolvedName::TypeAlias(id))
                .cloned();
            return Ok(declaration.map(|declaration| {
                let identity = module
                    .declarations
                    .definition(ResolvedName::TypeAlias(id))
                    .expect("alias declaration");
                ImportedType {
                    native_type: None,
                    family_inputs: Default::default(),
                    id: source,
                    declaration,
                    ty: self
                        .aliases
                        .get(identity)
                        .map_or(Ty::error(), |alias| alias.target.clone()),
                    trait_methods: Vec::new(),
                    associated_types: Vec::new(),
                    supertraits: Vec::new(),
                }
            }));
        }
        let Some(surface) = Self::surface(module, source) else {
            return Ok(None);
        };
        let imported = module
            .declarations
            .definition(match item {
                SourceItem::Struct(id) => ResolvedName::Struct(id),
                SourceItem::Enum(id) => ResolvedName::Enum(id),
                SourceItem::Trait(id) => ResolvedName::Trait(id),
                _ => return Ok(Some(surface)),
            })
            .and_then(|id| self.surfaces.get(id))
            .cloned();
        Ok(Some(imported.unwrap_or(surface)))
    }

    fn surface(module: &DeclaredModule, source: SourceDeclRef) -> Option<ImportedType> {
        let item = source.item;
        let resolved = match item {
            SourceItem::NativeType(id) => ResolvedName::NativeType(id),
            SourceItem::Struct(id) => ResolvedName::Struct(id),
            SourceItem::Enum(id) => ResolvedName::Enum(id),
            SourceItem::Trait(id) => ResolvedName::Trait(id),
            _ => return None,
        };
        let declaration = module.declarations.target(resolved)?;
        let DeclarationId::Definition(identity) = &declaration.id else {
            return None;
        };
        let native_type = match item {
            SourceItem::NativeType(id) => module.declarations.native_type(id),
            _ => None,
        };
        let nominal = NominalTy {
            associated_types: Default::default(),
            declaration: identity.clone(),
            arguments: module
                .declarations
                .parameters_of(identity)
                .into_iter()
                .map(|param| param.as_type())
                .collect(),
        };
        let ty = match item {
            _ if native_type.is_some() => native_type.clone()?.apply(&nominal.arguments)?,
            SourceItem::NativeType(_) => Ty::native_object(nominal),
            SourceItem::Struct(_) => Ty::structure(nominal),
            SourceItem::Enum(_) => Ty::enumeration(nominal),
            SourceItem::Trait(_) => Ty::interface(nominal),
            _ => return None,
        };
        Some(ImportedType {
            native_type,
            family_inputs: match item {
                SourceItem::Trait(id) => module
                    .lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| item.id == id)
                    .into_iter()
                    .flat_map(|item| &item.associated_types)
                    .filter(|member| !member.generic_params.is_empty())
                    .map(|member| {
                        (
                            member.name.clone(),
                            AssociatedTypeParameters {
                                parameters: member
                                    .generic_params
                                    .iter()
                                    .filter_map(|param| module.declarations.generic_type(*param))
                                    .collect(),
                                bounds: Default::default(),
                            },
                        )
                    })
                    .collect(),
                _ => Default::default(),
            },
            supertraits: Vec::new(),
            associated_types: match item {
                SourceItem::Trait(id) => module
                    .lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| item.id == id)
                    .into_iter()
                    .flat_map(|item| &item.associated_types)
                    .map(|item| item.name.clone())
                    .collect(),
                _ => Vec::new(),
            },
            id: source,
            declaration: declaration.clone(),
            ty,
            trait_methods: match item {
                SourceItem::Trait(id) => module
                    .lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| item.id == id)
                    .into_iter()
                    .flat_map(|item| &item.methods)
                    .filter_map(|method| {
                        Some(ImportedTraitMethod {
                            name: method.name.clone(),
                            declaration: module
                                .declarations
                                .definition(ResolvedName::Function(method.function))?
                                .clone(),
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            },
        })
    }
}

impl TypeCatalogDraft<'_> {
    fn initial_surfaces(
        &self,
        cancel: &CancellationToken,
    ) -> Result<HashMap<DefinitionId, ImportedType>, Cancelled> {
        let mut initial = HashMap::default();
        for module in self.data.modules.values() {
            cancel.check()?;
            let Some(unit) = module.declarations.source_unit(&module.lowered) else {
                continue;
            };
            for item in &module.lowered.module.headers.traits {
                cancel.check()?;
                let source = SourceDeclRef {
                    unit,
                    item: SourceItem::Trait(item.id),
                };
                if let Some(surface) = TypeSurfaceData::surface(module, source) {
                    let TyKind::Trait(ty) = surface.ty.kind() else {
                        unreachable!("trait surface");
                    };
                    initial.insert(ty.declaration.clone(), surface);
                }
            }
        }
        Ok(initial)
    }

    fn restore_surfaces(
        &mut self,
        pure: &PureTypeSurfaces,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut surfaces = self.initial_surfaces(cancel)?;
        if surfaces.len() != pure.traits.len() {
            return Ok(false);
        }
        for (id, surface) in &mut surfaces {
            cancel.check()?;
            let Some(predicates) = pure.traits.get(id) else {
                return Ok(false);
            };
            surface.supertraits.clone_from(&predicates.parents);
            surface.family_inputs.clone_from(&predicates.families);
        }
        let mut aliases = 0;
        for module in self.data.modules.values() {
            for alias in &module.lowered.module.headers.type_aliases {
                cancel.check()?;
                let Some(id) = module
                    .declarations
                    .definition(ResolvedName::TypeAlias(alias.id))
                else {
                    return Ok(false);
                };
                if !pure.aliases.contains_key(id) {
                    return Ok(false);
                }
                aliases += 1;
            }
        }
        if aliases != pure.aliases.len() {
            return Ok(false);
        }
        self.data.aliases = pure.aliases.clone();
        self.data.surfaces = surfaces;
        Ok(true)
    }

    fn prepare_surfaces(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        self.data.surfaces = self.initial_surfaces(cancel)?;
        self.prepare_aliases(cancel)?;
        // Alias targets can project inherited members, while parent arguments
        // can contain aliases. Refine both against the preceding surface rather
        // than permanently caching failures from an incomplete dependency view.
        for _ in 0..64 {
            let previous_aliases = self.data.aliases.clone();
            let mut next = self.data.surfaces.clone();
            for module in self.data.modules.values() {
                cancel.check()?;
                if module.lowered.module.headers.traits.is_empty() {
                    continue;
                }
                let declarations = module
                    .declarations
                    .with_imported_types(self.data.bindings(module.names.facts(), cancel)?);
                for item in &module.lowered.module.headers.traits {
                    let Some(id) = declarations.definition(ResolvedName::Trait(item.id)) else {
                        continue;
                    };
                    if let Some(surface) = next.get_mut(id) {
                        if !surface.family_inputs.is_empty() {
                            surface.family_inputs = associated::member_inputs(
                                &module.lowered,
                                item,
                                &declarations,
                                cancel,
                            );
                        }
                        surface.supertraits = trait_supertrait_surface(
                            &module.lowered.module,
                            item,
                            &declarations,
                            cancel,
                        );
                    }
                }
            }
            let unchanged = next == self.data.surfaces;
            self.data.surfaces = next;
            self.data.aliases = Arc::default();
            self.prepare_aliases(cancel)?;
            if unchanged && self.data.aliases == previous_aliases {
                return Ok(());
            }
        }
        for alias in Arc::make_mut(&mut self.data.aliases).values_mut() {
            alias.target = Ty::error();
            alias.error = Some(
                "alias and supertrait dependencies did not converge within 64 refinement rounds"
                    .into(),
            );
        }
        Ok(())
    }
}

pub mod aliases;

impl ImportedTypes {
    /// Canonical transparent alias metadata, keyed by its source declaration identity.
    /// The identity owns binders/navigation, not a runtime type.
    pub fn alias(&self, id: &DefinitionId) -> Option<&aliases::CanonicalAlias> {
        self.aliases.get(id)
    }

    pub(crate) fn variant(&self, id: &DefinitionId) -> Option<&Declaration> {
        self.variants.get(id)
    }

    /// Looks up a qualified source type name; other resolver target kinds return `None`.
    pub fn resolved(&self, name: &ResolvedName) -> Option<&ImportedType> {
        match name {
            ResolvedName::Definition(id) => self.target(id),
            _ => None,
        }
    }

    /// Finds an access-checked imported type by definition identity.
    pub fn target(&self, id: &DefinitionId) -> Option<&ImportedType> {
        self.resolutions.get(id)
    }

    /// Finds a projected nominal surface by semantic definition identity.
    pub fn by_declaration(&self, id: &DefinitionId) -> Option<&ImportedType> {
        self.target(id).or_else(|| self.nominal_types.get(id))
    }
}

#[cfg(test)]
mod tests;
