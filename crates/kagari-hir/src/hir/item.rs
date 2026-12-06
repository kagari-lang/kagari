//! Module declaration collections and handles into their shared HIR storage.

use kagari_base::span::Span;

use crate::hir::{
    attribute::AttributeFact,
    expr::ExprView,
    ids::{
        BlockId, BodyOwner, ConstId, EnumId, ExprId, FieldId, FieldOwner, FunctionId,
        GenericParamId, HirOwner, ImplId, LocalId, ModuleId, NativeTypeId, ParamId, PatternId,
        PlaceId, StaticId, StmtId, StructId, TraitId, TraitMethodId, TypeAliasId, TypeRefId,
        VariantId,
    },
    item::{
        adt::{Enum, Field, NativeTypeDeclaration, Struct, Variant},
        alias::TypeAlias,
        behavior::{GenericParam, Impl, TraitDef, TraitMethod},
        function::{Function, FunctionKind, Param},
        module::{Import, ModuleDecl, UseDecl},
        source_map::ModuleSourceMap,
        storage::{ConstItem, StaticItem},
    },
    nodes::{BodyRoot, HirNodes},
    pattern::PatternView,
    place::PlaceView,
    stmt::{BlockView, StmtView},
    ty::TypeView,
};
pub mod adt;
pub mod alias;
pub mod behavior;
mod fingerprint;
pub mod function;
pub mod module;
pub mod source_map;
pub mod storage;

/// One lowering's headers, their source sites and its node storage.
///
/// `fn main() { ... }` contributes a function row and a top-level handle in
/// `headers`. The function slot selects its executable block in `nodes`, whereas
/// [`Self::item_site`] returns the authored declaration and identifier ranges.
#[derive(Debug, Clone, Default)]
pub struct Module {
    pub headers: ModuleItems,
    pub(crate) item_sources: ModuleSourceMap,
    /// Node payload and span storage, with checked declaration and body owners.
    pub nodes: HirNodes,
}

/// The span-free declaration inventory for one logical module.
///
/// The top-level list tracks authored order. Methods and local functions also
/// allocate function rows, and associated constant defaults allocate constant
/// rows, but none is a separate top-level entry. Signature type references point
/// into the matching lowering's node storage; executable roots live only in bodies.
#[derive(Debug, Clone, Default)]
pub struct ModuleItems {
    /// Uninterpreted attributes in authored source order, attached to typed identities.
    pub attributes: Vec<AttributeFact>,
    /// Authored use declarations indexed by `UseId`, including recovery with no leaves.
    pub uses: Vec<UseDecl>,
    /// Top-level declaration handles in source order; import leaves are stored separately.
    pub items: Vec<Item>,
    /// Function declarations indexed by `FunctionId`, including trait/impl methods.
    pub functions: Vec<Function>,
    /// Constant declarations indexed by `ConstId`, including associated initializers.
    pub consts: Vec<ConstItem>,
    /// Runtime static declarations indexed by `StaticId`.
    pub statics: Vec<StaticItem>,
    /// Child module headers indexed by `ModuleId`; child analysis is separate.
    pub modules: Vec<ModuleDecl>,
    /// Flattened named/glob use leaves, indexed by import slot.
    pub imports: Vec<Import>,
    /// Struct declarations indexed by `StructId`.
    pub structs: Vec<Struct>,
    /// Native-backed type declarations indexed by `NativeTypeId`.
    pub native_types: Vec<NativeTypeDeclaration>,
    /// Transparent script type declarations indexed by `TypeAliasId`.
    pub type_aliases: Vec<TypeAlias>,
    /// Enum declarations indexed by `EnumId`; variants are nested within them.
    pub enums: Vec<Enum>,
    /// Trait declarations indexed by `TraitId`.
    pub traits: Vec<TraitDef>,
    /// Implementation blocks indexed by `ImplId`.
    pub impls: Vec<Impl>,
    /// Authored generic binder records shared by effective declaration lists.
    pub(crate) generic_params: Vec<GenericParam>,
}

impl ModuleItems {
    /// Iterates authored generic parameter IDs in lowering order.
    pub fn generic_parameter_ids(&self) -> impl Iterator<Item = GenericParamId> + '_ {
        (0..self.generic_params.len()).map(GenericParamId::new)
    }

    /// Borrows the authored binder for this module-local ID.
    ///
    /// Panics if the slot is out of bounds. The ID belongs to the matching lowering.
    pub fn generic_parameter(&self, id: GenericParamId) -> &GenericParam {
        &self.generic_params[id.index()]
    }
}

