//! Statements distinguish bindings, assignment targets and discarded expressions.
//!
//! ```text
//! var (x, y): Pair = incoming;
//! BindingStmt { binding: Var, pattern: Tuple(x,y), annotation: Some(Pair),
//!               initializer: Some(incoming), terminator: semicolon, ... }
//! x += next;    AssignStmt { target: x, operator: Add, value: next, ... }
//! ```
//!
//! A binding's missing pattern remains a required missing slot; its initializer
//! cannot become the pattern. Assignment targets retain their written expression.

use crate::ast::{
    expr::{BinaryOp, BlockExpr, Expr, Pattern},
    item::{FnDef, StaticDef},
    misc::{BindingKeyword, TypeAnnotation},
    site::{Required, SyntaxSite},
    tokens::{self, OperatorToken, Token},
};

/// A block statement alternative, distinct from its final expression.
///
/// `val x = 1;` selects `BindingStmt`, `x = 2;` selects `AssignStmt`, and
/// `fn f() {}` selects `FnDef`. A local `static var x: i32 = 1;` selects
/// `StaticDef` with the same syntax fields as a module declaration. [`BlockExpr::tail`] stores a final expression;
/// `Error` retains damaged-source coverage.
#[derive(Debug)]
pub enum Stmt {
    BindingStmt(Box<BindingStmt>),
    ExprStmt(Box<ExprStmt>),
    AssignStmt(Box<AssignStmt>),
    FnDef(Box<FnDef>),
    StaticDef(Box<StaticDef>),
    Error(SyntaxSite),
}

node!(
    /// A local binding with a required pattern and optional type/initializer clauses.
    ///
    /// ```text
    /// var (x, y): Pair = incoming;
    /// binding = BindingKeyword(Var), pattern = Tuple(x, y)
    /// annotation = Some(TypeAnnotation(':', Pair)), initializer = Some(Initializer('=', incoming))
    /// terminator = ';' token
    /// ```
    ///
    /// Present required slots are abbreviated. A missing pattern cannot be replaced
    /// by the initializer. A written `=` with no value retains an [`Initializer`]
    /// with a missing expression, distinct from no initializer clause.
    BindingStmt {
        binding: Required<BindingKeyword>,
        pattern: Required<Pattern>,
        annotation: Option<Box<TypeAnnotation>>,
        initializer: Option<Initializer>,
        terminator: Required<Token<tokens::Semi>>,
    }
);

group!(
    /// An equals token followed by a required binding initializer expression.
    ///
    /// In `val x = next;`, `equal` holds `=` and `expression` holds the `next`
    /// path. [`BindingStmt`] owns the pattern and semicolon.
    Initializer {
        pub equal: Token<tokens::Eq>,
        pub expression: Required<Expr>,
        pub else_clause: Option<Box<BindingElse>>,
    }
);

group!(
    /// In `val Some(x) = next() else { return; };`, the block handles a failed match.
    /// A written `else` without a block retains a missing body.
    BindingElse {
        pub keyword: Token<tokens::ElseKw>,
        pub body: Required<BlockExpr>,
    }
);

node!(
    /// An expression used as a statement, with context-dependent termination.
    ///
    /// ```text
    /// work();             expression = CallExpr(work), terminator = Some(Present(';'))
    /// if ready {} next(); first statement: terminator = None
    /// work() next();      first statement: terminator = Some(Missing)
    /// ```
    ///
    /// The expression's required wrapper is abbreviated. A block's final expression
    /// without a semicolon belongs to [`BlockExpr::tail`], not this statement node.
    ExprStmt {
        expression: Required<Expr>,
        terminator: Option<Required<Token<tokens::Semi>>>,
    }
);

/// A plain equals assignment or a compound binary operation.
///
/// `x = y` uses `Assign`; `x += y` uses `Compound(BinaryOp::Add)`.
/// The surrounding [`OperatorToken`] retains the actual assignment spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignmentOp {
    Assign,
    Compound(BinaryOp),
}

node!(
    /// A syntactic assignment target, parsed operator and required value.
    ///
    /// ```text
    /// x += next;
    /// target = PathExpr(x), operator.operation = Compound(Add), value = PathExpr(next)
    /// terminator = ';' token
    /// ```
    ///
    /// Present required slots are abbreviated. Target writeability and place
    /// classification belong to analysis; the parser retains the actual expression.
    AssignStmt {
        target: Required<Expr>,
        operator: Required<OperatorToken<AssignmentOp>>,
        value: Required<Expr>,
        terminator: Required<Token<tokens::Semi>>,
    }
);
