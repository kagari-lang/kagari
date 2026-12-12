//! Constant declarations and their semantic owners.

use crate::hir::{
    ids::{ConstId, FunctionId, ImplId, StaticId, TraitId, TypeRefId},
    writeability::Writeability,
};
use kagari_types::visibility::Visibility;

/// A constant definition stored in ModuleItems.consts, with an expression initializer.
///
/// ```text
/// pub const LIMIT: i32 = 10;
/// ConstItem { owner: None, id: c, visibility: Public, name: "LIMIT",
///             ty: Some(t) }
/// c -> Module.constant(c) -> source sites via Module::item_site
/// t -> HirNodes.type_ref -> Named("i32"), owned by HirOwner::Declaration
/// e = Module.const_initializer(c) -> HirNodes.expr -> Literal { kind: Number, text: "10" }
/// initializer nodes carry HirOwner::Body(BodyOwner::Const(c))
/// ```
///
/// `owner: None` means module-level. A trait default or impl associated constant
/// initializer uses `Some(ConstOwner::Trait/Impl(...))` and an AssociatedConst
/// member links to `c`; a trait requirement without an initializer has no ConstItem.
/// `id`/owner context are synthesized; visibility/name/annotation/value come from
/// syntax. An absent annotation is retained as `ty: None` for later validation,
/// whereas missing initializer syntax creates ExprKind::Missing, not a `None`.
/// Constant checking/evaluation publishes scalar facts separately; this record
/// neither stores an evaluated value nor proves const-safe semantics.
#[derive(Debug, Clone)]
pub struct ConstItem {
    /// Associated trait/impl container, or `None` for a free constant.
    pub owner: Option<ConstOwner>,
    /// Slot in `ModuleItems.consts`.
    pub id: ConstId,
    /// Declared visibility.
    pub visibility: Visibility,
    /// Constant name as written.
    pub name: String,
    /// Explicit annotation, when present.
    pub ty: Option<TypeRefId>,
}

/// Associated declaration container of a ConstItem; unrelated to its node allocation owner.
///
/// `trait R { const N: i32 = 1; }` assigns `ConstItem.owner = Some(Trait(r))`;
/// `impl R for S { const N: i32 = 2; }` assigns `Some(Impl(i))`.
/// `r`/`i` index ModuleItems.traits/impls. A free `const N: i32 = 1;` has `owner: None`.
/// In all three cases initializer nodes are owned by BodyOwner::Const(c), not
/// directly by the trait/impl. Associated checking consumes the container link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstOwner {
    /// A trait default constant initializer.
    Trait(TraitId),
    /// An implementation's associated constant initializer.
    Impl(ImplId),
}

/// A persistent cell declared at module scope or in a named function.
/// A block's `static val x: i32 = 1;` has `owner: Some(function)` and a
/// `StmtKind::Static(id)` link. Its initializer has an independent body.
///
/// `pub static var count: i64 = seed();` produces a public `StaticItem` named
/// `count`, with `Writeability::Var`, an annotation type reference and a call
/// expression initializer. The annotation is declaration-owned; the initializer
/// carries `BodyOwner::Static(id)` and is selected via `Module::static_initializer`.
/// Missing annotations remain `None`, and missing initializers
/// become `ExprKind::Missing` for recoverable checking. Type checking never
/// executes this initializer or publishes a constant value for the declaration.
#[derive(Debug, Clone)]
pub struct StaticItem {
    /// The enclosing named function or method for a block-local declaration.
    pub owner: Option<FunctionId>,
    /// Slot in `ModuleItems.statics` within this lowering.
    pub id: StaticId,
    /// Declared visibility, including through imports.
    pub visibility: Visibility,
    /// Static name as written.
    pub name: String,
    /// Whether ordinary assignment may rebind the cell; `val` is shallow.
    pub writeability: Writeability,
    /// Required explicit closed annotation, absent only during recovery.
    pub ty: Option<TypeRefId>,
}