impl Module {
    /// Borrows a method from its trait's inline list.
    ///
    /// Panics for a foreign lowering or invalid trait/method slot.
    pub fn trait_method(&self, id: TraitMethodId) -> &TraitMethod {
        assert_eq!(id.arena(), self.nodes.arena(), "foreign HIR trait method");
        let method = &self.headers.traits[id.owner().index()].methods[id.slot()];
        assert_eq!(method.id, id, "trait method slot mismatch");
        method
    }

    pub fn static_initializer_for_function(&self, mut id: FunctionId) -> Option<StaticId> {
        while let FunctionKind::Local { block } = self.headers.functions[id.index()].kind {
            match block.owner() {
                HirOwner::Body(BodyOwner::Static(id)) => return Some(id),
                HirOwner::Body(BodyOwner::Function(parent)) => id = parent,
                _ => return None,
            }
        }
        None
    }

    /// Borrows a runtime static declaration in this module's lowering.
    ///
    /// # Panics
    ///
    /// Panics for an out-of-range or mismatched declaration slot.
    pub fn static_item(&self, id: StaticId) -> &StaticItem {
        let item = &self.headers.statics[id.index()];
        assert_eq!(item.id, id, "static declaration slot mismatch");
        item
    }

    /// Const IDs address declaration slots within this module's lowering.
    pub fn constant(&self, id: ConstId) -> &ConstItem {
        let item = &self.headers.consts[id.index()];
        assert_eq!(item.id, id, "constant declaration slot mismatch");
        item
    }

    /// Returns the root block of a function slot in this lowering, if it has a body.
    pub fn function_body(&self, id: FunctionId) -> Option<BlockId> {
        match self.nodes.body_root(BodyOwner::Function(id))? {
            BodyRoot::Block(block) => Some(block),
            BodyRoot::Expr(_) => unreachable!("function body must have a block root"),
        }
    }

    /// Returns this lowering's constant initializer, including a recovery expression if missing.
    /// Panics if the slot has no initializer body.
    pub fn const_initializer(&self, id: ConstId) -> ExprId {
        self.initializer_root(BodyOwner::Const(id))
    }

    /// Returns this lowering's static initializer, including a recovery expression if missing.
    /// Panics if the slot has no initializer body.
    pub fn static_initializer(&self, id: StaticId) -> ExprId {
        self.initializer_root(BodyOwner::Static(id))
    }

    fn initializer_root(&self, owner: BodyOwner) -> ExprId {
        match self.nodes.body_root(owner) {
            Some(BodyRoot::Expr(expr)) => expr,
            _ => panic!("missing HIR initializer body for {owner:?}"),
        }
    }

    /// Borrows the authoritative record at the ID's owning function and parameter position.
    ///
    /// # Panics
    ///
    /// Panics for a foreign lowering, a non-function owner, an absent function/parameter
    /// slot, or a stored identity that does not match the requested ID.
    pub fn parameter(&self, id: ParamId) -> &Param {
        assert_eq!(id.arena(), self.nodes.arena(), "foreign HIR parameter");
        let HirOwner::Body(BodyOwner::Function(owner)) = id.owner() else {
            panic!("HIR parameter requires a function owner");
        };
        let function = &self.headers.functions[owner.index()];
        assert_eq!(function.id, owner, "function declaration slot mismatch");
        let parameter = &function.params[id.index()];
        assert_eq!(parameter.id, id, "parameter slot mismatch");
        parameter
    }

    /// Borrows `enums[id.owner().index()].variants[id.slot()]`.
    ///
    /// # Panics
    ///
    /// Panics for a foreign arena or out-of-range owner/slot.
    pub fn variant(&self, id: VariantId) -> &Variant {
        assert_eq!(id.arena(), self.nodes.arena(), "foreign HIR variant");
        let variant = &self.headers.enums[id.owner().index()].variants[id.slot()];
        assert_eq!(variant.id, id, "variant slot mismatch");
        variant
    }

    /// Borrows a field from its owning struct or Native declaration.
    ///
    /// # Panics
    ///
    /// Panics for a foreign arena or out-of-range owner/slot.
    pub fn field(&self, id: FieldId) -> &Field {
        assert_eq!(id.arena(), self.nodes.arena(), "foreign HIR field");
        let fields = match id.owner() {
            FieldOwner::Struct(owner) => {
                let declaration = &self.headers.structs[owner.index()];
                assert_eq!(declaration.id, owner, "struct declaration slot mismatch");
                &declaration.fields
            }
            FieldOwner::NativeType(owner) => {
                let declaration = &self.headers.native_types[owner.index()];
                assert_eq!(declaration.id, owner, "native declaration slot mismatch");
                &declaration.fields
            }
        };
        let field = &fields[id.slot()];
        assert_eq!(field.id, id, "field slot mismatch");
        field
    }

