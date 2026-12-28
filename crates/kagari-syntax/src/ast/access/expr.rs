//! Expression access follows authored fields and ordered string/list alternatives.

use crate::{
    ast::{
        borrow::Ast,
        expr::{
            ArrayContents, ArrayExpr, AsyncBlockExpr, AwaitExpr, BinaryExpr, BinaryOp,
            BindingCondition, BlockExpr, BreakExpr, CallExpr, CastExpr, ClosureExpr, ClosureParam,
            ClosureParams, CollectionContents, CollectionEntry, CollectionExpr, Condition,
            FieldExpr, FieldInit, FieldInitList, ForExpr, IfExpr, IndexExpr, InterpolatedString,
            Interpolation, Literal, LoopExpr, MatchArm, MatchArmList, MatchExpr, ParenExpr,
            PathExpr, Pattern, PrefixExpr, PrefixOp, PropagateExpr, RangeExpr, RangeOp, ReturnExpr,
            StringPart, StructEntry, StructExpr, StructUpdateBase, TupleExpr, WhileExpr,
        },
        format::Spec,
        misc::{GenericArgList, Name, Path},
        site::{Required, SeparatedList},
        tokens::{self, Token},
        ty::{QualifiedType, TypeSyntax},
        views::{ConditionView, ExprView, StmtView, StringPartView},
    },
    kind::SyntaxKind,
};
use kagari_base::span::Span;

impl<'a> Ast<'a, BlockExpr> {
    pub fn statements(self) -> impl Iterator<Item = StmtView<'a>> {
        self.node
            .statements
            .iter()
            .map(move |stmt| self.with(stmt).view())
    }

    pub fn tail_expr(self) -> Option<ExprView<'a>> {
        self.node.tail.as_ref().map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, PathExpr> {
    pub fn path(self) -> Option<Ast<'a, Path>> {
        match self.node {
            PathExpr::Plain(path) => Some(self.with(path)),
            PathExpr::Applied(path) => path.path.as_ref().map(|node| self.with(node)),
            PathExpr::Qualified(_) => None,
        }
    }

    pub fn generic_args(self) -> Option<Ast<'a, GenericArgList>> {
        match self.node {
            PathExpr::Applied(path) => Some(self.with(&path.arguments)),
            PathExpr::Plain(_) | PathExpr::Qualified(_) => None,
        }
    }

    pub fn qualified_type(self) -> Option<Ast<'a, QualifiedType>> {
        match self.node {
            PathExpr::Qualified(ty) => Some(self.with::<QualifiedType>(ty)),
            PathExpr::Plain(_) | PathExpr::Applied(_) => None,
        }
    }

    pub fn name(self) -> Option<Ast<'a, Name>> {
        match self.node {
            PathExpr::Applied(path) => path
                .member
                .as_ref()?
                .name
                .as_ref()
                .map(|name| self.with(name)),
            PathExpr::Plain(_) | PathExpr::Qualified(_) => None,
        }
    }

    /// The referenced name in `E`, `E<T>` or `E<T>::V`. A trailing separator
    /// leaves this absent, even if the qualifier has a name.
    pub fn terminal(self) -> Option<Ast<'a, Name>> {
        match self.node {
            PathExpr::Applied(path) if path.member.is_some() => self.name(),
            PathExpr::Qualified(_) => self.qualified_type()?.member(),
            PathExpr::Plain(_) | PathExpr::Applied(_) => self.path()?.terminal(),
        }
    }

    pub fn name_text(self) -> Option<String> {
        if let Some(qualified) = self.qualified_type() {
            return qualified.member()?.text();
        }
        let mut path = self.path()?.text()?;
        if let Some(name) = self.name() {
            path.push_str("::");
            path.push_str(&name.text()?);
        }
        Some(path)
    }
}

impl Ast<'_, Literal> {
    /// Copy the literal's source spelling, including delimiters and escapes.
    /// This does not decode its value; use `source_text()` to borrow the spelling.
    pub fn text(self) -> Option<String> {
        Some(self.source_text().to_owned())
    }

    pub fn kind(self) -> Option<SyntaxKind> {
        Some(
            self.owner
                .lexical
                .kind(self.node.token.index() as usize)
                .to_syntax_kind(),
        )
    }
}

impl<'a> Ast<'a, ParenExpr> {
    required_expression!(expr, expression);
}

impl<'a> Ast<'a, PropagateExpr> {
    required_expression!(expr, expression);
}

impl<'a> Ast<'a, AwaitExpr> {
    required_expression!(expr, expression);
}

impl<'a> Ast<'a, PrefixExpr> {
    required_expression!(expr, expression);

