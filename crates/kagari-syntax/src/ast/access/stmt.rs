//! Statement fields are independent from recognized/recovered expression order.

use crate::ast::{
    borrow::Ast,
    expr::{BlockExpr, Pattern},
    misc::Writeability,
    stmt::{AssignStmt, AssignmentOp, BindingStmt, ExprStmt},
    ty::TypeSyntax,
    views::ExprView,
};

impl<'a> Ast<'a, BindingStmt> {
    required_child!(pattern, Pattern, pattern);

    pub fn writeability(self) -> Option<Writeability> {
        Some(self.node.binding.as_ref()?.writeability)
    }

    pub fn is_val(self) -> bool {
        self.writeability() == Some(Writeability::Val)
    }

    pub fn is_var(self) -> bool {
        self.writeability() == Some(Writeability::Var)
    }

    pub fn ty(self) -> Option<Ast<'a, TypeSyntax>> {
        self.node
            .annotation
            .as_ref()?
            .ty
            .as_ref()
            .map(|ty| self.with(ty))
    }

    pub fn else_block(self) -> Option<Ast<'a, BlockExpr>> {
        let clause = self.node.initializer.as_ref()?.else_clause.as_ref()?;
        clause.body.as_ref().map(|block| self.with(block))
    }

    pub fn initializer(self) -> Option<ExprView<'a>> {
        self.node
            .initializer
            .as_ref()?
            .expression
            .as_ref()
            .map(|expr| self.with(expr).view())
    }
}

impl<'a> Ast<'a, AssignStmt> {
    required_expression!(target, target);
    required_expression!(value, value);

    pub fn operator(self) -> Option<AssignmentOp> {
        Some(self.node.operator.as_ref()?.operation)
    }
}

impl<'a> Ast<'a, ExprStmt> {
    required_expression!(expr, expression);
}
