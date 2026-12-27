//! Expression syntax, lowering inputs and allocation-free views of body storage.

pub mod literal;
pub mod ops;

use crate::hir::{
    expr::{
        literal::Literal,
        ops::{BinaryOp, PrefixOp},
        storage::{StoredClosureParam, StoredFieldInit, StoredMatchArm},
    },
    ids::{BlockId, ExprId, LocalId, PatternId, TypeRefId},
    nodes::HirNodes,
    path::{NameStorage, Path, PathNames},
    stmt::LocalSlot,
    ty::{TypeBuffer, TypeKind},
};

use kagari_types::scalar::BuiltinType;
use smallvec::SmallVec;

/// A transient expression view with qualified links and borrowed payloads.
///
/// ```text
/// x + 1
/// e -> HirNodes.expr(e) -> ExprView { kind: Binary { lhs: x_id, op: Add, rhs: one_id } }
/// x_id -> ExprView { kind: Name { path: Plain(["x"]) } }
/// one_id -> ExprView { kind: Literal(Literal { kind: Number, text: "1" }) }
/// ```
///
/// The owning body supplies the lowering identity and owner for child links;
/// [`HirNodes::expr_span`](crate::hir::nodes::HirNodes::expr_span) supplies its byte range.
/// Binding, type and call facts are not part of this structural view.
/// Expression lowering builds the rows and child links before checking. See
/// [`ExprKind`] for source shapes, and [`HirNodes`] for checked
/// lookup and physical storage.
#[derive(Debug, Clone, Copy)]
pub struct ExprView<'a> {
    /// Expression form and stored child IDs, before semantic checking.
    pub kind: ExprKind<'a>,
}

/// The suffix of a collection target determines the operation even when
/// different forms have identical operand links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionForm {
    Empty,
    Elements,
    Entries,
    Repeat,
}