    pub fn operator(self) -> Option<PrefixOp> {
        Some(self.node.operator.as_ref()?.operation)
    }
}

impl<'a> Ast<'a, BinaryExpr> {
    required_expression!(lhs, lhs);
    required_expression!(rhs, rhs);

    pub fn operator(self) -> Option<BinaryOp> {
        Some(self.node.operator.as_ref()?.operation)
    }
}

impl<'a> Ast<'a, CastExpr> {
    required_expression!(expr, expression);
    required_child!(ty, TypeSyntax, ty);
}

impl<'a> Ast<'a, RangeExpr> {
    pub fn start(self) -> Option<ExprView<'a>> {
        self.node.start.as_ref().map(|expr| self.with(expr).view())
    }

    /// The present operand only. Inspect `data().end` for the insertion point
    /// of a required but missing `..=` end, as opposed to a legal open end.
    pub fn end(self) -> Option<ExprView<'a>> {
        self.node
            .end
            .as_ref()?
            .as_ref()
            .map(|expr| self.with(expr).view())
    }

    pub fn inclusive(self) -> bool {
        self.node.operator.operation == RangeOp::Inclusive
    }
}

impl<'a> Ast<'a, CallExpr> {
    required_expression!(callee, callee);

    pub fn generic_args(self) -> Option<Ast<'a, GenericArgList>> {
        Some(self.with(&self.node.application.as_ref()?.arguments))
    }

    /// Present arguments in authored order, excluding missing slots and punctuation.
    /// For `f(a,,b,)` this yields `a, b`; inspect `data().arguments.entries` to keep
    /// the missing middle entry and trailing comma. See [`SeparatedList`](crate::ast::site::SeparatedList).
    ///
    /// ```
    /// use kagari_source::source::SourceFile;
    /// use kagari_syntax::{
    ///     ast::{site::Required, views::{ConditionView, ExprView, ItemView}},
    ///     parser::{ParseOptions, parse},
    /// };
    /// let source = SourceFile::new("recovery.kgr", "fn f() { f(a,,b,) }");
    /// let parsed = parse(&source, ParseOptions::default(), &Default::default())?;
    /// assert!(!parsed.diagnostics().is_empty());
    /// let root = parsed.module();
    /// let ItemView::FnDef(function) = root.items().next().unwrap() else { panic!() };
    /// let ExprView::CallExpr(call) = function.body().unwrap().tail_expr().unwrap()
    ///     else { panic!() };
    /// assert_eq!(call.args().count(), 2);
    /// let entries = &call.data().arguments.entries;
    /// assert_eq!(entries.len(), 3);
    /// assert!(matches!(entries[1].element, Required::Missing { .. }));
    /// # Ok::<(), kagari_base::cancellation::Cancelled>(())
    /// ```
    pub fn args(self) -> impl Iterator<Item = ExprView<'a>> {
        self.list(&self.node.arguments).map(|expr| expr.view())
    }

    /// Returns the argument interior and zero-based slot at a physical byte offset.
    /// Both edges accept insertions. A missing close ends at its recovery anchor.
    /// Returns `None` outside the parentheses or if the opening token is missing.
    /// In `f(g(a,b),,c)`, the slot at `c` is 2.
    pub fn argument_slot(self, offset: usize) -> Option<(Span, usize)> {
        self.with(&self.node.arguments)
            .argument_slot(&self.node.open, &self.node.close, offset)
    }
}

impl<'a> Ast<'a, FieldExpr> {
    required_expression!(receiver, receiver);
    required_child!(name, Name, name);

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }
}

impl<'a> Ast<'a, IndexExpr> {
    required_expression!(receiver, receiver);
    required_expression!(index, index);
}

macro_rules! condition_access {
    () => {
        pub fn condition(self) -> Option<ConditionView<'a>> {
            Some(match self.node.condition.as_ref()? {
                Condition::Expression(expr) => ConditionView::Expression(self.with(expr).view()),
                Condition::Binding(binding) => {
                    ConditionView::Binding(self.with::<BindingCondition>(binding))
                }
            })
        }
    };
}

impl<'a> Ast<'a, IfExpr> {
    condition_access!();

    required_child!(then_branch, BlockExpr, then_body);

    pub fn else_branch(self) -> Option<ExprView<'a>> {
        self.node
            .else_clause
            .as_ref()?
            .body
            .as_ref()
            .map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, BindingCondition> {
    required_child!(pattern, crate::ast::expr::Pattern, pattern);
    required_expression!(initializer, initializer);
}

impl<'a> Ast<'a, StructExpr> {
    required_child!(path, PathExpr, path);
    optional_child!(generic_args, GenericArgList, arguments);

