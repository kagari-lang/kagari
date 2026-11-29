//! Trait/implementation surfaces, generic binders and links to method functions.

use crate::hir::{
    ids::{ConstId, FunctionId, GenericParamId, ImplId, TraitId, TraitMethodId, TypeRefId},
    origin::NodeOrigin,
};
use kagari_common::{identity::table::DefinitionId, span::Span};
use kagari_types::{declaration::conversion::ConversionAdapter, visibility::Visibility};

/// A trait's inline member declarations, generic inputs and parent requirements.
///
/// ```text
/// pub trait Reader<T>: Parent {
///     const LIMIT: i32 = 10;
///     type Item: Display;
///     fn read(self) -> Self::Item;
/// }
/// TraitDef {
///     id: r, visibility: Public, name: "Reader",
///     generic_params: [g],
///     supertraits: [TraitRef { ty: parent_type }],
///     associated_consts: [limit], associated_types: [item], methods: [read],
/// }
/// parent_type -> HirNodes.type_ref -> Named("Parent")
/// limit / item -> inline AssociatedConst / AssociatedType, explained below
/// read -> inline TraitMethod { has_default: false, function: f, ... }
/// f -> Module.functions[f.index()] -> Function { kind: TraitMethod, implementation: Required, ... }
/// ```
///
/// This fragment illustrates storage; the parent/output traits must be declared.
/// `r` is the allocated slot in `Module.traits` and its source map, not source
/// syntax. Omitted `pub`/generics/parents select private visibility and empty
/// buffers. Methods/associated items remain in their source order within each
/// collection; there is no single mixed member-order vector here.
///
/// A method body sets its member's `has_default` and function `body`; constants
/// can likewise have defaults. An associated type declaration normally leaves
/// its assigned `ty` absent. Signature/aggregate checking validates parent and
/// member contracts; this record alone does not establish an implementation.
#[derive(Debug, Clone)]
pub struct TraitDef {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Exact written name when available.
    pub name_span: Option<Span>,
    /// Static conversion relationship, independent of any Rust implementation.
    pub conversion_adapter: Option<ConversionAdapter>,
    /// Associated constant signatures and optional defaults.
    pub associated_consts: Vec<AssociatedConst>,
    /// Slot in `Module.traits`.
    pub id: TraitId,
    /// Declared visibility.
    pub visibility: Visibility,
    /// Trait name.
    pub name: String,
    /// Declared generic binders.
    pub generic_params: Vec<GenericParamId>,
    /// Where predicates on this declaration, distinct from its parent traits.
    pub bounds: Vec<TraitBound>,
    /// Unresolved parent trait requirements.
    pub supertraits: Vec<TraitRef>,
    /// Inline method surfaces pointing to function slots.
    pub methods: Vec<TraitMethod>,
    /// Associated type/family declarations.
    pub associated_types: Vec<AssociatedType>,
}

/// A trait/impl constant member with a value-type annotation and optional definition.
///
/// ```text
/// trait Limit { const VALUE: i32 = 10; }
/// AssociatedConst { name: "VALUE", name_ref: n, ty: t, initializer: Some(c) }
/// n -> HirNodes.type_ref -> Named("VALUE")  // synthetic NAME site, not the value type
/// t -> HirNodes.type_ref -> Named("i32")
/// c -> Module.constant(c) -> ConstItem { owner: Some(Trait(limit)), initializer: e, ... }
/// e -> HirNodes.expr -> Literal { kind: Number, text: "10" }
/// ```
///
/// The member is inline in `TraitDef.associated_consts` or `Impl.associated_consts`.
/// `name` comes from the identifier; lowering synthesizes `name_ref` at that name's
/// source span for diagnostics. `ty` corresponds to `: i32`. `initializer` links
/// to a complete constant record, not directly to an `ExprId` or evaluated value.
///
/// `const VALUE: i32;` in a trait has `initializer: None` and requires an impl
/// definition. `impl Limit for S { const VALUE: i32 = 20; }` stores `Some(c)` with
/// `ConstOwner::Impl`, overriding the default. Checking requires annotations and
/// the supported const-safe scalar semantics; allocating this HIR is not proof
/// that a default expression is legal.
#[derive(Debug, Clone)]
pub struct AssociatedConst {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Exact written name when available.
    pub name_span: Option<Span>,
    /// Associated constant name.
    pub name: String,
    /// Synthetic type-syntax handle preserving the member-name site.
    pub name_ref: TypeRefId,
    /// Declared value type syntax.
    pub ty: TypeRefId,
    /// Constant slot for an initializer/default, or absent for a requirement.
    pub initializer: Option<ConstId>,
}