// Lowering inputs, stored rows and public views share one expression shape.
macro_rules! expression_kind {
    ($(#[$meta:meta])* $vis:vis enum $kind:ident $(<$lt:lifetime>)? {
        $expr:ty, $ty:ty, $block:ty, $exprs:ty, $types:ty, $name:ty, $literal:ty,
        $path:ty, $pattern:ty, $condition:ty, $arms:ty, $fields:ty, $params:ty
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone)]
        $vis enum $kind $(<$lt>)? {
            /// Placeholder for absent or cancelled expression lowering.
            Missing,
            /// An explicit `value as Type` conversion.
            Cast {
                /// Source value expression.
                expr: $expr,
                /// Target type syntax; the selected conversion is a later fact.
                target: $ty,
            },
            /// Ordered literal-text and formatting-part expression IDs from an interpolated string.
            InterpolatedString($exprs),
            /// One expression hole within an interpolated string.
            FormatPart {
                /// Value to format.
                expr: $expr,
                /// Whether the source requested debug formatting.
                debug: bool,
            },
            /// An unresolved name/path, optionally carrying an explicit receiver/type application.
            Name { path: $path },
            /// A literal spelling and lexical category; scalar interpretation happens later.
            Literal($literal),
            /// Explicit postfix suspension; semantic checking selects the Future output.
            Await {
                /// Expression producing the awaitable.
                expr: $expr,
            },
            /// Postfix `value?`, before Try/FromResidual protocol selection.
            Propagate {
                /// Expression producing the value to branch or propagate.
                expr: $expr,
            },
            /// A unary `-value` or `!value` operation.
            Prefix {
                /// Source unary operator.
                op: PrefixOp,
                /// Operand expression.
                expr: $expr,
            },
            /// An infix expression such as `x + 1` or `a && b`.
            Binary {
                /// Left operand expression.
                lhs: $expr,
                /// Source binary operator; checked operation facts are separate.
                op: BinaryOp,
                /// Right operand expression.
                rhs: $expr,
            },
            /// A range such as `1..3`, `1..=3` or `..end`.
            Range {
                /// Start bound, absent for an open start.
                start: Option<$expr>,
                /// Absent for `a..`; `a..=` and `..=` have a `Missing` expression
                /// at the required end's insertion point.
                end: Option<$expr>,
                /// Whether the source uses `..=` rather than `..`.
                inclusive: bool,
            },
            /// A call whose callee and argument expressions are retained independently.
            Call {
                /// Callee expression, which can be a name, member or value expression.
                callee: $expr,
                /// Argument expressions in source order.
                args: $exprs,
                /// Explicit call-site type arguments; `None` means no such syntax.
                type_args: Option<$types>,
            },
            /// Member access `receiver.name`; callable member selection happens later.
            Field {
                /// Expression supplying the receiver.
                receiver: $expr,
                /// Member spelling, unresolved at this stage.
                name: $name,
            },
            /// Read access `receiver[index]`; assignment uses a separate place form.
            Index {
                /// Indexed value expression.
                receiver: $expr,
                /// Index expression.
                index: $expr,
            },
            /// An `if` expression with an optional `else` branch.
            If {
                /// Plain or pattern-binding condition.
                condition: $condition,
                /// Then block ID; recovery can supply an empty block.
                then_branch: $block,
                /// Else expression, including nested `if` or block expressions; absent when omitted.
                else_branch: Option<$expr>,
            },
            /// A `match` expression with source-ordered alternatives.
            Match {
                /// Value being matched.
                scrutinee: $expr,
                /// Pattern, guard and result records in source order.
                arms: $arms,
            },
            /// An unconditional `loop` expression.
            Loop {
                /// Loop block; `break value` can determine its result type.
                body: $block,
            },
            /// A `return` with an optional value.
            Return(Option<$expr>),
            /// A `while` with an ordinary or pattern-binding condition.
            While {
                /// Condition evaluated before each iteration.
                condition: $condition,
                /// Loop body block.
                body: $block,
            },
            /// A `for pattern in iterable` loop before iterable protocol selection.
            For {
                /// Pattern introducing iteration bindings.
                pattern: $pattern,
                /// Source iterable expression; selected protocol facts belong to type checking.
                iterable: $expr,
                /// Block run for each matched element.
                body: $block,
            },
            /// A loop exit with an optional result.
            Break(Option<$expr>),
            /// A `continue` to the enclosing loop.
            Continue,
            /// A closure such as `|x| x + 1`.
            Closure {
                /// Whether this closure explicitly carries the `async` modifier.
                is_async: bool,
                /// Parameters whose identities are local bindings.
                params: $params,
                /// Expression body; a braced body is an `ExprKind::Block`.
                body: $expr,
            },
            /// A cold future such as `async { value }`, not a callable value.
            /// Captures and callable control-flow boundaries are shared with closures.
            AsyncBlock {
                /// The `ExprKind::Block` for `{ value }`, or `Missing` during recovery.
                body: $expr,
            },
            /// A named-field constructor such as `Point { x: 1 }`.
            StructInit {
                /// Unresolved constructor path.
                path: $path,
                /// Named-field values in source order.
                fields: $fields,
                /// Update operand evaluated after explicit fields; a written incomplete
                /// marker retains Some(Missing), while no marker is None.
                base: Option<$expr>,
            },
            /// Tuple elements such as `(x, y)`, each retained as an expression ID.
            Tuple($exprs),
            /// Fresh builtin array construction, including byte strings lowered to byte items.
            Array {
                /// Elements in evaluation order; byte items retain the original literal span.
                elements: $exprs,
                /// Intrinsic element type for a typed literal, independent of context even
                /// when empty. Ordinary bracket arrays infer their element type instead.
                element_type: Option<BuiltinType>,
            },
            /// `C::[]` has no operands. `C<T>::[x, y]` stores the written type
            /// and elements. `M::[k: v]` interleaves keys and values, while
            /// `C::[x; n]` stores value then count. Missing entry or repeat
            /// expressions retain their positions as missing nodes.
            Collection {
                target: $ty,
                form: CollectionForm,
                operands: $exprs,
            },
            /// Repeated array construction `[value; count]`.
            ArrayRepeat {
                /// Element value expression.
                value: $expr,
                /// Repeat-count expression, not a type-level array length.
                count: $expr,
            },
            /// A braced expression linking to a separate `BlockData` row.
            Block($block),
        }
    };
}

pub(super) mod storage;

