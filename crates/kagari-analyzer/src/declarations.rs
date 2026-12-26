//! Demand-built declaration-site selection in analysis coordinates.

use kagari_base::span::Span;
use kagari_hir::{
    hir::{
        attribute::AssociatedOwner,
        expr::ExprKind,
        ids::{GenericParamId, LocalId},
        item::Item,
        nodes::HirNodes,
        pattern::{PatternKind, PatternList},
    },
    lower::LoweredModule,
};
use kagari_sema::{
    declarations::{Declaration, Declarations},
    resolver::resolved::ResolvedName,
};
use std::{collections::HashMap, convert::Infallible};

/// Only one local per spelling is visible after an OR pattern. Keep the
/// disjoint source sites of that binding for this query. For a nested OR,
/// a first leaf can itself name a non-first leaf of the outer alternative.
#[derive(Default)]
pub(crate) struct AlternativeBindings(HashMap<LocalId, LocalId>);

impl AlternativeBindings {
    pub(crate) fn record<E>(
        &mut self,
        nodes: &HirNodes,
        branches: PatternList<'_>,
        check: impl Fn() -> Result<(), E>,
    ) -> Result<(), E> {
        let mut branches = branches.iter();
        let Some(first) = branches.next() else {
            return Ok(());
        };
        let mut names = HashMap::new();
        nodes.visit_pattern_names(first, &mut |_, local| {
            names.insert(nodes.local(local).name, local);
            check()
        })?;
        for branch in branches {
            check()?;
            nodes.visit_pattern_names(branch, &mut |_, local| {
                if let Some(&canonical) = names.get(nodes.local(local).name) {
                    self.0.insert(local, canonical);
                }
                check()
            })?;
        }
        Ok(())
    }

    pub(crate) fn sites<'d>(
        &self,
        nodes: &HirNodes,
        declarations: &'d Declarations,
    ) -> impl Iterator<Item = (Span, &'d Declaration)> {
        self.0.iter().filter_map(move |(&local, &first)| {
            let mut root = first;
            while let Some(&parent) = self.0.get(&root) {
                root = parent;
            }
            // The resolver excludes bare variants and unavailable bodies.
            let target = declarations.target(ResolvedName::Local(root))?;
            Some((nodes.local_span(local), target))
        })
    }
}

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
        let mut alternatives = AlternativeBindings::default();
        for (_, pattern) in module.nodes.patterns() {
            match pattern.kind {
                PatternKind::Name { local } => index.insert(
                    module.local_span(local),
                    declarations.target(ResolvedName::Local(local)),
                    false,
                ),
                PatternKind::Or(branches) => {
                    let Ok(()) =
                        alternatives.record(&module.nodes, branches, || Ok::<_, Infallible>(()));
                }
                _ => {}
            }
        }
        for (span, declaration) in alternatives.sites(&module.nodes, declarations) {
            index.insert(span, Some(declaration), false);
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