/// A trait output type or type family, stored inline in trait/impl member collections.
///
/// | Field | `trait R { type Item: Display; }` | `impl R for S { type Item = i32; }` |
/// | --- | --- | --- |
/// | `name` | "Item" | "Item" |
/// | `name_ref` | Synthetic type node at the declaration's Item name | Same, at the definition's name |
/// | `ty` | `None`: implementation must supply the type | `Some(t)`, with `HirNodes.type_ref(t) = Named("i32")` |
/// | `bounds` | `[TraitRef { ty: display_type }]` | Empty in this example |
/// | `generic_params` | Empty | Empty |
/// | `parameter_bounds` | Empty | Empty |
///
/// `display_type` points to `Named("Display")` in `HirNodes.types`. `name_ref` points
/// to a synthesized `Named("Item")`, used for declaration association and source
/// diagnostics; it is not the assigned type or a resolved projection.
///
/// Member generics and output constraints are different:
///
/// ```text
/// type Item<T: PartialEq>: PartialEq where T: Display;
/// generic_params = [g]
/// parameter_bounds = [TraitBound { target: "T", target_ref: t, traits: [display_ref] }]
/// bounds = [partial_eq_ref_for_output]
/// ty = None; name = "Item"; name_ref = synthetic_item_name
/// ```
///
/// Inline binder bounds and `parameter_bounds` constrain INPUT T; `bounds`
/// constrains OUTPUT `Item<T>`. An impl's `type Item<U> = U where U: PartialEq;`
/// supplies its own member binders, `ty: Some(u_type)` and where requirements.
/// Such fragments require matching declared traits/impl contracts to type-check.
///
/// Lowering can retain assigned type syntax on a trait declaration, but current
/// checking rejects associated type defaults; `ty: Some` is not evidence of
/// default support. Signature/aggregate analysis resolves and substitutes these
/// syntax IDs before executable lowering; there is no runtime type-family lookup.
#[derive(Debug, Clone)]
pub struct AssociatedType {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Exact written name when available.
    pub name_span: Option<Span>,
    /// Member-level generic binders.
    pub generic_params: Vec<GenericParamId>,
    /// Where constraints on member binders.
    pub parameter_bounds: Vec<TraitBound>,
    /// Associated member name.
    pub name: String,
    /// Trait member targeted by a structured impl output, distinct from this definition's origin.
    pub expected_member: Option<DefinitionId>,
    /// Synthetic type-syntax handle for the member-name site.
    pub name_ref: TypeRefId,
    /// Assigned type syntax; trait defaults can be retained but are currently rejected.
    pub ty: Option<TypeRefId>,
    /// Trait requirements on the associated output.
    pub bounds: Vec<TraitRef>,
}

/// An inline trait member linking to a function signature and optional default body.
///
/// ```text
/// trait Reader { fn read(self) -> i32; }
/// TraitMethod { has_default: false, id: m, name: "read", function: f }
/// m -> Module.trait_method(m) -> origin
/// f -> Module.functions[f.index()] -> Function { kind: TraitMethod, implementation: Required, ... }
/// ```
///
/// Replacing `;` with `{ 1 }` sets `has_default: true` and `Function.implementation: Script(b)`.
/// `id` qualifies the method's slot with its owning trait and lowering. `name` is written syntax; the function parameters establish receiver
/// presence. Generics, visibility, parameter/return types and body live in the
/// function row. Trait checking and method lookup consume this link.
#[derive(Debug, Clone)]
pub struct TraitMethod {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Exact written name when available.
    pub name_span: Option<Span>,
    /// Whether syntax supplied a default method body.
    pub has_default: bool,
    /// Source-map-wide trait-method identity, not the method's local ordinal.
    pub id: TraitMethodId,
    /// Method name within the trait.
    pub name: String,
    /// Slot in `Module.functions` containing this method's signature/body.
    pub function: FunctionId,
}

/// An impl header and inline member definitions, stored in `Module.impls`.
///
/// ```text
/// impl<T> Reader for Box<T> where T: Display {
///     const LIMIT: i32 = 20;
///     type Item = T;
///     fn read(self) -> T { self.value }
/// }
/// Impl {
///     id: i, generic_params: [g],
///     trait_ref: Some(TraitRef { ty: reader_type }), for_type: Some(box_type),
///     bounds: [TraitBound { target: "T", target_ref: t, traits: [display_ref] }],
///     associated_consts: [limit], associated_types: [item],
///     methods: [ImplMethod { name: "read", function: f }],
/// }
/// reader_type -> HirNodes.type_ref -> Named("Reader")
/// box_type -> HirNodes.type_ref -> Generic { name: "Box", args: [T_type], ... }
/// f -> Module.functions[f.index()] -> Function { kind: ImplMethod, implementation: Script(b), ... }
/// ```
///
/// This is a source-shape example; Box/Reader/Display and their members must be
/// declared consistently. `i` is allocated, `for_type` encodes the type after
/// `for`, and `trait_ref` encodes the preceding trait. For `impl Box<i32> { ... }`,
/// the target is still present but `trait_ref: None` denotes an inherent impl.
/// A missing `for_type` is recovery, not another legal impl category. Omitted
/// generics/where clauses and absent member kinds leave empty buffers.
///
/// Method/constant bodies occupy shared function/constant collections; associated
/// types remain inline syntax. Aggregate/type analysis validates implementations
/// and supplies lookup facts. Struct/enum `impls` fields are not populated by
/// this path.
#[derive(Debug, Clone)]
pub struct Impl {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Associated constant definitions retained in this impl.
    pub associated_consts: Vec<AssociatedConst>,
    /// Slot in `Module.impls`.
    pub id: ImplId,
    /// Implementation-level generic binders.
    pub generic_params: Vec<GenericParamId>,
    /// Implemented trait, absent for an inherent implementation.
    pub trait_ref: Option<TraitRef>,
    /// Target type syntax, possibly absent after recovery.
    pub for_type: Option<TypeRefId>,
    /// Implementation where-clause constraints.
    pub bounds: Vec<TraitBound>,
    /// Inline names referring to method function slots.
    pub methods: Vec<ImplMethod>,
    /// Associated type/family definitions.
    pub associated_types: Vec<AssociatedType>,
}

