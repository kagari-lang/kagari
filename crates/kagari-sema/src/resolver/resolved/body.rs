//! Lowering-independent body bindings and their projection into a source snapshot.

use crate::{
    resolver::resolved::ResolvedName,
    semantic::body_slots::{BodyNode, BodySlot, Dense},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_hir::{
    collections::HashMap,
    hir::ids::{ExprId, LocalId, ParamId, PlaceId},
    imports::{
        NamespaceId, SourceDeclRef, SourceUnit,
        catalog::NamespaceCatalog,
        declared::{SourceDeclarationId, SourceKey},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum BodyName {
    Param(BodySlot<ParamId>),
    Local(BodySlot<LocalId>),
    Authored(DefinitionId),
    Definition(DefinitionId),
    UnitConstructor(DefinitionId),
    Module(ModuleIdentity),
    Associated(DefinitionId),
    InstalledPrefix(ModuleIdentity),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct BodyNameFacts {
    exprs: Dense<BodyName>,
    places: Dense<BodyName>,
    captures: HashMap<BodySlot<ExprId>, Box<[BodyName]>>,
}

#[derive(Clone, Copy)]
pub(super) struct NameProjection<'a> {
    catalog: &'a NamespaceCatalog,
    unit: Option<&'a SourceUnit>,
}

impl<'a> NameProjection<'a> {
    pub(super) fn new(catalog: &'a NamespaceCatalog, unit: Option<&'a SourceUnit>) -> Self {
        Self { catalog, unit }
    }

    fn store(self, site: impl BodyNode, name: ResolvedName) -> Option<BodyName> {
        Some(match name {
            ResolvedName::Param(id) => {
                assert_eq!(id.arena(), site.arena());
                assert_eq!(id.body(), site.body());
                BodyName::Param(id.relative())
            }
            ResolvedName::Local(id) => {
                assert_eq!(id.arena(), site.arena());
                assert_eq!(id.body(), site.body());
                BodyName::Local(id.relative())
            }
            ResolvedName::Definition(id) => BodyName::Definition(id),
            ResolvedName::UnitConstructor(id) => BodyName::UnitConstructor(id),
            ResolvedName::Namespace(NamespaceId::Module(unit)) => {
                BodyName::Module(self.catalog.module_for_unit(&unit)?.clone())
            }
            ResolvedName::Namespace(NamespaceId::Associated(source)) => {
                BodyName::Associated(self.catalog.source_definition(&source)?.clone())
            }
            ResolvedName::Namespace(namespace @ NamespaceId::InstalledPrefix(_)) => {
                BodyName::InstalledPrefix(self.catalog.module_for_namespace(&namespace)?.clone())
            }
            name => BodyName::Authored(
                self.catalog
                    .source_declarations(self.unit?)?
                    .definition(name.source_key()?)?
                    .clone(),
            ),
        })
    }

    fn project(self, site: impl BodyNode, name: &BodyName) -> Option<ResolvedName> {
        let owner = site.body()?;
        Some(match name {
            BodyName::Param(slot) => {
                ResolvedName::Param(ParamId::in_body(site.arena(), owner, slot.index()))
            }
            BodyName::Local(slot) => {
                ResolvedName::Local(LocalId::in_body(site.arena(), owner, slot.index()))
            }
            BodyName::Authored(id) => match self.source_key(self.unit?, id)? {
                SourceKey::Item(item) => ResolvedName::from_source_item(item)?,
                SourceKey::Module(id) => ResolvedName::Module(id),
                _ => return None,
            },
            BodyName::Definition(id) => ResolvedName::Definition(id.clone()),
            BodyName::UnitConstructor(id) => ResolvedName::UnitConstructor(id.clone()),
            BodyName::Module(module) => {
                ResolvedName::Namespace(NamespaceId::Module(self.catalog.source_unit(module)?))
            }
            BodyName::Associated(id) => {
                let unit = self.catalog.source_unit(id.module())?;
                let SourceKey::Item(item) = self.source_key(&unit, id)? else {
                    return None;
                };
                ResolvedName::Namespace(NamespaceId::Associated(SourceDeclRef { unit, item }))
            }
            BodyName::InstalledPrefix(module) => {
                ResolvedName::Namespace(self.catalog.installed_prefix(module)?)
            }
        })
    }

    fn source_key(self, unit: &SourceUnit, id: &DefinitionId) -> Option<SourceKey> {
        self.catalog
            .source_declarations(unit)?
            .key(&SourceDeclarationId::Definition(id.clone()))
    }
}

impl BodyNameFacts {
    pub(super) fn definitions(&self) -> impl Iterator<Item = &DefinitionId> {
        self.exprs
            .values()
            .chain(self.places.values())
            .filter_map(|name| match name {
                BodyName::Authored(id)
                | BodyName::Definition(id)
                | BodyName::UnitConstructor(id) => Some(id),
                _ => None,
            })
    }

    pub(super) fn insert_expr(
        &mut self,
        id: ExprId,
        name: ResolvedName,
        projection: NameProjection<'_>,
    ) {
        if let Some(name) = projection.store(id, name) {
            self.exprs.insert(id.index(), name);
        }
    }

    pub(super) fn insert_place(
        &mut self,
        id: PlaceId,
        name: ResolvedName,
        projection: NameProjection<'_>,
    ) {
        if let Some(name) = projection.store(id, name) {
            self.places.insert(id.index(), name);
        }
    }

    pub(super) fn insert_captures(
        &mut self,
        id: ExprId,
        captures: Vec<ResolvedName>,
        projection: NameProjection<'_>,
    ) {
        self.captures.insert(
            id.relative(),
            captures
                .into_iter()
                .map(|name| {
                    projection
                        .store(id, name)
                        .expect("capture belongs to the enclosing executable body")
                })
                .collect(),
        );
    }

    pub(super) fn expr_resolution(
        &self,
        id: ExprId,
        projection: NameProjection<'_>,
    ) -> Option<ResolvedName> {
        projection.project(id, self.exprs.get(id.index())?)
    }

    pub(super) fn place_resolution(
        &self,
        id: PlaceId,
        projection: NameProjection<'_>,
    ) -> Option<ResolvedName> {
        projection.project(id, self.places.get(id.index())?)
    }

    pub(super) fn closure_captures(
        &self,
        id: ExprId,
        projection: NameProjection<'_>,
    ) -> Vec<ResolvedName> {
        self.captures
            .get(&id.relative())
            .into_iter()
            .flatten()
            .map(|name| {
                projection
                    .project(id, name)
                    .expect("capture is relative to the enclosing executable body")
            })
            .collect()
    }
}
