//! Read-only alternatives derived from the stored enums; these never own nodes.

use kagari_base::span::Span;
use kagari_source::source::SourceFile;

use crate::ast::{
    borrow::{Ast, AstNode},
    expr::{
        ArrayExpr, AsyncBlockExpr, AwaitExpr, BinaryExpr, BindingCondition, BlockExpr, BreakExpr,
        CallExpr, CastExpr, ClosureExpr, CollectionExpr, ContinueExpr, Expr, FieldExpr, ForExpr,
        IfExpr, IndexExpr, InterpolatedString, Interpolation, Literal, LoopExpr, MatchExpr,
        ParenExpr, PathExpr, PatternLiteral, PrefixExpr, PropagateExpr, RangeExpr, ReturnExpr,
        StructExpr, TupleExpr, WhileExpr,
    },
    item::{
        ConstDef, EnumDef, FnDef, ImplBlock, Item, ModuleDef, NativeTypeDef, StaticDef, StructDef,
        TraitDef, TypeAlias, UseDecl,
    },
    misc::{AssociatedTypeBinding, Path},
    site::SyntaxSite,
    stmt::{AssignStmt, BindingStmt, ExprStmt, Stmt},
    tokens::{Bang, FormatText, Token},
    ty::{AppliedType, ArrayType, FunctionType, GroupedType, QualifiedType, TupleType, TypeSyntax},
    visit::NodeRef,
};

/// A present condition in either an if or a while expression.
/// A missing condition is absent on the parent during recovery.
#[derive(Debug, Clone, Copy)]
pub enum ConditionView<'a> {
    Expression(ExprView<'a>),
    Binding(Ast<'a, BindingCondition>),
}

/// Ordered string fragments; literal decoding remains in `kagari-source`.
#[derive(Debug, Clone, Copy)]
pub enum StringPartView<'a> {
    Text(Ast<'a, Token<FormatText>>),
    Hole(Ast<'a, Interpolation>),
}

/// A present entry in a generic argument list.
#[derive(Debug, Clone, Copy)]
pub enum GenericArgumentView<'a> {
    Type(Ast<'a, TypeSyntax>),
    Binding(Ast<'a, AssociatedTypeBinding>),
}

#[derive(Debug, Clone, Copy)]
pub enum PatternBoundView<'a> {
    Literal(Ast<'a, PatternLiteral>),
    Path(Ast<'a, PathExpr>),
}

macro_rules! borrowed_enum {
    ($stored:ident, $view:ident { $($variant:ident: $ty:ty),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy)]
        pub enum $view<'a> {
            $($variant(Ast<'a, $ty>),)+
            Error(Ast<'a, SyntaxSite>),
        }

        impl<'a> Ast<'a, $stored> {
            pub fn view(self) -> $view<'a> {
                match self.node {
                    $($stored::$variant(node) => $view::$variant(self.with::<$ty>(node)),)+
                    $stored::Error(site) => $view::Error(self.with(site)),
                }
            }
        }

        impl AstNode for $view<'_> {
            fn body_span(&self) -> Span { match self { $(Self::$variant(node) => node.body_span(),)+ Self::Error(node) => node.body_span() } }

            fn full_span(&self) -> Span { match self { $(Self::$variant(node) => node.full_span(),)+ Self::Error(node) => node.full_span() } }

            fn source(&self) -> &SourceFile { match self { $(Self::$variant(node) => node.source(),)+ Self::Error(node) => node.source() } }
        }

        view_nodes!($view { $($variant),+ });
    };
}

macro_rules! view_nodes {
    (TypeView { $($variant:ident),+ }) => {};
    ($view:ident { $($variant:ident),+ }) => {
        impl<'a> From<$view<'a>> for NodeRef<'a> {
            fn from(view: $view<'a>) -> Self {
                match view { $($view::$variant(node) => node.into(),)+ $view::Error(node) => node.into() }
            }
        }
    };
}

borrowed_enum!(
    Expr,
    ExprView {
        BlockExpr: BlockExpr,
        PathExpr: PathExpr,
        Literal: Literal,
        ParenExpr: ParenExpr,
        PrefixExpr: PrefixExpr,
        CastExpr: CastExpr,
        PropagateExpr: PropagateExpr,
        AwaitExpr: AwaitExpr,
        BinaryExpr: BinaryExpr,
        RangeExpr: RangeExpr,
        CallExpr: CallExpr,
        FieldExpr: FieldExpr,
        IndexExpr: IndexExpr,
        IfExpr: IfExpr,
        StructExpr: StructExpr,
        MatchExpr: MatchExpr,
        LoopExpr: LoopExpr,
        ReturnExpr: ReturnExpr,
        BreakExpr: BreakExpr,
        ContinueExpr: ContinueExpr,
        WhileExpr: WhileExpr,
        ForExpr: ForExpr,
        ClosureExpr: ClosureExpr,
        AsyncBlockExpr: AsyncBlockExpr,
        TupleExpr: TupleExpr,
        ArrayExpr: ArrayExpr,
        CollectionExpr: CollectionExpr,
        InterpolatedString: InterpolatedString,
    }
);

borrowed_enum!(
    Item,
    ItemView {
        ModuleDef: ModuleDef,
        UseDecl: UseDecl,
        FnDef: FnDef,
        ConstDef: ConstDef,
        StaticDef: StaticDef,
        StructDef: StructDef,
        EnumDef: EnumDef,
        TraitDef: TraitDef,
        ImplBlock: ImplBlock,
        TypeAlias: TypeAlias,
        NativeTypeDef: NativeTypeDef,
    }
);

borrowed_enum!(
    Stmt,
    StmtView {
        BindingStmt: BindingStmt,
        ExprStmt: ExprStmt,
        AssignStmt: AssignStmt,
        FnDef: FnDef,
        StaticDef: StaticDef,
    }
);

borrowed_enum!(TypeSyntax, TypeView {
    Named: Path, Applied: AppliedType, Never: Token<Bang>, Grouped: GroupedType,
    Tuple: TupleType, Array: ArrayType, Function: FunctionType, Qualified: QualifiedType,
});