    pub fn field_list(self) -> Ast<'a, FieldInitList> {
        self.with(&self.node.fields)
    }
}

impl<'a> Ast<'a, FieldInitList> {
    pub fn fields(self) -> impl Iterator<Item = Ast<'a, FieldInit>> {
        self.list(&self.node.entries)
            .filter_map(|entry| match entry.node {
                StructEntry::Field(field) => Some(entry.with(field)),
                StructEntry::Update(_) => None,
            })
    }

    /// The `..base` entry is always last. Recovery keeps trailing input
    /// outside the typed list, even when a second update was written.
    pub fn update_base(self) -> Option<Ast<'a, StructUpdateBase>> {
        match self.node.entries.entries.last()?.element.as_ref()? {
            StructEntry::Update(update) => Some(self.with(update)),
            StructEntry::Field(_) => None,
        }
    }
}

impl<'a> Ast<'a, FieldInit> {
    required_child!(name, Name, name);

    /// True for `Point { x }`, false for both `x: value` and a recovered `x:`.
    pub fn is_shorthand(self) -> bool {
        self.node.value.is_none()
    }

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }

    pub fn value(self) -> Option<ExprView<'a>> {
        self.node
            .value
            .as_ref()?
            .expression
            .as_ref()
            .map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, StructUpdateBase> {
    required_expression!(value, value);
}

impl<'a> Ast<'a, MatchExpr> {
    required_expression!(scrutinee, scrutinee);

    pub fn arms(self) -> Ast<'a, MatchArmList> {
        self.with(&self.node.arms)
    }
}

impl<'a> Ast<'a, MatchArmList> {
    pub fn arms(self) -> impl Iterator<Item = Ast<'a, MatchArm>> {
        self.list(&self.node.arms)
    }
}

impl<'a> Ast<'a, MatchArm> {
    required_child!(pattern, crate::ast::expr::Pattern, pattern);
    required_expression!(expr, expression);

    pub fn guard(self) -> Option<ExprView<'a>> {
        self.node
            .guard
            .as_ref()?
            .expression
            .as_ref()
            .map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, LoopExpr> {
    required_child!(body, BlockExpr, body);
}

impl<'a> Ast<'a, AsyncBlockExpr> {
    required_child!(body, BlockExpr, body);
}

impl<'a> Ast<'a, ClosureExpr> {
    required_expression!(body, body);

    pub fn is_async(self) -> bool {
        self.node.async_keyword.is_some()
    }

    pub fn params(self) -> impl Iterator<Item = Ast<'a, ClosureParam>> {
        let entries = match self.node.parameters.as_ref() {
            Some(ClosureParams::List(list)) => list.parameters.entries.as_ref(),
            Some(ClosureParams::Empty(_)) | None => &[],
        };
        entries
            .iter()
            .filter_map(move |entry| entry.element.as_ref().map(|param| self.with(param)))
    }
}

impl<'a> Ast<'a, ClosureParam> {
    required_child!(name, Name, name);

    pub fn ty(self) -> Option<Ast<'a, TypeSyntax>> {
        self.node
            .annotation
            .as_ref()?
            .ty
            .as_ref()
            .map(|ty| self.with(ty))
    }
}

impl<'a, T> Ast<'a, SeparatedList<T>> {
    pub(super) fn argument_slot<L, R>(
        self,
        open: &'a Required<Token<L>>,
        close: &'a Required<Token<R>>,
        offset: usize,
    ) -> Option<(Span, usize)> {
        let start = self.with(open.as_ref()?).body_span().end;
        let end = match close {
            Required::Present(close) => self.with(close).body_span().start,
            Required::Missing { at } => *at as usize,
        };
        (start..=end)
            .contains(&offset)
            .then(|| (Span::new(start, end), element_slot(self, offset)))
    }
}

// Separator positions are ordered by the parser, even across missing
// entries. The only entry without a separator can be the last one.
fn element_slot<T>(list: Ast<'_, SeparatedList<T>>, offset: usize) -> usize {
    list.node
        .entries
        .partition_point(|entry| match &entry.separator {
            Some(Required::Present(comma)) => list.with(comma).body_span().end <= offset,
            Some(Required::Missing { at }) => (*at as usize) <= offset,
            None => false,
        })
}

impl<'a> Ast<'a, TupleExpr> {
    /// Counts direct separators up to a physical byte offset. In `(a, b c,)`
    /// the missing comma before `c` puts it in slot 2. The trailing comma
    /// opens slot 3. Missing elements still occupy slots, unlike `elements()`.
    pub fn element_slot(self, offset: usize) -> usize {
        element_slot(self.with(&self.node.elements), offset)
    }

