//! Header source sites in the exact lowering that produced the declaration inventory.

use kagari_base::span::Span;
use std::num::NonZeroUsize;

use crate::hir::{
    attribute::{AssociatedOwner, AttributeFact, AttributeTarget},
    ids::{
        BodyOwner, FieldId, FieldOwner, GenericParamId, HirOwner, ParamId, StaticId, StructId,
        TraitMethodId, UseId, VariantId,
    },
    item::{Item, Module, module::Import},
};

/// The authored extent and optional exact identifier of a declaration or member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclarationSite {
    pub full: Span,
    pub name: Option<Span>,
}

impl DeclarationSite {
    /// Uses the full extent as a diagnostic anchor for a missing identifier.
    pub fn name_or_full(self) -> Span {
        self.name.unwrap_or(self.full)
    }
}

/// The whole use declaration and its outer use tree, excluding the keyword and semicolon.
#[derive(Debug, Clone, Copy)]
pub struct UseSite {
    pub full: Span,
    pub tree: Option<Span>,
}

/// The terminal use-tree leaf (including an alias) and its shared outer tree.
#[derive(Debug, Clone, Copy)]
pub struct ImportSite {
    pub leaf: Span,
    pub root: Span,
}

/// Authored ranges for one attribute in this lowering.
///
/// For `#[tag(a,,b)]`, `arguments` covers `a`, the empty insertion point at
/// the second comma, and `b`. Positions match the outer argument vector,
/// including recovered lists. A nested list occupies one argument site.
#[derive(Debug, Clone)]
pub struct AttributeSite {
    pub full: Span,
    pub arguments: Box<[Span]>,
}

#[derive(Debug, Clone)]
struct FieldSite {
    declaration: DeclarationSite,
    // Both binding tokens have three bytes. Retain one offset per field.
    binding_end: Option<NonZeroUsize>,
}

#[derive(Debug, Clone)]
struct VariantSite {
    declaration: DeclarationSite,
    labels: Box<[Option<Span>]>,
}

/// Source-only tables paired with one module's declaration slots and authored order.
///
/// Look up sites through [`Module`], which owns the matching inventory and validates
/// qualified member IDs. A new lowering of the same text has its own identities.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModuleSourceMap {
    items: [Vec<DeclarationSite>; 10],
    fields: [Vec<Vec<FieldSite>>; 2],
    value_modifier_ends: Vec<Option<NonZeroUsize>>,
    variants: Vec<Vec<VariantSite>>,
    parameters: Vec<Vec<DeclarationSite>>,
    associated_types: [Vec<Vec<DeclarationSite>>; 2],
    associated_consts: [Vec<Vec<Option<DeclarationSite>>>; 2],
    pub(crate) generic_params: Vec<DeclarationSite>,
    pub(crate) uses: Vec<UseSite>,
    pub(crate) import_leaves: Vec<Span>,
    pub(crate) attributes: Vec<AttributeSite>,
    pub(crate) static_initializers: Vec<Option<Span>>,
}

impl ModuleSourceMap {
    pub(crate) fn record_item(&mut self, item: Item, site: DeclarationSite) {
        let (kind, slot) = item_slot(item);
        push_at(&mut self.items[kind], slot, site);
    }

    pub(crate) fn record_target(&mut self, target: AttributeTarget, site: DeclarationSite) {
        match target {
            AttributeTarget::Item(item) => self.record_item(item, site),
            AttributeTarget::Variant(id) => {
                let variant = VariantSite {
                    declaration: site,
                    labels: Box::default(),
                };
                push_member(&mut self.variants, id.owner().index(), id.slot(), variant);
            }
            AttributeTarget::AssociatedType { owner, index } => {
                let (kind, slot) = associated_slot(owner);
                push_member(&mut self.associated_types[kind], slot, index, site);
            }
            AttributeTarget::Field(_)
            | AttributeTarget::AssociatedConst { .. }
            | AttributeTarget::Use(_) => {
                unreachable!("these targets have dedicated site allocation")
            }
        }
    }

