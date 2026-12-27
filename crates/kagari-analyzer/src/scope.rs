//! Demand-built lexical visibility over structural HIR and canonical binding identities.

use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::{
    hir::{
        expr::{Condition, ExprKind},
        ids::{BlockId, BodyOwner, ExprId, FunctionId, HirOwner, PatternId, PlaceId, StmtId},
        item::{Item, function::FunctionKind},
        place::PlaceKind,
        stmt::StmtKind,
    },
    lower::LoweredModule,
};
use kagari_sema::{
    declarations::{Declaration, Declarations},
    resolver::resolved::{Binding, ResolvedName, ResolvedNames},
};
use std::{cmp::Reverse, collections::HashSet};

#[derive(Debug)]
struct Scope<'a> {
    owner: BodyOwner,
    span: Span,
    // Freeze the parent's declaration prefix at entry, especially for named local functions.
    parent: Option<(usize, usize)>,
    bindings: Vec<(&'a Binding, usize)>,
}

#[derive(Debug, Clone, Copy)]
struct Cursor<'a> {
    // An authored byte identifies the scope even at the end of an unfinished block.
    anchor: usize,
    // Completed statements before this position are visible to the next edit.
    offset: usize,
    cancel: &'a CancellationToken,
}

/// Query-local index borrowing the exact lowering and resolution that own its entries.
/// It projects structure and selected identities; it never resolves a spelling or variant.
#[derive(Debug)]
pub(crate) struct ScopeIndex<'a, 'c> {
    lowered: &'a LoweredModule,
    names: &'a ResolvedNames,
    scopes: Vec<Scope<'a>>,
    point: Option<Cursor<'c>>,
}

impl<'a, 'c> ScopeIndex<'a, 'c> {
    #[cfg(test)]
    pub(crate) fn new(lowered: &'a LoweredModule, names: &'a ResolvedNames) -> Self {
        Self::build(lowered, names, None)
    }

    pub(crate) fn at(
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        anchor: usize,
        offset: usize,
        cancel: &'c CancellationToken,
    ) -> (Vec<&'a Binding>, HashSet<&'a str>) {
        let cursor = Cursor {
            anchor,
            offset,
            cancel,
        };
        Self::build(lowered, names, Some(cursor)).collect_visible(anchor, offset)
    }

    /// The region in which removing this declaration could expose a module
    /// name. An earlier lexical blocker survives even across a capture barrier.
    pub(crate) fn unshadowed_extent(
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        declarations: &Declarations,
        target: &Declaration,
        cancel: &'c CancellationToken,
    ) -> Option<Span> {
        let declaration = target.origin.range.start;
        let cursor = Cursor {
            anchor: declaration,
            offset: declaration,
            cancel,
        };
        let index = Self::build(lowered, names, Some(cursor));
        // Scopes are created outside-in, with hoisted items installed before
        // sequential declarations. An initializer can precede its own binding.
        for scope in &index.scopes {
            if !(scope.span.start..scope.span.end).contains(&declaration) {
                continue;
            }
            for (binding, start) in &scope.bindings {
                if binding.name != target.name {
                    continue;
                }
                if declarations
                    .target(binding.resolved.clone())
                    .is_some_and(|decl| decl.id == target.id)
                {
                    return Some(Span::new(*start, scope.span.end));
                }
                if *start <= declaration {
                    return None;
                }
            }
        }
        None
    }

    fn build(
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        point: Option<Cursor<'c>>,
    ) -> Self {
        let mut index = Self {
            lowered,
            names,
            scopes: Vec::new(),
            point,
        };
        for function in &lowered.module.headers.functions {
            if !matches!(function.kind, FunctionKind::Local { .. }) {
                index.function(function.id, None);
            }
        }
        for constant in &lowered.module.headers.consts {
            index.initializer(
                BodyOwner::Const(constant.id),
                lowered.module.const_initializer(constant.id),
            );
        }
        for item in &lowered.module.headers.statics {
            if item.owner.is_some() {
                continue;
            }
            index.initializer(
                BodyOwner::Static(item.id),
                lowered.module.static_initializer(item.id),
            );
        }
        index
    }

    fn contains_cursor(&self, span: Span) -> bool {
        self.point.is_none_or(|point| {
            span.start <= point.anchor && point.anchor < span.end && point.cancel.check().is_ok()
        })
    }