    pub fn elements(self) -> impl Iterator<Item = ExprView<'a>> {
        self.list(&self.node.elements).map(|expr| expr.view())
    }
}

impl<'a> Ast<'a, ArrayExpr> {
    pub fn is_repeat(self) -> bool {
        self.semicolon().is_some()
    }

    /// The separator in `[value; count]`, even if either operand is missing.
    pub fn semicolon(self) -> Option<Ast<'a, Token<tokens::Semi>>> {
        match &self.node.contents {
            ArrayContents::Repeat { separator, .. } => Some(self.with(separator)),
            ArrayContents::List(_) => None,
        }
    }

    pub fn elements(self) -> impl Iterator<Item = ExprView<'a>> {
        let (entries, repeat) = match &self.node.contents {
            ArrayContents::List(elements) => (Some(elements), None),
            ArrayContents::Repeat { value, count, .. } => (None, Some([value, count])),
        };
        entries
            .into_iter()
            .flat_map(move |list| self.list(list))
            .chain(
                repeat
                    .into_iter()
                    .flatten()
                    .filter_map(move |value| value.as_ref().map(|expr| self.with(expr))),
            )
            .map(|expr| expr.view())
    }
}

impl<'a> Ast<'a, CollectionExpr> {
    required_child!(path, PathExpr, path);

    pub fn is_repeat(self) -> bool {
        self.semicolon().is_some()
    }

    pub fn is_entries(self) -> bool {
        matches!(self.node.contents, CollectionContents::Entries(_))
    }

    /// Ordinary elements only. Repeat operands are available by role, even
    /// if one is missing during recovery.
    pub fn elements(self) -> impl Iterator<Item = ExprView<'a>> {
        let elements = match &self.node.contents {
            CollectionContents::Items(ArrayContents::List(elements)) => Some(elements),
            _ => None,
        };
        elements
            .into_iter()
            .flat_map(move |list| self.list(list))
            .map(|expr| expr.view())
    }

    pub fn entries(self) -> impl Iterator<Item = Ast<'a, CollectionEntry>> {
        let entries = match &self.node.contents {
            CollectionContents::Entries(entries) => Some(entries),
            _ => None,
        };
        entries.into_iter().flat_map(move |list| self.list(list))
    }

    pub fn semicolon(self) -> Option<Ast<'a, Token<tokens::Semi>>> {
        match &self.node.contents {
            CollectionContents::Items(ArrayContents::Repeat { separator, .. }) => {
                Some(self.with(separator))
            }
            _ => None,
        }
    }

    pub fn repeat_value(self) -> Option<ExprView<'a>> {
        match &self.node.contents {
            CollectionContents::Items(ArrayContents::Repeat { value, .. }) => {
                value.as_ref().map(|expr| self.with(expr).view())
            }
            _ => None,
        }
    }

    pub fn repeat_count(self) -> Option<ExprView<'a>> {
        match &self.node.contents {
            CollectionContents::Items(ArrayContents::Repeat { count, .. }) => {
                count.as_ref().map(|expr| self.with(expr).view())
            }
            _ => None,
        }
    }
}

impl<'a> Ast<'a, CollectionEntry> {
    required_expression!(key, key);
    required_child!(colon, Token<tokens::Colon>, colon);
    required_expression!(value, value);
}

impl<'a> Ast<'a, InterpolatedString> {
    pub fn parts(self) -> impl Iterator<Item = StringPartView<'a>> {
        self.node.parts.iter().map(move |part| match part {
            StringPart::Text(text) => StringPartView::Text(self.with(text)),
            StringPart::Hole(hole) => StringPartView::Hole(self.with(hole)),
        })
    }
}

impl<'a> Ast<'a, Interpolation> {
    required_child!(path, PathExpr, expression);

    pub fn debug(self) -> bool {
        self.node
            .marker
            .as_ref()
            .is_some_and(|marker| marker.question.is_some())
    }

    /// Checked static options, absent for plain, Debug and malformed holes.
    pub fn spec(self) -> Option<Spec> {
        self.node.marker.as_ref()?.options.as_ref()?.parsed
    }
}

impl<'a> Ast<'a, ReturnExpr> {
    pub fn expr(self) -> Option<ExprView<'a>> {
        self.node.value.as_ref().map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, BreakExpr> {
    pub fn expr(self) -> Option<ExprView<'a>> {
        self.node.value.as_ref().map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, WhileExpr> {
    required_child!(body, BlockExpr, body);

    condition_access!();
}

impl<'a> Ast<'a, ForExpr> {
    required_child!(pattern, Pattern, pattern);
    required_child!(body, BlockExpr, body);
    required_expression!(iterable, iterable);
}