    pub(crate) fn record_value_modifier(&mut self, id: StructId, modifier: Option<Span>) {
        push_at(
            &mut self.value_modifier_ends,
            id.index(),
            modifier.and_then(|span| NonZeroUsize::new(span.end)),
        );
    }

    pub(crate) fn record_field(
        &mut self,
        id: FieldId,
        declaration: DeclarationSite,
        binding: Option<Span>,
    ) {
        let (kind, owner) = field_slot(id.owner());
        let site = FieldSite {
            declaration,
            binding_end: binding.and_then(|span| NonZeroUsize::new(span.end)),
        };
        push_member(&mut self.fields[kind], owner, id.slot(), site);
    }

    pub(crate) fn record_variant_labels(&mut self, id: VariantId, labels: Vec<Option<Span>>) {
        self.variants[id.owner().index()][id.slot()].labels = labels.into_boxed_slice();
    }

    pub(crate) fn record_associated_const(
        &mut self,
        owner: AssociatedOwner,
        index: usize,
        site: Option<DeclarationSite>,
    ) {
        let (kind, slot) = associated_slot(owner);
        push_member(&mut self.associated_consts[kind], slot, index, site);
    }

    pub(crate) fn parameter(&self, id: ParamId) -> DeclarationSite {
        self.parameters[parameter_owner(id)][id.index()]
    }

    pub(crate) fn record_parameter(&mut self, id: ParamId, site: DeclarationSite) {
        push_member(&mut self.parameters, parameter_owner(id), id.index(), site);
    }
}

impl Module {
    /// Returns the full and exact name sites for a declaration in this lowering.
    /// Panics for an absent slot; plain item IDs require the matching module.
    pub fn item_site(&self, item: Item) -> DeclarationSite {
        self.get_item_site(item).expect("declaration source slot")
    }

    pub fn get_item_site(&self, item: Item) -> Option<DeclarationSite> {
        macro_rules! matches_slot {
            ($rows:ident, $id:ident) => {
                self.headers.$rows.get($id.index())?.id == $id
            };
        }
        let valid = match item {
            Item::Function(id) => matches_slot!(functions, id),
            Item::Const(id) => matches_slot!(consts, id),
            Item::Static(id) => matches_slot!(statics, id),
            Item::Module(id) => matches_slot!(modules, id),
            Item::Struct(id) => matches_slot!(structs, id),
            Item::NativeType(id) => matches_slot!(native_types, id),
            Item::TypeAlias(id) => matches_slot!(type_aliases, id),
            Item::Enum(id) => matches_slot!(enums, id),
            Item::Trait(id) => matches_slot!(traits, id),
            Item::Impl(id) => matches_slot!(impls, id),
        };
        if !valid {
            return None;
        }
        let (kind, slot) = item_slot(item);
        self.item_sources.items[kind].get(slot).copied()
    }

    /// Exact `value` token in `pub value struct Point {}`. Absent for ordinary structs.
    pub fn value_modifier_span(&self, id: StructId) -> Option<Span> {
        let end = self.item_sources.value_modifier_ends[id.index()]?.get();
        Some(Span::new(end - "value".len(), end))
    }

    fn field_source(&self, id: FieldId) -> &FieldSite {
        self.field(id);
        let (kind, owner) = field_slot(id.owner());
        &self.item_sources.fields[kind][owner][id.slot()]
    }

    /// Returns the full and exact name sites for a field. Checks the qualified ID.
    pub fn field_site(&self, id: FieldId) -> DeclarationSite {
        self.field_source(id).declaration
    }

    /// Exact `val` or `var` keyword on a field, absent on a missing binding.
    pub fn field_binding_span(&self, id: FieldId) -> Option<Span> {
        let end = self.field_source(id).binding_end?.get();
        Some(Span::new(end - "var".len(), end))
    }

    /// Returns the full and exact name sites for a variant. Checks the qualified ID.
    pub fn variant_site(&self, id: VariantId) -> DeclarationSite {
        self.variant(id);
        self.item_sources.variants[id.owner().index()][id.slot()].declaration
    }

