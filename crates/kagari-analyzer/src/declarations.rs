//! Demand-built declaration-site selection in analysis coordinates.

use kagari_base::span::Span;
use kagari_hir::{
    hir::{
        attribute::AssociatedOwner, expr::ExprKind, ids::GenericParamId, item::Item,
        pattern::PatternKind,
    },
    lower::LoweredModule,
};
use kagari_sema::{
    analysis::declarations::{DeclarationSnapshot, FileDeclarations},
    declarations::{Declaration, Declarations},
    resolver::resolved::ResolvedName,
};

#[derive(Debug)]
struct DeclarationSite<'a> {
    range: Span,
    declaration: &'a Declaration,
    member: bool,
}

/// Analysis-coordinate sites borrowing canonical declarations, never physical-origin copies.
#[derive(Debug, Default)]
struct DeclarationSiteIndex<'a> {
    sites: Vec<DeclarationSite<'a>>,
}

impl<'a> DeclarationSiteIndex<'a> {
    fn new(lowered: &LoweredModule, declarations: &'a Declarations) -> Self {
        let mut index = Self::default();
        let module = &lowered.module;
        let mut named = |span, name| {
            if let Some(span) = span {
                index.insert(span, declarations.target(name), false);
            }
        };
        for item in &module.headers.functions {
            named(
                module.item_site(Item::Function(item.id)).name,
                ResolvedName::Function(item.id),
            );
        }
        for item in &module.headers.consts {
            named(
                module.item_site(Item::Const(item.id)).name,
                ResolvedName::Const(item.id),
            );
        }
        for item in &module.headers.statics {
            named(
                module.item_site(Item::Static(item.id)).name,
                ResolvedName::Static(item.id),
            );
        }
        for item in &module.headers.modules {
            named(
                module.item_site(Item::Module(item.id)).name,
                ResolvedName::Module(item.id),
            );
        }
        for item in &module.headers.type_aliases {
            named(
                module.item_site(Item::TypeAlias(item.id)).name,
                ResolvedName::TypeAlias(item.id),
            );
        }
        for item in &module.headers.native_types {
            named(
                module.item_site(Item::NativeType(item.id)).name,
                ResolvedName::NativeType(item.id),
            );
        }
        for item in &module.headers.structs {
            named(
                module.item_site(Item::Struct(item.id)).name,
                ResolvedName::Struct(item.id),
            );
        }
        for item in &module.headers.enums {
            named(
                module.item_site(Item::Enum(item.id)).name,
                ResolvedName::Enum(item.id),
            );
        }
        for item in &module.headers.traits {
            named(
                module.item_site(Item::Trait(item.id)).name,
                ResolvedName::Trait(item.id),
            );
        }
        for item in &module.headers.functions {
            index.generics(lowered, declarations, &item.generic_params);
            for param in &item.params {
                index.insert(
                    module.parameter_site(param.id).name_or_full(),
                    declarations.target(ResolvedName::Param(param.id)),
                    false,
                );
            }
        }
        for item in &module.headers.type_aliases {
            index.generics(lowered, declarations, &item.generic_params);
        }
        for item in &module.headers.native_types {
            index.generics(lowered, declarations, &item.generic_params);
            for field in &item.fields {
                index.insert(
                    module.field_site(field.id).name_or_full(),
                    declarations.field(field.id),
                    true,
                );
            }
        }
        for item in &module.headers.structs {
            index.generics(lowered, declarations, &item.generic_params);
            for field in &item.fields {
                index.insert(
                    module.field_site(field.id).name_or_full(),
                    declarations.field(field.id),
                    true,
                );
            }
        }
        for item in &module.headers.enums {
            index.generics(lowered, declarations, &item.generic_params);
            for variant in &item.variants {
                index.insert(
                    module.variant_site(variant.id).name_or_full(),
                    declarations.variant(variant.id),
                    true,
                );
            }
        }
        for (owner, generics, constants, types) in module
            .headers
            .traits
            .iter()
            .map(|item| {
                (
                    AssociatedOwner::Trait(item.id),
                    &item.generic_params,
                    &item.associated_consts,
                    &item.associated_types,
                )
            })
            .chain(module.headers.impls.iter().map(|item| {
                (
                    AssociatedOwner::Impl(item.id),
                    &item.generic_params,
                    &item.associated_consts,
                    &item.associated_types,
                )
            }))
        {
            index.generics(lowered, declarations, generics);
            for (slot, member) in constants.iter().enumerate() {
                index.insert(
                    module.associated_const_site(owner, slot).name_or_full(),
                    declarations.associated_const(member.name_ref),
                    true,
                );
            }
            for (slot, member) in types.iter().enumerate() {
                index.insert(
                    module.associated_type_site(owner, slot).name_or_full(),
                    declarations.associated_type(member.name_ref),
                    true,
                );
                index.generics(lowered, declarations, &member.generic_params);
            }
        }
        // Canonical targets exclude variant names, alternate-pattern leaves and
        // unavailable bodies; structural traversal does not reclassify any binder.
        for (_, pattern) in module.nodes.patterns() {
            if let PatternKind::Name { local, .. } = pattern.kind {
                index.insert(
                    module.local_span(local),
                    declarations.target(ResolvedName::Local(local)),
                    false,
                );
            }
        }
        for (_, expr) in module.nodes.expressions() {
            if let ExprKind::Closure { params, .. } = &expr.kind {
                for param in params.iter() {
                    index.insert(
                        module.local_span(param.local),
                        declarations.target(ResolvedName::Local(param.local)),
                        false,
                    );
                }
            }
        }
        // Inherited generic handles can visit one site more than once.
        // Keep one entry per canonical identity and coordinate.
        index
            .sites
            .sort_by_key(|site| (site.range.start, site.range.end, site.member));
        index.sites.dedup_by(|a, b| {
            a.range == b.range && a.member == b.member && a.declaration.id == b.declaration.id
        });
        index
    }

