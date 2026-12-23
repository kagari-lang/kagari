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
    collections::{HashMap, PersistentMap},
    imports::{SourceDeclRef, SourceItem},
};
use kagari_types::ty::{NominalTy, Ty};

use std::{collections::BTreeMap, mem, sync::Arc};
use {
    kagari_base::{
        cancellation::{CancellationToken, Cancelled},
        identity::definition::DefinitionId,
    },
    kagari_source::identity::FileId,
};

/// A canonical declaration surface prepared before function signature checking.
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

/// Canonical semantic type surfaces shared by one signature generation.
/// Source name selection and visibility belong to the namespace catalog. These
/// lookups consume identities already selected by name resolution or checked types.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedTypes {
    surfaces: Arc<PersistentMap<DefinitionId, ImportedType>>,
    variants: Arc<PersistentMap<DefinitionId, Declaration>>,
    aliases: Arc<HashMap<DefinitionId, aliases::CanonicalAlias>>,
}

/// Complete type surfaces tied to the exact declaration-stage modules of one workspace.
pub(crate) struct WorkspaceTypeSurfaces<'a>(TypeSurfaceData<'a>);

struct TypeCatalogDraft<'a> {
    data: TypeSurfaceData<'a>,
}

struct TypeSurfaceData<'a> {
    modules: HashMap<FileId, &'a DeclaredModule>,
    surfaces: Arc<PersistentMap<DefinitionId, ImportedType>>,
    variants: Arc<PersistentMap<DefinitionId, Declaration>>,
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
                surfaces: Arc::default(),
                variants: Arc::default(),
                aliases: Arc::default(),
            },
        };
        draft.seed_surfaces(cancel)?;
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

    /// Shares the exact workspace's completed type surfaces with each signed module.
    pub(crate) fn imported_types(&self) -> ImportedTypes {
        self.0.imported_types()
    }

    pub(crate) fn pure_surfaces(
        &self,
        cancel: &CancellationToken,
    ) -> Result<PureTypeSurfaces, Cancelled> {
        let traits = self
            .0
            .surfaces
            .iter()
            .filter(|(_, surface)| matches!(surface.id.item, SourceItem::Trait(_)))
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
    fn imported_types(&self) -> ImportedTypes {
        ImportedTypes {
            surfaces: self.surfaces.clone(),
            variants: self.variants.clone(),
            aliases: self.aliases.clone(),
        }
    }

    fn set_alias(&mut self, id: DefinitionId, template: aliases::CanonicalAlias) {
        if let Some(surface) = Arc::make_mut(&mut self.surfaces).get_mut(&id) {
            surface.ty = template.target.clone();
        }
        Arc::make_mut(&mut self.aliases).insert(id, template);
    }

    fn surface(module: &DeclaredModule, source: SourceDeclRef) -> Option<ImportedType> {
        let item = source.item;
        let resolved = match item {
            SourceItem::TypeAlias(id) => ResolvedName::TypeAlias(id),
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
            SourceItem::TypeAlias(_) => Ty::error(),
            _ if native_type.is_some() => native_type.clone()?.apply(&nominal.arguments)?,
            SourceItem::NativeType(_) => Ty::native_object(nominal),
            SourceItem::Struct(id) => Ty::script_struct(
                nominal,
                module.lowered.module.headers.structs[id.index()].is_value,
            ),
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
    fn seed_surfaces(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let surfaces = Arc::make_mut(&mut self.data.surfaces);
        let variants = Arc::make_mut(&mut self.data.variants);
        for module in self.data.modules.values() {
            cancel.check()?;
            let Some(unit) = module.declarations.source_unit(&module.lowered) else {
                continue;
            };
            let headers = &module.lowered.module.headers;
            let items = headers
                .traits
                .iter()
                .map(|item| SourceItem::Trait(item.id))
                .chain(
                    headers
                        .structs
                        .iter()
                        .map(|item| SourceItem::Struct(item.id)),
                )
                .chain(headers.enums.iter().map(|item| SourceItem::Enum(item.id)))
                .chain(
                    headers
                        .native_types
                        .iter()
                        .map(|item| SourceItem::NativeType(item.id)),
                )
                .chain(
                    headers
                        .type_aliases
                        .iter()
                        .map(|item| SourceItem::TypeAlias(item.id)),
                );
            for item in items {
                cancel.check()?;
                if let Some(surface) =
                    TypeSurfaceData::surface(module, SourceDeclRef { unit, item })
                    && let DeclarationId::Definition(id) = &surface.declaration.id
                {
                    surfaces.insert_mut(id.clone(), surface);
                }
            }
            for variant in headers.enums.iter().flat_map(|item| &item.variants) {
                cancel.check()?;
                if let Some(declaration) = module.declarations.variant(variant.id)
                    && let DeclarationId::Definition(id) = &declaration.id
                {
                    variants.insert_mut(id.clone(), declaration.clone());
                }
            }
        }
        Ok(())
    }

    fn restore_surfaces(
        &mut self,
        pure: &PureTypeSurfaces,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut traits = 0;
        let mut aliases = 0;
        for (id, surface) in self.data.surfaces.iter() {
            cancel.check()?;
            match surface.id.item {
                SourceItem::Trait(_) if pure.traits.contains_key(id) => traits += 1,
                SourceItem::TypeAlias(_) if pure.aliases.contains_key(id) => aliases += 1,
                SourceItem::Trait(_) | SourceItem::TypeAlias(_) => return Ok(false),
                _ => {}
            }
        }
        if traits != pure.traits.len() || aliases != pure.aliases.len() {
            return Ok(false);
        }
        let surfaces = Arc::make_mut(&mut self.data.surfaces);
        for (id, predicates) in &pure.traits {
            cancel.check()?;
            let surface = surfaces.get_mut(id).expect("rebound trait surface");
            surface.supertraits.clone_from(&predicates.parents);
            surface.family_inputs.clone_from(&predicates.families);
        }
        for (id, alias) in pure.aliases.iter() {
            cancel.check()?;
            surfaces.get_mut(id).expect("rebound alias surface").ty = alias.target.clone();
        }
        self.data.aliases = pure.aliases.clone();
        Ok(true)
    }

    fn prepare_surfaces(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        self.prepare_aliases(cancel)?;
        // Alias targets can project inherited members, while parent arguments
        // can contain aliases. Refine both against the preceding surface rather
        // than permanently caching failures from an incomplete dependency view.
        for _ in 0..64 {
            let mut next = self.data.surfaces.as_ref().clone();
            for module in self.data.modules.values() {
                cancel.check()?;
                if module.lowered.module.headers.traits.is_empty() {
                    continue;
                }
                let declarations = module
                    .declarations
                    .with_imported_types(self.data.imported_types());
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
            let unchanged = next == *self.data.surfaces;
            self.data.surfaces = Arc::new(next);
            let previous_aliases = mem::take(&mut self.data.aliases);
            let surfaces = Arc::make_mut(&mut self.data.surfaces);
            for id in previous_aliases.keys() {
                cancel.check()?;
                if let Some(surface) = surfaces.get_mut(id) {
                    surface.ty = Ty::error();
                }
            }
            self.prepare_aliases(cancel)?;
            if unchanged && self.data.aliases == previous_aliases {
                return Ok(());
            }
        }
        let surfaces = Arc::make_mut(&mut self.data.surfaces);
        for (id, alias) in Arc::make_mut(&mut self.data.aliases).iter_mut() {
            cancel.check()?;
            alias.target = Ty::error();
            if let Some(surface) = surfaces.get_mut(id) {
                surface.ty = Ty::error();
            }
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
    /// Source handles and declaration sites move with the edited arena.
    /// Canonical types and trait predicates depend only on verified headers.
    pub(crate) fn rebind<'a>(
        &self,
        modules: impl Iterator<Item = &'a DeclaredModule>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut draft = TypeCatalogDraft {
            data: TypeSurfaceData {
                modules: modules.map(|m| (m.lowered.source.id(), m)).collect(),
                surfaces: Arc::default(),
                variants: Arc::default(),
                aliases: self.aliases.clone(),
            },
        };
        draft.seed_surfaces(cancel)?;
        let mut result = self.clone();
        for (id, site) in draft.data.surfaces.iter() {
            cancel.check()?;
            let target = Arc::make_mut(&mut result.surfaces)
                .get_mut(id)
                .expect("unchanged nominal");
            target.id = site.id;
            target.declaration = site.declaration.clone();
        }
        for (id, site) in draft.data.variants.iter() {
            cancel.check()?;
            Arc::make_mut(&mut result.variants).insert_mut(id.clone(), site.clone());
        }
        Ok(result)
    }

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
            ResolvedName::Definition(id) => self.by_declaration(id),
            _ => None,
        }
    }

    /// Borrows a type surface for a canonical identity from checked facts.
    pub fn by_declaration(&self, id: &DefinitionId) -> Option<&ImportedType> {
        self.surfaces.get(id)
    }
}

#[cfg(test)]
mod tests;