    /// Views block children through [`HirNodes::block`], including its arena/owner checks.
    pub fn block(&self, id: BlockId) -> BlockView<'_> {
        self.nodes.block(id)
    }

    /// Returns the block's source range through [`HirNodes::block_span`].
    pub fn block_span(&self, id: BlockId) -> Span {
        self.nodes.block_span(id)
    }

    /// Decodes a statement through [`HirNodes::stmt`], including its arena/owner checks.
    pub fn stmt(&self, id: StmtId) -> StmtView {
        self.nodes.stmt(id)
    }

    /// Returns the statement's source range through [`HirNodes::stmt_span`].
    pub fn stmt_span(&self, id: StmtId) -> Span {
        self.nodes.stmt_span(id)
    }

    /// Decodes expression data through [`HirNodes::expr`], including its arena/owner checks.
    pub fn expr(&self, id: ExprId) -> ExprView<'_> {
        self.nodes.expr(id)
    }

    /// Returns the expression's source range through [`HirNodes::expr_span`].
    pub fn expr_span(&self, id: ExprId) -> Span {
        self.nodes.expr_span(id)
    }

    /// Decodes a place through [`HirNodes::place`], including its arena/owner checks.
    pub fn place(&self, id: PlaceId) -> PlaceView<'_> {
        self.nodes.place(id)
    }

    /// Returns the assignment place's source range through [`HirNodes::place_span`].
    pub fn place_span(&self, id: PlaceId) -> Span {
        self.nodes.place_span(id)
    }

    /// Decodes a pattern through [`HirNodes::pattern`], including its arena/owner checks.
    pub fn pattern(&self, id: PatternId) -> PatternView<'_> {
        self.nodes.pattern(id)
    }

    /// Returns the pattern's source range through [`HirNodes::pattern_span`].
    pub fn pattern_span(&self, id: PatternId) -> Span {
        self.nodes.pattern_span(id)
    }

    /// Decodes type syntax through [`HirNodes::type_ref`], including its arena/owner checks.
    pub fn type_ref(&self, id: TypeRefId) -> TypeView<'_> {
        self.nodes.type_ref(id)
    }

    /// Returns the type reference's source range through [`HirNodes::type_ref_span`].
    pub fn type_ref_span(&self, id: TypeRefId) -> Span {
        self.nodes.type_ref_span(id)
    }

    /// Returns the provisional local's source range through [`HirNodes::local_span`].
    pub fn local_span(&self, id: LocalId) -> Span {
        self.nodes.local_span(id)
    }
}

/// A top-level declaration link selecting a payload collection in Module.
///
/// | Source declaration | Item | Payload lookup |
/// | --- | --- | --- |
/// | `native struct Cell;` or `host struct Handle;` | `NativeType(o)` | `native_types[o.index()]` |
/// | `fn run() {}` | `Function(f)` | `functions[f.index()]` |
/// | `const N: i32 = 1;` | `Const(c)` | `constant(c)` |
/// | `mod child;` / `mod child { ... }` | `Module(m)` | `modules[m.index()]`, header only |
/// | `struct S {}` | `Struct(s)` | `structs[s.index()]` |
/// | `enum E { A }` | `Enum(e)` | `enums[e.index()]` |
/// | `trait R { ... }` | `Trait(t)` | `traits[t.index()]` |
/// | `impl R for S { ... }` | `Impl(i)` | `impls[i.index()]` |
///
/// The enclosed IDs are lowering-local, not checked DefinitionIds. Item carries
/// no declaration body itself; ModuleItems.items retains source declaration order
/// across kinds. Imports are separate leaves, and trait/impl members are not
/// standalone entries in this vector. Provenance queries use these links for declaration
/// and name sites; later collection builds semantic declaration identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    /// An entry in [`ModuleItems::type_aliases`], with no nominal/runtime identity.
    TypeAlias(TypeAliasId),
    /// An entry in [`ModuleItems::native_types`], indexed by the enclosed ID.
    NativeType(NativeTypeId),
    /// An entry in [`ModuleItems::functions`], indexed by the enclosed ID.
    Function(FunctionId),
    /// An entry in [`ModuleItems::consts`], indexed by the enclosed ID.
    Const(ConstId),
    /// An entry in [`ModuleItems::statics`], indexed by the enclosed ID.
    Static(StaticId),
    /// An entry in [`ModuleItems::modules`], indexed by the enclosed ID.
    Module(ModuleId),
    /// An entry in [`ModuleItems::structs`], indexed by the enclosed ID.
    Struct(StructId),
    /// An entry in [`ModuleItems::enums`], indexed by the enclosed ID.
    Enum(EnumId),
    /// An entry in [`ModuleItems::traits`], indexed by the enclosed ID.
    Trait(TraitId),
    /// An entry in [`ModuleItems::impls`], indexed by the enclosed ID.
    Impl(ImplId),
}
