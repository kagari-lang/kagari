//! Statement/block construction and recursive assignment-place lowering.

use crate::{
    hir::{
        ids::{BlockId, BodyOwner, HirOwner, PlaceId, StmtId},
        item::function::FunctionKind,
        pattern::LoweredPattern,
        place::LoweredPlace,
        stmt::StmtKind,
        writeability::Writeability,
    },
    lower::{
        context::{Lowerer, lower_binary_op, syntax_span},
        expr::lower_plain_path,
    },
};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::BlockExpr,
    stmt::AssignmentOp,
    views::{ExprView, StmtView},
};

use smallvec::SmallVec;

impl Lowerer {
    /// Reserves a block, lowers statements in order, then lowers its optional tail.
    ///
    /// Cancellation stops the statement loop but still finalizes the partial block
    /// and restores the enclosing block. The analysis caller rejects cancelled work.
    pub(crate) fn lower_block(&mut self, block: &Ast<'_, BlockExpr>) -> BlockId {
        let id = self.reserve_block(syntax_span(block));
        let previous_block = self.current_block.replace(id);
        let mut statements = SmallVec::<[_; 8]>::new();
        for stmt in block.statements() {
            if self.cancel.check().is_err() {
                break;
            }
            statements.push(self.lower_stmt(&stmt));
        }
        let tail_expr = block.tail_expr().map(|expr| self.lower_expr(&expr));

        self.body_mut().finish_block(id, &statements, tail_expr);
        self.current_block = previous_block;
        id
    }

    /// Builds binding/control-flow records, using placeholders where required recovered syntax is absent.
    pub(crate) fn lower_stmt(&mut self, stmt: &StmtView<'_>) -> StmtId {
        let kind = match stmt {
            StmtView::FnDef(function) => {
                let block = self.current_block.expect("statement block");
                let id = self.lower_function(function, FunctionKind::Local { block });
                return self.alloc_local_function_stmt(block, syntax_span(stmt), id);
            }
            StmtView::StaticDef(definition) => {
                let block = self.current_block.expect("statement block");
                let HirOwner::Body(BodyOwner::Function(owner)) = block.owner() else {
                    unreachable!("parser restricts local statics to named bodies")
                };
                let id = self.lower_static(definition, Some(owner));
                return self.alloc_local_static_stmt(block, syntax_span(stmt), id);
            }
            StmtView::BindingStmt(stmt) => StmtKind::Binding {
                pattern: stmt
                    .pattern()
                    .map(|pattern| self.lower_pattern(&pattern))
                    .unwrap_or_else(|| self.synthetic_name_pattern("<missing>")),
                writeability: if stmt.is_var() {
                    Writeability::Var
                } else {
                    Writeability::Val
                },
                ty: stmt.ty().map(|ty| self.lower_type(&ty)),
                initializer: stmt
                    .initializer()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                else_block: stmt.else_block().map(|block| self.lower_block(&block)),
            },
            StmtView::AssignStmt(stmt) => StmtKind::Assign {
                op: match stmt.operator() {
                    Some(AssignmentOp::Assign) => None,
                    Some(AssignmentOp::Compound(operator)) => Some(lower_binary_op(operator)),
                    None => {
                        let missing = self.missing_expr();
                        return self.alloc_stmt(syntax_span(stmt), StmtKind::Expr(missing));
                    }
                },
                target: stmt
                    .target()
                    .map(|expr| self.lower_place(&expr))
                    .unwrap_or_else(|| self.synthetic_name_place("<missing>")),
                value: stmt
                    .value()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            StmtView::ReturnStmt(stmt) => StmtKind::Return {
                expr: stmt.expr().map(|expr| self.lower_expr(&expr)),
            },
            StmtView::WhileStmt(stmt) => StmtKind::While {
                condition: self.lower_condition(stmt.binding_condition(), stmt.condition()),
                body: match stmt.body() {
                    Some(body) => self.lower_block(&body),
                    None => self.reserve_block(syntax_span(stmt)),
                },
            },
            StmtView::LoopStmt(stmt) => StmtKind::Loop {
                body: match stmt.body() {
                    Some(body) => self.lower_block(&body),
                    None => self.reserve_block(syntax_span(stmt)),
                },
            },
            StmtView::ForStmt(stmt) => StmtKind::For {
                pattern: stmt
                    .pattern()
                    .map(|pattern| self.lower_pattern(&pattern))
                    .unwrap_or_else(|| {
                        self.alloc_pattern(syntax_span(stmt), LoweredPattern::Wildcard)
                    }),
                iterable: stmt
                    .iterable()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                body: match stmt.body() {
                    Some(body) => self.lower_block(&body),
                    None => self.reserve_block(syntax_span(stmt)),
                },
            },
            StmtView::BreakStmt(stmt) => match stmt.expr() {
                Some(expr) => StmtKind::BreakValue(self.lower_expr(&expr)),
                None => StmtKind::Break,
            },
            StmtView::ContinueStmt(_) => StmtKind::Continue,
            StmtView::Error(_) => StmtKind::Expr(self.missing_expr()),
            StmtView::ExprStmt(stmt) => StmtKind::Expr(
                stmt.expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            ),
        };

        self.alloc_stmt(syntax_span(stmt), kind)
    }

    /// Retains field/index chains as places; general roots become expression-backed places for later validation.
    fn lower_place(&mut self, expr: &ExprView<'_>) -> PlaceId {
        match expr {
            ExprView::PathExpr(path) if let Some(names) = lower_plain_path(*path) => {
                self.alloc_place(syntax_span(path), LoweredPlace::Name(names))
            }
            ExprView::FieldExpr(field) => {
                let base = field
                    .receiver()
                    .map(|expr| self.lower_place(&expr))
                    .unwrap_or_else(|| self.synthetic_name_place("<missing>"));
                self.alloc_place(
                    syntax_span(field),
                    LoweredPlace::Field {
                        base,
                        name: field.name_text().unwrap_or_default(),
                    },
                )
            }
            ExprView::IndexExpr(index_expr) => {
                let base = index_expr
                    .receiver()
                    .map(|expr| self.lower_place(&expr))
                    .unwrap_or_else(|| self.synthetic_name_place("<missing>"));
                let index = index_expr
                    .index()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr());
                self.alloc_place(syntax_span(index_expr), LoweredPlace::Index { base, index })
            }
            ExprView::ParenExpr(paren) => paren
                .expr()
                .map(|expr| self.lower_place(&expr))
                .unwrap_or_else(|| self.synthetic_name_place("<missing>")),
            _ => {
                let value = self.lower_expr(expr);
                self.alloc_place(syntax_span(expr), LoweredPlace::Expr(value))
            }
        }
    }
}