    fn insert(&mut self, range: Span, declaration: Option<&'a Declaration>, member: bool) {
        if let Some(declaration) = declaration
            && !declaration.name.is_empty()
            && !declaration.name.starts_with('<')
        {
            self.sites.push(DeclarationSite {
                range,
                declaration,
                member,
            });
        }
    }

    fn generics(
        &mut self,
        lowered: &LoweredModule,
        declarations: &'a Declarations,
        params: &[GenericParamId],
    ) {
        for param in params.iter() {
            self.insert(
                lowered.module.generic_parameter_site(*param).name_or_full(),
                declarations.generic_parameter(*param),
                false,
            );
        }
    }
}

/// Cursor selection over declarations and origins belonging to one matching lowering.
#[derive(Debug)]
pub struct DeclarationQueries<'a> {
    index: DeclarationSiteIndex<'a>,
}

impl<'a> DeclarationQueries<'a> {
    /// Builds a query-local site index without checking signatures or bodies.
    pub fn new(lowered: &LoweredModule, declarations: &'a Declarations) -> Self {
        Self {
            index: DeclarationSiteIndex::new(lowered, declarations),
        }
    }

    /// Member names only; an unresolved use cannot select an enclosing declaration.
    pub fn member_at(&self, offset: usize) -> Option<&'a Declaration> {
        self.index
            .sites
            .iter()
            .find(|site| site.member && site.range.start <= offset && offset < site.range.end)
            .map(|site| site.declaration)
    }

    /// Selects in analysis coordinates, not a copied declaration's physical coordinates.
    pub fn site_at(&self, offset: usize) -> Option<&'a Declaration> {
        self.index
            .sites
            .iter()
            .filter(|site| site.range.start <= offset && offset < site.range.end)
            .min_by_key(|site| site.range.end - site.range.start)
            .map(|site| site.declaration)
    }
}

/// Editor queries that stop before signature and body checking.
#[derive(Debug, Clone, Copy)]
pub struct DeclarationFileQueries<'a> {
    pub(crate) analysis: &'a FileDeclarations,
}

impl<'a> DeclarationFileQueries<'a> {
    /// Borrows one declaration-stage semantic owner.
    pub fn new(analysis: &'a FileDeclarations) -> Self {
        Self { analysis }
    }

    /// Finds a declared member name without checking signatures or bodies.
    pub fn member_at(&self, offset: usize) -> Option<&'a Declaration> {
        DeclarationQueries::new(self.analysis.lowered(), self.analysis.declarations())
            .member_at(offset)
    }
}

/// Documentation queries over retained declaration results, without body checking.
#[derive(Debug, Clone, Copy)]
pub struct DeclarationSnapshotQueries<'a> {
    pub(crate) analysis: &'a DeclarationSnapshot,
}

impl<'a> DeclarationSnapshotQueries<'a> {
    /// Borrows the exact declaration snapshot that owns source identities.
    pub fn new(analysis: &'a DeclarationSnapshot) -> Self {
        Self { analysis }
    }
}