expression_kind! {
/// Expression syntax with ID-linked children and borrowed, source-ordered lists.
///
/// In these source-to-field mappings, `e_x` denotes the ExprId of source `x`,
/// `t_i32` denotes its TypeRefId, and `b` denotes a BlockId. IDs are symbolic;
/// use [`HirNodes`]'s `expr`, `type_ref`, `block` and `pattern`
/// accessors to follow the appropriate link. These
/// are context-dependent source fragments, not claims of successful type checking.
///
/// # Names, calls and projections
///
/// ```text
/// x                    -> Name { path: Plain(["x"]) }
/// m::run               -> Name { path: Plain(["m", "run"]) }
/// Pair<i32>::make      -> Name { path: Applied { application: t_pair, member: Some("make") } }
/// t_pair               -> Generic { path: ["Pair"], arguments: [Positional(t_i32)],
///                                   callable_syntax: false }
/// identity::<i32>      -> Name { path: Applied { application: t_identity, member: None } }
/// t_identity           -> Generic { path: ["identity"], arguments: [Positional(t_i32)],
///                                   callable_syntax: false }
/// add(41)              -> Call { callee: e_add, args: [e_41], type_args: None }
/// add::<i32>(41)       -> Call { callee: e_add, args: [e_41], type_args: Some([t_i32]) }
/// object.run(41)       -> Call { callee: e_member, args: [e_41], type_args: None }
/// e_member             -> Field { receiver: e_object, name: "run" }
/// items[i]             -> Index { receiver: e_items, index: e_i }
/// ```
///
/// A callee is an expression, not a FunctionId: it can name a free function,
/// select a method, or evaluate a closure. An applied or qualified path refers to its
/// receiver/type application or a local function value application; `type_args`
/// belongs to the CALL. Checking resolves only argument types for a local function
/// application, never the function name as a type. Neither field stores
/// the callee's checked type. Editor path component sites derive from retained syntax. Member
/// and callable identities are selected by resolution/type checking.
///
/// # Values and operations
///
/// | Source | Kind (all payload fields shown) |
/// | --- | --- |
/// | `42` | `Literal(Literal { kind: Number, text: "42" })` |
/// | `x as i32` | `Cast { expr: e_x, target: t_i32 }` |
/// | `future.await` / `result?` | `Await { expr: e_future }` / `Propagate { expr: e_result }` |
/// | `-x` / `!ready` | `Prefix { op: Neg, expr: e_x }` / `Prefix { op: Not, expr: e_ready }` |
/// | `x + y` / `a && b` | `Binary { lhs: e_x, op: Add, rhs: e_y }` / same fields with AndAnd |
/// | `1..=end` | `Range { start: Some(e_1), end: Some(e_end), inclusive: true }` |
/// | `..end` / `start..` | Range with start/end absent respectively, inclusive false |
/// | `(x, y)` / `()` | `Tuple([e_x, e_y])` / `Tuple([])` |
/// | `[x, y]` / `[]` | `Array { elements: [e_x, e_y] / [], element_type: None }` |
/// | `b"A"` / `b""` | `Array { elements: [e_byte_65] / [], element_type: Some(U8) }` |
/// | `[x; n]` | `ArrayRepeat { value: e_x, count: e_n }` |
/// | `{ x }` | `Block(b)`, with BlockData { statements: [], tail_expr: Some(e_x) } |
///
/// Grouping `(x)` returns e_x directly. The presence of child links does not
/// imply all children always execute: short-circuiting and propagation retain
/// their checked control-flow semantics. Range absence is legal open-bound syntax.
///
/// ```text
/// "count={n}, value={v:?}"
/// -> InterpolatedString([text0, part0, text1, part1])
/// text0 -> Literal(Literal { kind: String, text: "count=" })
/// part0 -> FormatPart { expr: e_n, debug: false }
/// text1 -> Literal(Literal { kind: String, text: ", value=" })
/// part1 -> FormatPart { expr: e_v, debug: true }
/// ```
///
/// Text chunks and FormatPart rows are synthesized by lowering, in source order;
/// escaped doubled braces become literal text. Formatting protocol selection is
/// a later fact, not a method call already present in these nodes.
///
/// # Branches, constructors and closures
///
/// ```text
/// if ready { x } else { y }
/// -> If { condition: Condition::Expr(e_ready), then_branch: b_x, else_branch: Some(e_else) }
/// e_else -> Block(b_y); b_x/b_y -> BlockData with x/y tails
/// if ready { work(); } -> same If, else_branch: None
///
/// match value { Some(x) if ready => x, _ => 0 }
/// -> Match { scrutinee: e_value, arms: [some_arm, fallback_arm] }
/// some_arm = MatchArm { pattern: p_some, guard: Some(e_ready), expr: e_x }
/// fallback_arm = MatchArm { pattern: p_wildcard, guard: None, expr: e_0 }
/// p_some -> PatternKind::EnumVariant { path: ["Some"], fields: [p_x] }
///
/// loop { break 1; } -> Loop { body: b }
/// b -> BlockData { statements: [break_stmt], tail_expr: None }
/// break_stmt -> StmtKind::Expr(e_break)
/// e_break -> Break(Some(e_1))
/// return x -> Return(Some(e_x))
/// while ready {} -> While { condition: Condition::Expr(e_ready), body: b }
/// for x in xs {} -> For { pattern: p_x, iterable: e_xs, body: b }
///
/// |x: i32| x + 1
/// -> Closure { is_async: false, params: [ClosureParam { local: l, ty: Some(t_i32) }],
///              body: e_sum }
/// async |x: i32| { x } -> Closure with is_async true, body pointing to Block(b_x)
///
/// Point { x: 1, y }
/// -> StructInit { path: Plain(["Point"]),
///                 fields: [FieldInit { name: "x", value: e_1 }, FieldInit { name: "y", value: e_y }],
///                 base: None }
/// e_y -> Name { path: Plain(["y"]) } // synthesized shorthand
/// Point<i32> { x: 1 } -> same StructInit with path: Applied { application: t_point, member: None }
/// Point { x: 1, ..previous } -> fields contains only x; base: Some(e_previous)
/// Point { .. } -> base: Some(e_missing), not None
/// ```
///
/// Match arms, field initializers and closure parameters borrow flat body pools.
/// Their children enter expression/pattern/type tables. Closure captures are
/// discovered later; the Closure payload has no capture list. An unannotated
/// parameter stores `ty: None` and requires contextual typing; `||` has no params.
/// A braced closure body uses an expression link to Block, while If/Loop directly
/// link to blocks. A nested `else if` is another If expression rather than a block.
///
/// Missing has no payload and no valid source spelling. Incomplete syntax or
/// cancelled lowering can allocate it to retain a traversable recoverable tree;
/// it does not make the source acceptable for executable lowering.
#[derive(Copy)]
pub enum ExprKind<'a> {
    ExprId, TypeRefId, BlockId, ExprList<'a>, CallTypeArgs<'a>, &'a str, &'a Literal,
    ExprPath<'a>, PatternId, Condition, MatchArms<'a>, FieldInits<'a>, ClosureParams<'a>
}
}