    /// Returns the identifier of a named payload field in payload order.
    /// In `Hit { x: i32, y: i32 }`, slot 1 selects `y`. A missing name
    /// during recovery keeps its slot. Positional fields have no label.
    pub fn variant_label_span(&self, id: VariantId, slot: usize) -> Option<Span> {
        self.variant(id);
        self.item_sources.variants[id.owner().index()][id.slot()]
            .labels
            .get(slot)
            .copied()
            .flatten()
    }

    /// Returns the method's canonical function site. Checks the qualified method ID.
    pub fn trait_method_site(&self, id: TraitMethodId) -> DeclarationSite {
        self.item_site(Item::Function(self.trait_method(id).function))
    }

    /// Returns the full and exact binding sites for a parameter. Checks the qualified ID.
    pub fn parameter_site(&self, id: ParamId) -> DeclarationSite {
        self.parameter(id);
        self.item_sources.parameter(id)
    }

    /// Returns the full and exact binder sites for a generic parameter in this lowering.
    pub fn generic_parameter_site(&self, id: GenericParamId) -> DeclarationSite {
        self.item_sources.generic_params[id.index()]
    }

    /// Looks up an inline associated type by its owner and ordinal in this lowering.
    pub fn associated_type_site(&self, owner: AssociatedOwner, index: usize) -> DeclarationSite {
        let (kind, slot) = associated_slot(owner);
        self.item_sources.associated_types[kind][slot][index]
    }

    /// Looks up an inline associated constant by its owner and ordinal in this lowering.
    pub fn associated_const_site(&self, owner: AssociatedOwner, index: usize) -> DeclarationSite {
        let (kind, slot) = associated_slot(owner);
        let member = match owner {
            AssociatedOwner::Trait(id) => &self.headers.traits[id.index()].associated_consts[index],
            AssociatedOwner::Impl(id) => &self.headers.impls[id.index()].associated_consts[index],
        };
        if let Some(initializer) = member.initializer {
            self.item_site(Item::Const(initializer))
        } else {
            self.item_sources.associated_consts[kind][slot][index].expect("required constant site")
        }
    }

    /// Looks up the full authored use declaration and its optional tree by local slot.
    pub fn use_site(&self, id: UseId) -> UseSite {
        self.item_sources.uses[id.index()]
    }

    /// Visits only the leaves belonging to this lowering's `use` declaration.
    /// In `use api::{Read as Reader, *};` the two sites cover `Read as Reader`
    /// and `*`. A recovered declaration without imports yields no leaves.
    pub fn use_leaves(&self, id: UseId) -> impl ExactSizeIterator<Item = (&Import, ImportSite)> {
        let entry = &self.headers.uses[id.index()];
        entry.imports.clone().map(move |slot| {
            (
                &self.headers.imports[slot],
                ImportSite {
                    leaf: self.item_sources.import_leaves[slot],
                    root: self.use_site(id).tree.expect("import has a use tree"),
                },
            )
        })
    }

    /// Visits flattened imports in slot order with their exact leaf and root sites.
    pub fn imports_with_sites(&self) -> impl Iterator<Item = (&Import, ImportSite)> {
        self.headers
            .uses
            .iter()
            .flat_map(|entry| self.use_leaves(entry.id))
    }

    /// Visits attributes with their full source ranges in authored order.
    pub fn attributes(&self) -> impl Iterator<Item = (&AttributeFact, Span)> {
        self.attribute_sites().map(|(fact, site)| (fact, site.full))
    }

    /// Visits attributes and their outer argument sites in authored order.
    pub fn attribute_sites(&self) -> impl Iterator<Item = (&AttributeFact, &AttributeSite)> {
        self.headers
            .attributes
            .iter()
            .zip(&self.item_sources.attributes)
    }

    /// Find the owning attribute for a byte in its half-open written range.
    pub fn attribute_at(&self, offset: usize) -> Option<&AttributeFact> {
        let sites = &self.item_sources.attributes;
        let index = sites
            .partition_point(|site| site.full.start <= offset)
            .checked_sub(1)?;
        (offset < sites[index].full.end).then(|| &self.headers.attributes[index])
    }