/// An inline impl member's name and link to its shared function record.
///
/// ```text
/// impl Point { pub fn count(self) -> i32 { self.x } }
/// Impl.methods = [ImplMethod { name: "count", function: f }]
/// f -> Module.functions[f.index()]
///   -> Function { kind: ImplMethod, visibility: Public, name: "count", implementation: Script(b), ... }
/// ```
///
/// The member has no separate method ID or body. Signature, visibility, async flag,
/// inherited/method generic binders and receiver parameters all live in Function.
/// Method lookup connects this record to the containing impl's target/trait.
#[derive(Debug, Clone)]
pub struct ImplMethod {
    /// Implementation member name.
    pub name: String,
    /// Slot of the corresponding method function.
    pub function: FunctionId,
}

/// A generic input binder, stored inline in its declaring item/member/function.
///
/// ```text
/// fn consume<T: Display + Copy>(x: T) {}
/// GenericParam { name: "T", bounds: [display_ref, copy_ref] }
/// display_ref.ty -> HirNodes.type_ref -> Named("Display")
/// copy_ref.ty -> HirNodes.type_ref -> Named("Copy")
/// g -> Module.generic_parameter(g) -> origin and name_span
/// ```
///
/// The name is source syntax, its ID indexes the owning module's binder table, and
/// `bounds` retains the `:` list in order. A bare `<T>` has empty bounds.
/// Use `TraitBound` for trailing `where` predicates instead. Semantic checking
/// identifies a binder by its declaration context; a type named "T" is still
/// unresolved until that stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    /// Source range or structured declaration attribution.
    pub origin: NodeOrigin,
    /// Exact written name when available.
    pub name_span: Option<Span>,
    /// Binder name as written.
    pub name: String,
    /// Inline unresolved trait references.
    pub bounds: Vec<TraitRef>,
}

impl GenericParam {
    /// Uses the written name location when available, otherwise the record's anchor.
    pub fn diagnostic_name_span(&self) -> Span {
        self.origin.diagnostic_name(self.name_span)
    }
}

/// One where-clause predicate, with target syntax separate from trait requirements.
///
/// ```text
/// where T: Display + Copy
/// TraitBound { target: "T", target_ref: t, traits: [display_ref, copy_ref] }
/// t -> HirNodes.type_ref -> Named("T")
/// ```
///
/// `target` is a diagnostic spelling; `target_ref` is the complete syntax used by
/// resolution (for `where T::Item: Display`, it retains that type path). `traits`
/// holds one `TraitRef` per required trait. These records belong to function,
/// impl, native-type or associated-member where buffers, not a global bound arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitBound {
    /// Target spelling retained for diagnostics.
    pub target: String,
    /// Type-syntax handle used to resolve the bound target.
    pub target_ref: TypeRefId,
    /// Required trait references in source order.
    pub traits: Vec<TraitRef>,
}

/// A trait application encoded by one unresolved type-syntax handle.
///
/// ```text
/// Reader<i32, Item = String>
/// TraitRef { ty: t }
/// HirNodes.type_ref(t) -> Generic {
///     name: "Reader", args: [i32_type], bindings: [("Item", string_type)],
///     positional_after_binding: false, callable_syntax: false,
/// }
/// ```
///
/// The single field retains the WHOLE application; it is not a resolved TraitId.
/// A bare `Display` points to `Named("Display")`. Callable-trait notation such
/// as `Fn(i32) -> bool` is encoded as a generic application with one synthetic
/// tuple argument, an Output binding and `callable_syntax: true`; see TypeKind.
/// Trait headers/binders/where predicates/impl headers own these inline wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitRef {
    /// Type-syntax handle encoding the trait application and associated bindings.
    pub ty: TypeRefId,
}