expression_kind! {
    pub(crate) enum LoweredExpr<'a> {
        ExprId, TypeRefId, BlockId, SmallVec<[ExprId; 4]>, TypeBuffer, String, Literal,
        LoweredExprPath<'a>, PatternId, Condition, SmallVec<[MatchArm; 4]>, SmallVec<[FieldInit<String>; 4]>,
        SmallVec<[ClosureParam; 4]>
    }
}

/// An inline boolean or pattern-binding condition, embedded in If/While.
///
/// ```text
/// if ready { work(); } -> Condition::Expr(e_ready)
/// if val Some(x) = value { use_value(x); }
/// -> Condition::Binding { pattern: p, initializer: e_value }
/// p -> HirNodes.pattern -> EnumVariant { path: ["Some"], fields: [p_x] }
/// p_x -> Name { local: l }
/// e_value -> HirNodes.expr -> Name { path: Plain(["value"]) }
/// ```
///
/// The Condition itself has no ID/vector. Expr holds the tested expression;
/// Binding holds a pattern plus the value to match, not an ordinary binding
/// statement. Resolution introduces x in the success scope; checking supplies
/// boolean/pattern facts. The same shape applies to binding while conditions.
#[derive(Debug, Clone, Copy)]
pub enum Condition {
    /// An ordinary condition expression whose boolean type is checked later.
    Expr(ExprId),
    /// A binding condition with a pattern and initializer.
    Binding {
        /// Pattern tested against the initializer and introducing local IDs.
        pattern: PatternId,
        /// Expression supplying the matched value.
        initializer: ExprId,
    },
}