    /// Visits the outer attributes and argument sites on a declaration or member.
    /// For `#[tag] struct S { #[key] val x: i32 }` the struct selects only
    /// `tag` and the field selects only `key`. Each owner's entries are
    /// contiguous in source order before its children.
    ///
    /// The target must belong to this lowering. Panics for an invalid slot.
    pub fn target_attribute_sites(
        &self,
        target: AttributeTarget,
    ) -> impl Iterator<Item = (&AttributeFact, &AttributeSite)> {
        let start = self.attribute_target_span(target).start;
        let sites = &self.item_sources.attributes;
        let index = sites.partition_point(|site| site.full.start < start);
        self.headers.attributes[index..]
            .iter()
            .zip(&sites[index..])
            .take_while(move |(fact, _)| fact.target == target)
    }

    /// Visits only the outer attributes attached to this item.
    pub fn item_attributes(&self, item: Item) -> impl Iterator<Item = &AttributeFact> {
        self.target_attribute_sites(AttributeTarget::Item(item))
            .map(|(fact, _)| fact)
    }

    /// Returns the full written extent of an attribute's target, including recovery.
    /// Panics for an absent slot or foreign qualified target.
    pub fn attribute_target_span(&self, target: AttributeTarget) -> Span {
        match target {
            AttributeTarget::Item(item) => self.item_site(item).full,
            AttributeTarget::Use(id) => self.use_site(id).full,
            AttributeTarget::Field(id) => self.field_site(id).full,
            AttributeTarget::Variant(id) => self.variant_site(id).full,
            AttributeTarget::AssociatedType { owner, index } => {
                self.associated_type_site(owner, index).full
            }
            AttributeTarget::AssociatedConst { owner, index } => {
                self.associated_const_site(owner, index).full
            }
        }
    }

    /// Returns the entire authored initializer, including outer parentheses, when present.
    pub fn static_initializer_span(&self, id: StaticId) -> Option<Span> {
        let row = self.headers.statics.get(id.index())?;
        (row.id == id).then_some(())?;
        self.item_sources
            .static_initializers
            .get(id.index())
            .copied()
            .flatten()
    }
}

fn item_slot(item: Item) -> (usize, usize) {
    match item {
        Item::Function(id) => (0, id.index()),
        Item::Const(id) => (1, id.index()),
        Item::Static(id) => (2, id.index()),
        Item::Module(id) => (3, id.index()),
        Item::Struct(id) => (4, id.index()),
        Item::NativeType(id) => (5, id.index()),
        Item::TypeAlias(id) => (6, id.index()),
        Item::Enum(id) => (7, id.index()),
        Item::Trait(id) => (8, id.index()),
        Item::Impl(id) => (9, id.index()),
    }
}

fn field_slot(owner: FieldOwner) -> (usize, usize) {
    match owner {
        FieldOwner::Struct(id) => (0, id.index()),
        FieldOwner::NativeType(id) => (1, id.index()),
    }
}

fn associated_slot(owner: AssociatedOwner) -> (usize, usize) {
    match owner {
        AssociatedOwner::Trait(id) => (0, id.index()),
        AssociatedOwner::Impl(id) => (1, id.index()),
    }
}

fn parameter_owner(id: ParamId) -> usize {
    let HirOwner::Body(BodyOwner::Function(owner)) = id.owner() else {
        panic!("HIR parameter requires a function owner");
    };
    owner.index()
}

fn push_at<T>(rows: &mut Vec<T>, slot: usize, row: T) {
    assert_eq!(rows.len(), slot, "header source slot mismatch");
    rows.push(row);
}

fn push_member<T>(rows: &mut Vec<Vec<T>>, owner: usize, slot: usize, site: T) {
    if rows.len() <= owner {
        rows.resize_with(owner + 1, Vec::new);
    }
    push_at(&mut rows[owner], slot, site);
}