    #[cfg(test)]
    pub(crate) fn visible_bindings(&self, offset: usize) -> Vec<&'a Binding> {
        self.collect_visible(offset, offset).0
    }

    fn collect_visible(
        &self,
        anchor: usize,
        offset: usize,
    ) -> (Vec<&'a Binding>, HashSet<&'a str>) {
        let Some((id, selected)) = self
            .scopes
            .iter()
            .enumerate()
            .filter(|(_, scope)| scope.span.start <= anchor && anchor < scope.span.end)
            .min_by_key(|(id, scope)| (scope.span.end - scope.span.start, Reverse(*id)))
        else {
            return Default::default();
        };
        let owner = selected.owner;
        let mut current = Some((id, selected.bindings.len()));
        let mut seen = HashSet::new();
        let mut visible = Vec::new();
        while let Some((id, limit)) = current {
            let scope = &self.scopes[id];
            for (binding, start) in scope.bindings[..limit].iter().rev() {
                if *start <= offset && seen.insert(binding.name.as_str()) {
                    let accessible = match binding.resolved {
                        ResolvedName::Local(id) => id.owner() == HirOwner::Body(owner),
                        ResolvedName::Param(id) => id.owner() == HirOwner::Body(owner),
                        _ => true,
                    };
                    if accessible {
                        visible.push(*binding);
                    }
                }
            }
            current = scope.parent;
        }
        visible.sort_by(|a, b| a.name.cmp(&b.name));
        (visible, seen)
    }

    fn scope(&mut self, owner: BodyOwner, span: Span, parent: Option<usize>) -> usize {
        let parent = parent.map(|id| (id, self.scopes[id].bindings.len()));
        let id = self.scopes.len();
        self.scopes.push(Scope {
            owner,
            span,
            parent,
            bindings: Vec::new(),
        });
        id
    }

    fn child(&mut self, parent: usize, span: Span) -> usize {
        self.scope(self.scopes[parent].owner, span, Some(parent))
    }

    fn binding(&mut self, scope: usize, name: ResolvedName, start: usize) {
        if let Some(binding) = self.names.binding(&name) {
            assert_eq!(
                binding.owner, self.scopes[scope].owner,
                "binding index owner mismatch"
            );
            self.scopes[scope].bindings.push((binding, start));
        }
    }

    fn pattern(&mut self, scope: usize, pattern: PatternId, start: usize) {
        let _: Result<(), ()> =
            self.lowered
                .module
                .nodes
                .try_for_each_pattern_binding(pattern, |local, _| {
                    self.binding(scope, ResolvedName::Local(local), start);
                    Ok(())
                });
    }

    fn initializer(&mut self, owner: BodyOwner, root: ExprId) {
        let span = self.lowered.module.expr_span(root);
        if !self.contains_cursor(span) {
            return;
        }
        let scope = self.scope(owner, span, None);
        self.expr(root, scope);
    }

    fn function(&mut self, id: FunctionId, parent: Option<usize>) {
        let function = &self.lowered.module.headers.functions[id.index()];
        let span = self.lowered.module.item_site(Item::Function(id)).full;
        if !self.contains_cursor(span) {
            return;
        }
        let Some(body) = self.lowered.module.function_body(id) else {
            return;
        };
        let scope = self.scope(BodyOwner::Function(id), span, parent);
        for param in &function.params {
            self.binding(
                scope,
                ResolvedName::Param(param.id),
                self.lowered.module.block_span(body).start,
            );
        }
        self.block(body, scope);
    }

    fn block(&mut self, id: BlockId, parent: usize) {
        let block = self.lowered.module.block(id);
        let span = self.lowered.module.block_span(id);
        if !self.contains_cursor(span) {
            return;
        }
        let scope = self.child(parent, span);
        // Local function names are hoisted, but their non-capturing environments
        // see only the lexical prefix at their own declaration.
        for stmt in block.statements() {
            if let StmtKind::Function(id) = self.lowered.module.stmt(stmt).kind {
                self.binding(scope, ResolvedName::Function(id), span.start);
            }
        }
        for stmt in block.statements() {
            if self.point.is_some_and(|point| {
                point.offset < self.lowered.module.stmt_span(stmt).start
                    || point.cancel.check().is_err()
            }) {
                break;
            }
            self.stmt(stmt, scope);
        }
        if let Some(expr) = block.tail_expr() {
            self.expr(expr, scope);
        }
    }

    fn condition_block(&mut self, condition: &Condition, body: BlockId, scope: usize) {
        self.expr(condition.value(), scope);
        if let Condition::Binding { pattern, .. } = condition {
            self.pattern_block(*pattern, body, scope);
        } else {
            self.block(body, scope);
        }
    }

    fn pattern_block(&mut self, pattern: PatternId, body: BlockId, scope: usize) {
        let module = &self.lowered.module;
        let span = module.block_span(body);
        // A missing body is lowered to a placeholder spanning the whole control
        // expression. Only an authored block after the pattern introduces names.
        if span.start < module.pattern_span(pattern).end || !self.contains_cursor(span) {
            return;
        }
        let child = self.child(scope, span);
        self.pattern(child, pattern, span.start);
        self.block(body, child);
    }

    fn stmt(&mut self, id: StmtId, scope: usize) {
        match &self.lowered.module.stmt(id).kind {
            StmtKind::Binding {
                pattern,
                initializer,
                else_block,
                ..
            } => {
                self.expr(*initializer, scope);
                if let Some(block) = else_block {
                    self.block(*block, scope);
                }
                self.pattern(scope, *pattern, self.lowered.module.stmt_span(id).end);
            }
            StmtKind::Assign { target, value, .. } => {
                self.place(*target, scope);
                self.expr(*value, scope);
            }
            StmtKind::Expr(expr) => self.expr(*expr, scope),
            StmtKind::Function(id) => self.function(*id, Some(scope)),
            StmtKind::Static(id) => {
                let module = &self.lowered.module;
                let root = module.static_initializer(*id);
                self.binding(
                    scope,
                    ResolvedName::Static(*id),
                    module.item_site(Item::Static(*id)).name_or_full().start,
                );
                // The initializer has its own capture barrier, including the
                // gap after '=' before any expression has been written.
                let child = self.scope(
                    BodyOwner::Static(*id),
                    module.item_site(Item::Static(*id)).full,
                    Some(scope),
                );
                self.expr(root, child);
            }
        }
    }

    fn expr(&mut self, id: ExprId, scope: usize) {
        if !self.contains_cursor(self.lowered.module.expr_span(id)) {
            return;
        }
        match &self.lowered.module.expr(id).kind {
            ExprKind::Missing | ExprKind::Name { .. } | ExprKind::Literal(_) => {}
            ExprKind::FormatPart { expr, .. }
            | ExprKind::Await { expr }
            | ExprKind::Propagate { expr }
            | ExprKind::Cast { expr, .. }
            | ExprKind::Prefix { expr, .. } => self.expr(*expr, scope),
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::ArrayRepeat {
                value: lhs,
                count: rhs,
            } => {
                self.expr(*lhs, scope);
                self.expr(*rhs, scope);
            }
            ExprKind::Range { start, end, .. } => {
                for expr in start.iter().chain(end) {
                    self.expr(*expr, scope);
                }
            }
            ExprKind::Call { callee, args, .. } => {
                self.expr(*callee, scope);
                for arg in args.iter() {
                    self.expr(arg, scope);
                }
            }
            ExprKind::Field { receiver, .. } => self.expr(*receiver, scope),
            ExprKind::Index { receiver, index } => {
                self.expr(*receiver, scope);
                self.expr(*index, scope);
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.condition_block(condition, *then_branch, scope);
                if let Some(expr) = else_branch {
                    self.expr(*expr, scope);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(*scrutinee, scope);
                let module = &self.lowered.module;
                let mut arms = arms.iter().peekable();
                while let Some(arm) = arms.next() {
                    // The binding is available at the guard and arrow, even if
                    // recovery produced a positionless missing arm expression.
                    let start = module.pattern_span(arm.pattern).end;
                    let mut end = module.expr_span(arm.expr).end;
                    if end < start {
                        end = arms.peek().map_or_else(
                            || module.expr_span(id).end,
                            |next| module.pattern_span(next.pattern).start,
                        );
                    }
                    let span = Span::new(start, end.max(start));
                    if !self.contains_cursor(span) {
                        continue;
                    }
                    let child = self.child(scope, span);
                    self.pattern(child, arm.pattern, start);
                    if let Some(guard) = arm.guard {
                        self.expr(guard, child);
                    }
                    self.expr(arm.expr, child);
                }
            }
            ExprKind::StructInit { fields, base, .. } => {
                for field in fields.iter() {
                    self.expr(field.value, scope);
                }
                if let Some(base) = base {
                    self.expr(*base, scope);
                }
            }
            ExprKind::InterpolatedString(elements)
            | ExprKind::Tuple(elements)
            | ExprKind::Collection {
                operands: elements, ..
            }
            | ExprKind::Array { elements, .. } => {
                for expr in elements.iter() {
                    self.expr(expr, scope);
                }
            }
            ExprKind::Return(expr) | ExprKind::Break(expr) => {
                if let Some(expr) = expr {
                    self.expr(*expr, scope);
                }
            }
            ExprKind::While { condition, body } => self.condition_block(condition, *body, scope),
            ExprKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.expr(*iterable, scope);
                self.pattern_block(*pattern, *body, scope);
            }
            ExprKind::Continue => {}
            ExprKind::Block(block) | ExprKind::Loop { body: block } => self.block(*block, scope),
            ExprKind::Closure { params, body, .. } => {
                let child = self.child(scope, self.lowered.module.expr_span(id));
                for param in params.iter() {
                    self.binding(
                        child,
                        ResolvedName::Local(param.local),
                        self.lowered.module.expr_span(*body).start,
                    );
                }
                self.expr(*body, child);
            }
            ExprKind::AsyncBlock { body } => {
                let child = self.child(scope, self.lowered.module.expr_span(id));
                self.expr(*body, child);
            }
        }
    }

    fn place(&mut self, id: PlaceId, scope: usize) {
        match self.lowered.module.place(id).kind {
            PlaceKind::Name(_) => {}
            PlaceKind::Expr(expr) => self.expr(expr, scope),
            PlaceKind::Field { base, .. } => self.place(base, scope),
            PlaceKind::Index { base, index } => {
                self.place(base, scope);
                self.expr(index, scope);
            }
        }
    }
}