impl Condition {
    /// Returns the tested expression, including the initializer of a binding condition.
    pub fn value(&self) -> ExprId {
        match self {
            Self::Expr(expr) => *expr,
            Self::Binding { initializer, .. } => *initializer,
        }
    }
}

/// A source-ordered match alternative decoded from the body's match-arm pool.
///
/// ```text
/// Some(x) if x > 0 => x
/// MatchArm { pattern: p_some, guard: Some(e_positive), expr: e_x }
/// p_some -> HirNodes.pattern -> EnumVariant { path: ["Some"], fields: [p_x] }
/// e_positive -> HirNodes.expr -> Binary { lhs: e_guard_x, op: Gt, rhs: e_0 }
/// e_x -> HirNodes.expr -> Name { path: Plain(["x"]) }
/// ```
///
/// A plain `_ => 0` has a Wildcard pattern, `guard: None` and a literal body.
/// A braced arm body stores an expression pointing to a block, not a BlockId
/// directly. Resolution/checking establish bindings before the guard/body;
/// pattern success and guard success select the arm.
#[derive(Debug, Clone, Copy)]
pub struct MatchArm {
    /// Pattern to test and bind before evaluating the guard/body.
    pub pattern: PatternId,
    /// Optional `if` guard expression.
    pub guard: Option<ExprId>,
    /// Expression evaluated for the selected arm.
    pub expr: ExprId,
}

/// An expression path, with an explicit application or qualified receiver owned
/// by its type-syntax row. `Pair<i32>::make` stores `Pair` in the application
/// and `make` here; `<T as Trait>::item` stores the entire projection there.
#[derive(Debug, Clone, Copy)]
pub enum ExprPath<'a> {
    Plain(PathNames<'a>),
    /// Compiler-synthesized path rooted at an installed package alias.
    Absolute(PathNames<'a>),
    Applied {
        application: TypeRefId,
        /// `None` for `Pair<i32>`, `Some("")` for the missing name in `Pair<i32>::`.
        member: Option<&'a str>,
    },
    Qualified {
        projection: TypeRefId,
        constructor_application: Option<TypeRefId>,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum LoweredExprPath<'a> {
    Plain(Path<'a>),
    Absolute(Path<'a>),
    Applied {
        application: TypeRefId,
        member: Option<String>,
    },
    Qualified {
        projection: TypeRefId,
        constructor_application: Option<TypeRefId>,
    },
}

impl<'a> ExprPath<'a> {
    pub fn explicit_type(&self) -> Option<TypeRefId> {
        match self {
            Self::Plain(_) | Self::Absolute(_) => None,
            Self::Applied { application, .. } => Some(*application),
            Self::Qualified { projection, .. } => Some(*projection),
        }
    }

    pub fn constructor_application(&self) -> Option<TypeRefId> {
        match self {
            Self::Plain(_) | Self::Absolute(_) => None,
            Self::Applied { application, .. } => Some(*application),
            Self::Qualified {
                constructor_application,
                ..
            } => *constructor_application,
        }
    }

    /// Written names used for lookup or diagnostics, without rendering `::` or type arguments.
    pub fn names(self, nodes: &'a HirNodes) -> PathNames<'a> {
        match self {
            Self::Plain(path) | Self::Absolute(path) => path,
            Self::Applied {
                application,
                member,
            } => {
                let TypeKind::Generic { path, .. } = nodes.type_ref(application).kind else {
                    unreachable!("applied expression paths own a generic type row");
                };
                match member {
                    Some(member) if !path.is_empty() => path.with_terminal(member),
                    _ => path,
                }
            }
            Self::Qualified { projection, .. } => {
                let TypeKind::Projection { member, .. } = nodes.type_ref(projection).kind else {
                    unreachable!("qualified expression paths own a projection row");
                };
                PathNames::single(member)
            }
        }
    }
}

/// A named constructor value decoded from the body's constructor-field pool.
///
/// `Point { x: 1, y }` gives FieldInit { name: "x", value: e_1 } and
/// FieldInit { name: "y", value: e_y }. e_1 points to a number Literal; e_y
/// points to a synthesized Name { path: Plain(["y"]) } expression.
/// `name` selects the declared field; `value` is an expression link, not a type
/// or FieldId. Type checking supplies selected field identities and diagnostics.
#[derive(Debug, Clone, Copy)]
pub struct FieldInit<N> {
    /// Source field name, resolved against the constructor type later.
    pub name: N,
    /// Value expression; shorthand also lowers to a `Name` expression.
    pub value: ExprId,
}

/// An inline closure binder, using LocalId rather than a function ParamId.
///
/// `|x: i32| x + 1` gives ClosureParam { local: l, ty: Some(t) },
/// where t enters HirNodes.types as Named("i32") and l keys local binding/type facts.
/// With contextual `fn(i32) -> i32` typing, `|x| x + 1` stores `ty: None`.
/// The ID is allocated; the name/annotation are source syntax. Closure resolution
/// distinguishes parameter bindings from later-discovered captured outer locals.
#[derive(Debug, Clone, Copy)]
pub struct ClosureParam {
    /// Local binding identity, unlike a declared function's `ParamId`.
    pub local: LocalId,
    /// Explicit type annotation, or absent for inference.
    pub ty: Option<TypeRefId>,
}

// A list owns neither the children nor an expanded list of qualified IDs.
macro_rules! children {
    ($(#[$meta:meta])* $list:ident, $row:ty, $item:ty, |$id:ident, $entry:ident $(, $names:ident)?| $decode:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        pub struct $list<'a> {
            owner: ExprId,
            rows: &'a [$row],
            $($names: &'a NameStorage,)?
        }

        impl<'a> $list<'a> {
            pub(super) fn new(owner: ExprId, rows: &'a [$row], $($names: &'a NameStorage,)?) -> Self {
                Self { owner, rows, $($names,)? }
            }

            fn decode(self, $entry: $row) -> $item {
                let $id = self.owner;
                $(let $names = self.$names;)?
                $decode
            }

            /// Returns the number of elements in this list.
            pub fn len(self) -> usize {
                self.rows.len()
            }

            /// Returns whether this list has no elements.
            pub fn is_empty(self) -> bool {
                self.rows.is_empty()
            }

            /// Decodes one element by position, or returns `None` if absent.
            pub fn get(self, index: usize) -> Option<$item> {
                Some(self.decode(*self.rows.get(index)?))
            }

            /// Visits elements in source order without allocating.
            pub fn iter(self) -> impl ExactSizeIterator<Item = $item> + DoubleEndedIterator + 'a {
                self.rows.iter().map(move |row| self.decode(*row))
            }
        }
    };
}

children! {
    /// Source-ordered expression links qualified to their owning body.
    ExprList, LocalSlot<ExprId>, ExprId, |id, slot| ExprId::new(id.arena(), id.owner(), slot.index())
}

children! {
    /// Explicit call-site type syntax, including an empty recovered argument list.
    CallTypeArgs, LocalSlot<TypeRefId>, TypeRefId, |id, slot| TypeRefId::new(id.arena(), id.owner(), slot.index())
}

children! {
    /// Source-ordered pattern, guard and result links of a match.
    MatchArms, StoredMatchArm, MatchArm, |id, row| row.view(id)
}

impl MatchArms<'_> {
    pub fn split_first(self) -> Option<(MatchArm, Self)> {
        let (first, rows) = self.rows.split_first()?;
        Some((self.decode(*first), Self { rows, ..self }))
    }
}

children! {
    /// Source-ordered field names and value links of a constructor.
    FieldInits, StoredFieldInit, FieldInit<&'a str>, |id, row, names| row.view(id, names)
}

children! {
    /// Source-ordered closure binders and optional type annotations.
    ClosureParams, StoredClosureParam, ClosureParam, |id, row| row.view(id)
}

impl ClosureParams<'_> {
    pub fn empty(id: ExprId) -> Self {
        Self::new(id, &[])
    }
}
