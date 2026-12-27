//! Lexical traversal, shadowing, namespace lookup and closure capture collection.

use crate::resolver::resolved::{
    Binding, Lookup, QualifiedMember, ResolvedName, ResolvedNames, project_name,
};
use crate::{semantic::selection::BodySelection, spelling::Search};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::{ClosureParams, Condition, ExprKind, ExprPath},
        ids::{
            BlockId, BodyOwner, ExprId, FunctionId, HirOwner, ParamId, PatternId, PlaceId, StmtId,
        },
        item::{Module, function::FunctionKind},
        path::PathNames,
        pattern::{PatternKind, PositionalPatterns},
        place::PlaceKind,
        stmt::StmtKind,
        writeability::Writeability,
    },
    imports::scope::{DeclarationNames, NameTable, lookup_named_fields},
};
use kagari_types::names::NameNamespace;

use kagari_base::cancellation::{CancellationToken, Cancelled};

/// Disposable semantic frame; snapshots freeze named-local-function environments.
#[derive(Clone)]
struct ActiveScope {
    owner: BodyOwner,
    latest: HashMap<String, ResolvedName>,
}

/// Mutable lexical traversal state for one lowering and shared module inputs.
///
/// `scopes` implements current shadowing and is discarded after resolution.
/// Closure frames accumulate captured bindings, and owner assertions prevent
/// cross-function node traversal. No source-coordinate scope history is published.
pub(crate) struct BodyResolver<'a> {
    cancel: CancellationToken,
    names: &'a NameTable,
    module: &'a Module,
    resolved: ResolvedNames,
    scopes: Vec<ActiveScope>,
    closures: Vec<(ExprId, HashSet<ResolvedName>, Vec<ResolvedName>)>,
    local_scopes: HashMap<FunctionId, Vec<ActiveScope>>,
}

impl<'a> BodyResolver<'a> {
    /// Resolves only constant roots; keeps their facts and pending local scopes for resumption.
    pub(crate) fn constants(
        module: &'a Module,
        names: &'a DeclarationNames,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut resolver = Self {
            cancel: cancel.clone(),
            names: &names.items,
            module,
            resolved: ResolvedNames::new(
                names.items.clone(),
                names.imports.clone(),
                names.catalog.clone(),
                module.nodes.arena(),
            ),
            scopes: Vec::new(),
            closures: Vec::new(),
            local_scopes: HashMap::default(),
        };
        for item in &module.headers.consts {
            cancel.check()?;
            resolver
                .resolve_initializer(BodyOwner::Const(item.id), module.const_initializer(item.id));
        }
        cancel.check()?;
        Ok(resolver)
    }

    /// Borrows constant name facts before resolving any static or function bodies.
    pub(crate) fn constant_names(&self) -> &ResolvedNames {
        &self.resolved
    }

    /// Extends constant facts with static initializers and selected functions in this lowering.
    pub(crate) fn finish(mut self, selection: BodySelection) -> Result<ResolvedNames, Cancelled> {
        debug_assert!(!matches!(selection, BodySelection::Constants));
        let module = self.module;
        let mut static_owners = HashSet::default();
        let all = matches!(selection, BodySelection::All);
        for item in &module.headers.statics {
            self.cancel.check()?;
            if let Some(owner) = item.owner {
                if !all {
                    static_owners.insert(owner);
                }
                continue;
            }
            self.resolve_initializer(
                BodyOwner::Static(item.id),
                module.static_initializer(item.id),
            );
        }
        let required = if all {
            None
        } else {
            Some(self.required_functions(selection, &static_owners)?)
        };
        for function in &module.headers.functions {
            self.cancel.check()?;
            if required
                .as_ref()
                .is_some_and(|ids| !ids.contains(&function.id))
            {
                continue;
            }
            let Some(body) = module.function_body(function.id) else {
                continue;
            };
            self.resolve_function(
                function.id,
                function
                    .params
                    .iter()
                    .map(|param| (param.name.as_str(), param.id)),
                body,
            );
        }
        self.cancel.check()?;
        Ok(self.resolved)
    }

    /// Partial queries need lexical ancestors for declaration-time scopes.
    /// Whole-module requests already visit every function in declaration order.
    fn required_functions(
        &self,
        selection: BodySelection,
        static_owners: &HashSet<FunctionId>,
    ) -> Result<HashSet<FunctionId>, Cancelled> {
        let module = self.module;
        let mut required = HashSet::default();
        for function in &module.headers.functions {
            self.cancel.check()?;
            if !selection.includes(function.id)
                && !static_owners.contains(&function.id)
                && module
                    .static_initializer_for_function(function.id)
                    .is_none()
            {
                continue;
            }
            let mut id = function.id;
            while required.insert(id) {
                self.cancel.check()?;
                let FunctionKind::Local { block } = module.headers.functions[id.index()].kind
                else {
                    break;
                };
                let HirOwner::Body(BodyOwner::Function(parent)) = block.owner() else {
                    break;
                };
                id = parent;
            }
        }
        Ok(required)
    }

    /// Checks the body owner, binds parameters, visits its nested block scopes and restores the outer scope.
    fn resolve_function(
        &mut self,
        function: FunctionId,
        params: impl Iterator<Item = (&'a str, ParamId)>,
        body: BlockId,
    ) {
        assert_eq!(
            body.owner(),
            HirOwner::Body(BodyOwner::Function(function)),
            "function body owner mismatch"
        );
        self.scopes = self.local_scopes.remove(&function).unwrap_or_default();
        self.begin_body(BodyOwner::Function(function));
        for (name, id) in params {
            self.bind_explicit_name(name, ResolvedName::Param(id), Writeability::Val);
        }
        self.resolve_block(body);
        self.pop_scope();
        self.scopes.clear();
    }

    /// Resolves an initializer under its asserted constant or runtime static owner.
    fn resolve_initializer(&mut self, owner: BodyOwner, expr: ExprId) {
        assert_eq!(
            expr.owner(),
            HirOwner::Body(owner),
            "initializer body owner mismatch"
        );
        self.begin_body(owner);
        self.resolve_expr(expr);
        self.pop_scope();
    }

    fn begin_body(&mut self, owner: BodyOwner) {
        self.push_scope(owner);
        for (id, _) in self.module.nodes.body_type_ref_sites(owner) {
            if self.cancel.check().is_err() {
                break;
            }
            if let Some(path) = self.module.nodes.type_lookup_path(id) {
                self.observe_path(path, NameNamespace::Type);
            }
        }
    }

    fn observe_path(&mut self, path: PathNames<'_>, terminal: NameNamespace) {
        let owner = self.scopes.last().expect("active body").owner;
        for (index, segment) in path.iter().enumerate() {
            let lookup = if index == 0 {
                Lookup::Root
            } else {
                Lookup::Member
            };
            let ns = if index + 1 == path.len() {
                terminal
            } else {
                NameNamespace::Type
            };
            self.resolved.record_lookup(owner, segment, lookup, ns);
        }
    }

    fn resolve_block(&mut self, block_id: BlockId) {
        self.assert_current_owner(block_id.owner());
        let block = self.module.block(block_id);
        self.push_child_scope();
        for stmt in block.statements() {
            if self.cancel.check().is_err() {
                break;
            }
            if let StmtKind::Function(id) = self.module.stmt(stmt).kind {
                let function = &self.module.headers.functions[id.index()];
                self.bind_explicit_name(
                    &function.name,
                    ResolvedName::Function(id),
                    Writeability::Val,
                );
            }
        }
        for stmt in block.statements() {
            if self.cancel.check().is_err() {
                break;
            }
            self.resolve_stmt(stmt);
        }
        if let Some(expr) = block.tail_expr() {
            self.resolve_expr(expr);
        }
        self.pop_scope();
    }

    fn resolve_stmt(&mut self, stmt_id: StmtId) {
        self.assert_current_owner(stmt_id.owner());
        if self.cancel.check().is_err() {
            return;
        }
        let stmt = self.module.stmt(stmt_id);
        match &stmt.kind {
            StmtKind::Binding {
                pattern,
                initializer,
                else_block,
                writeability,
                ..
            } => {
                self.resolve_expr(*initializer);
                if let Some(block) = else_block {
                    self.resolve_block(*block);
                }
                self.resolve_pattern_constructors(*pattern);
                self.bind_pattern_locals(*pattern, *writeability);
            }
            StmtKind::Assign { target, value, .. } => {
                self.resolve_place(*target);
                self.resolve_expr(*value);
            }
            StmtKind::Expr(expr) => self.resolve_expr(*expr),
            StmtKind::Static(id) => {
                let item = self.module.static_item(*id);
                self.bind_explicit_name(&item.name, ResolvedName::Static(*id), item.writeability);
                // Preserve lexical visibility for earlier statics and local functions.
                // The fresh owner blocks reads of parameters and automatic locals.
                self.resolve_initializer(
                    BodyOwner::Static(*id),
                    self.module.static_initializer(*id),
                );
            }
            StmtKind::Function(id) => {
                self.local_scopes.insert(*id, self.scopes.clone());
            }
        }
    }

    fn resolve_condition_block(&mut self, condition: Condition, body: BlockId) {
        self.resolve_expr(condition.value());
        if let Condition::Binding { pattern, .. } = condition {
            self.push_child_scope();
            self.bind_pattern(pattern);
            self.resolve_block(body);
            self.pop_scope();
        } else {
            self.resolve_block(body);
        }
    }

    fn resolve_expr(&mut self, expr_id: ExprId) {
        self.assert_current_owner(expr_id.owner());
        if self.cancel.check().is_err() {
            return;
        }
        let expr = self.module.expr(expr_id);
        match &expr.kind {
            ExprKind::Missing => {}
            // In `<D as Forward<S>>::route` the name is a trait member, not a
            // lexical value (even if a parameter is also called `route`).
            ExprKind::Name {
                path: ExprPath::Qualified { .. },
            } => {}
            ExprKind::Name {
                path: ExprPath::Absolute(path),
            } => {
                self.observe_path(*path, NameNamespace::Value);
                if let Some(hit) = self.resolved.catalog.resolve_absolute(
                    self.names,
                    *path,
                    NameNamespace::Value,
                    &self.cancel,
                ) && let Some(name) = project_name(
                    &self.resolved.catalog,
                    &hit.target,
                    self.names.source_unit(),
                ) {
                    self.resolved.insert_expr(expr_id, name);
                }
            }
            ExprKind::Name { path } => {
                let path = path.names(&self.module.nodes);
                if let Some(resolved) = self.resolve_path(path, NameNamespace::Value) {
                    self.record_capture(&resolved);
                    self.resolved.insert_expr(expr_id, resolved);
                } else if let Some((owner, member)) = path.owner_and_member()
                    && let Some(owner) = self.resolve_path(owner, NameNamespace::Type)
                {
                    self.resolved.insert_qualified_member(
                        expr_id,
                        QualifiedMember {
                            owner,
                            name: member.to_owned(),
                        },
                    );
                } else if let Some(name) = path.single_name()
                    && let Some(replacement) = self.value_spelling(name)
                {
                    self.resolved.lexical.spellings.insert(expr_id, replacement);
                }
            }
            ExprKind::Literal(_) => {}
            ExprKind::FormatPart { expr, .. }
            | ExprKind::Await { expr }
            | ExprKind::Propagate { expr }
            | ExprKind::Cast { expr, .. }
            | ExprKind::Prefix { expr, .. } => self.resolve_expr(*expr),
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::ArrayRepeat {
                value: lhs,
                count: rhs,
            } => {
                self.resolve_expr(*lhs);
                self.resolve_expr(*rhs);
            }
            ExprKind::Range { start, end, .. } => {
                for expr in start.iter().chain(end) {
                    self.resolve_expr(*expr);
                }
            }
            ExprKind::Call { callee, args, .. } => {
                self.resolve_expr(*callee);
                // Both p.make() and Player::make() can consult imported traits.
                // An explicit <Player as Factory>::make has no path owner here.
                match &self.module.expr(*callee).kind {
                    ExprKind::Field { name, .. } => {
                        self.resolved.record_method_call(expr_id, name);
                    }
                    ExprKind::Name { path } => {
                        if let Some((_, name)) = path.names(&self.module.nodes).owner_and_member()
                            && self.resolved.may_use_method_scope(*callee)
                        {
                            self.resolved.record_method_call(expr_id, name);
                        }
                    }
                    _ => {}
                }
                for arg in args.iter() {
                    self.resolve_expr(arg);
                }
            }
            ExprKind::Field { receiver, .. } => self.resolve_expr(*receiver),
            ExprKind::Index { receiver, index } => {
                self.resolve_expr(*receiver);
                self.resolve_expr(*index);
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.resolve_condition_block(*condition, *then_branch);
                if let Some(expr) = else_branch {
                    self.resolve_expr(*expr);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.resolve_expr(*scrutinee);
                for arm in arms.iter() {
                    self.assert_current_owner(arm.pattern.owner());
                    self.push_child_scope();
                    self.bind_pattern(arm.pattern);
                    if let Some(guard) = arm.guard {
                        self.resolve_expr(guard);
                    }
                    self.resolve_expr(arm.expr);
                    self.pop_scope();
                }
            }
            ExprKind::StructInit {
                path, fields, base, ..
            } => {
                let path = path.names(&self.module.nodes);
                match self.resolve_named_fields(path) {
                    Some(resolved) if resolved.is_variant() => {
                        self.resolved.insert_expr(expr_id, resolved)
                    }
                    None if let Some((owner, name)) = path.owner_and_member()
                        && let Some(owner) = self.resolve_path(owner, NameNamespace::Type) =>
                    {
                        self.resolved.insert_qualified_member(
                            expr_id,
                            QualifiedMember {
                                owner,
                                name: name.to_owned(),
                            },
                        );
                    }
                    _ => {}
                }
                for field in fields.iter() {
                    self.resolve_expr(field.value);
                }
                if let Some(base) = base {
                    self.resolve_expr(*base);
                }
            }
            ExprKind::InterpolatedString(elements)
            | ExprKind::Tuple(elements)
            | ExprKind::Collection {
                operands: elements, ..
            }
            | ExprKind::Array { elements, .. } => {
                for expr in elements.iter() {
                    self.resolve_expr(expr);
                }
            }
            ExprKind::Block(block) => self.resolve_block(*block),
            ExprKind::Return(expr) | ExprKind::Break(expr) => {
                if let Some(expr) = expr {
                    self.resolve_expr(*expr);
                }
            }
            ExprKind::While { condition, body } => {
                self.resolve_condition_block(*condition, *body);
            }
            ExprKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.resolve_expr(*iterable);
                self.push_child_scope();
                self.bind_pattern(*pattern);
                self.resolve_block(*body);
                self.pop_scope();
            }
            ExprKind::Continue => {}
            ExprKind::Loop { body } => self.resolve_block(*body),
            ExprKind::Closure { params, body, .. } => {
                self.resolve_closure(expr_id, *params, *body);
            }
            ExprKind::AsyncBlock { body } => {
                self.resolve_closure(expr_id, ClosureParams::empty(expr_id), *body)
            }
        }
    }

    fn resolve_closure(&mut self, expr_id: ExprId, params: ClosureParams<'_>, body: ExprId) {
        let outer = self
            .scopes
            .iter()
            .flat_map(|scope| scope.latest.values().cloned())
            .collect();
        self.closures.push((expr_id, outer, Vec::new()));
        self.push_child_scope();
        for param in params.iter() {
            self.bind_explicit_name(
                self.module.nodes.local(param.local).name,
                ResolvedName::Local(param.local),
                Writeability::Val,
            );
        }
        self.resolve_expr(body);
        self.pop_scope();
        let (_, _, captures) = self.closures.pop().expect("closure context");
        self.resolved.insert_closure_captures(expr_id, captures);
    }

    fn bind_pattern(&mut self, pattern: PatternId) {
        self.resolve_pattern_constructors(pattern);
        self.bind_pattern_locals(pattern, Writeability::Val);
    }

    fn resolve_pattern_constructors(&mut self, pattern: PatternId) {
        self.assert_current_owner(pattern.owner());
        if self.cancel.check().is_err() {
            return;
        }
        match self.module.pattern(pattern).kind {
            PatternKind::Name { local } => {
                self.record_pattern_constructor(
                    pattern,
                    PathNames::single(self.module.nodes.local(local).name),
                );
            }
            PatternKind::EnumVariant { path, fields } => {
                self.record_pattern_constructor(pattern, path);
                for field in fields.elements.iter() {
                    self.resolve_pattern_constructors(field);
                }
            }
            PatternKind::Or(fields)
            | PatternKind::Tuple(PositionalPatterns {
                elements: fields, ..
            }) => {
                for field in fields.iter() {
                    self.resolve_pattern_constructors(field);
                }
            }
            PatternKind::Struct { path, fields, .. } => {
                if let Some(resolved) = self.resolve_named_fields(path) {
                    if resolved.is_variant() {
                        self.resolved
                            .lexical
                            .pattern_constructors
                            .insert(pattern, resolved);
                    } else {
                        self.resolved.lexical.struct_patterns.insert(pattern);
                    }
                }
                for field in fields.iter() {
                    self.resolve_pattern_constructors(field.pattern);
                }
            }
            _ => {}
        }
    }

    fn resolve_named_fields(&mut self, path: PathNames<'_>) -> Option<ResolvedName> {
        lookup_named_fields(
            |namespace| self.resolve_path(path, namespace),
            ResolvedName::is_variant,
        )
    }

    fn record_pattern_constructor(&mut self, pattern: PatternId, path: PathNames<'_>) {
        let Some(resolved) = self.resolve_path(path, NameNamespace::Value) else {
            return;
        };
        if resolved.pattern_constructor_id().is_some() {
            self.resolved
                .lexical
                .pattern_constructors
                .insert(pattern, resolved);
        }
    }

    fn bind_pattern_locals(&mut self, pattern: PatternId, writeability: Writeability) {
        let nodes = &self.module.nodes;
        let _: Result<(), ()> = nodes.visit_pattern_names(pattern, &mut |pattern, local| {
            let name = nodes.local(local).name;
            if !name.is_empty()
                && !self
                    .resolved
                    .lexical
                    .pattern_constructors
                    .contains_key(&pattern)
            {
                self.bind_name(name, ResolvedName::Local(local), writeability);
            }
            Ok(())
        });
    }

    fn resolve_place(&mut self, place_id: PlaceId) {
        self.assert_current_owner(place_id.owner());
        let place = self.module.place(place_id);
        match place.kind {
            PlaceKind::Name(path) => {
                if let Some(resolved) = self.resolve_path(path, NameNamespace::Value) {
                    self.record_capture(&resolved);
                    self.resolved.insert_place(place_id, resolved);
                }
            }
            PlaceKind::Expr(expr) => self.resolve_expr(expr),
            PlaceKind::Field { base, .. } => self.resolve_place(base),
            PlaceKind::Index { base, index } => {
                self.resolve_place(base);
                self.resolve_expr(index);
            }
        }
    }

    fn record_capture(&mut self, resolved: &ResolvedName) {
        if !matches!(resolved, ResolvedName::Local(_) | ResolvedName::Param(_)) {
            return;
        }
        for (_, outer, captures) in &mut self.closures {
            if outer.contains(resolved) && !captures.contains(resolved) {
                captures.push(resolved.clone());
            }
        }
    }

    // Only this walk knows which local bindings are visible at an unresolved use.
    fn value_spelling(&self, name: &str) -> Option<String> {
        let mut search = Search::new(name, &self.cancel)?;
        for scope in &self.scopes {
            self.cancel.check().ok()?;
            for candidate in scope.latest.keys() {
                search.consider(candidate, || {
                    self.binding(candidate, NameNamespace::Value)
                        .flatten()
                        .is_some()
                })?;
            }
        }
        for candidate in self.names.spellings() {
            search.consider(candidate, || {
                matches!(
                    self.names.candidates(candidate, NameNamespace::Value),
                    Some(([_], _))
                ) && self
                    .binding(candidate, NameNamespace::Value)
                    .flatten()
                    .is_some()
            })?;
        }
        search.finish()
    }

    fn binding(&self, name: &str, namespace: NameNamespace) -> Option<Option<ResolvedName>> {
        for scope in self
            .scopes
            .iter()
            .rev()
            .filter(|_| namespace == NameNamespace::Value)
        {
            if let Some(resolved) = scope.latest.get(name) {
                let owner = self.scopes.last().expect("active body").owner;
                let accessible = match resolved {
                    ResolvedName::Local(id) => id.owner() == HirOwner::Body(owner),
                    ResolvedName::Param(id) => id.owner() == HirOwner::Body(owner),
                    _ => true,
                };
                return Some(accessible.then(|| resolved.clone()));
            }
        }
        self.names.lookup(name, namespace).map(|binding| {
            project_name(
                &self.resolved.catalog,
                &binding.target()?,
                self.names.source_unit(),
            )
        })
    }

    /// Checks lexical/module bindings, then qualified lookup. Path roots select Type independently of locals.
    fn resolve_path(
        &mut self,
        path: PathNames<'_>,
        namespace: NameNamespace,
    ) -> Option<ResolvedName> {
        if let Some(binding) = path
            .single_name()
            .and_then(|name| self.binding(name, namespace))
        {
            if !matches!(
                binding,
                Some(ResolvedName::Param(_) | ResolvedName::Local(_))
            ) {
                self.observe_path(path, namespace);
            }
            return binding;
        }
        self.observe_path(path, namespace);
        self.resolved
            .catalog
            .resolve_path(self.names, path, namespace, &self.cancel)
            .and_then(|hit| {
                project_name(
                    &self.resolved.catalog,
                    &hit.target,
                    self.names.source_unit(),
                )
            })
    }

    /// Unlike a pattern, a name-only declaration still binds for error recovery.
    fn bind_explicit_name(
        &mut self,
        name: &str,
        resolved: ResolvedName,
        writeability: Writeability,
    ) {
        if !name.is_empty()
            && let Some(outer) = self.resolve_path(PathNames::single(name), NameNamespace::Value)
            && let Some(constructor) = outer.pattern_constructor_id()
        {
            let owner = self.scopes.last().expect("active body").owner;
            self.resolved
                .lexical
                .binding_conflicts
                .entry(owner)
                .or_default()
                .push((resolved.clone(), constructor.clone()));
        }
        self.bind_name(name, resolved, writeability);
    }

    /// Publishes one canonical binding and updates the disposable lexical frame.
    fn bind_name(&mut self, name: &str, resolved: ResolvedName, writeability: Writeability) {
        match resolved {
            ResolvedName::Param(id) => self.assert_current_owner(id.owner()),
            ResolvedName::Local(id) => self.assert_current_owner(id.owner()),
            ResolvedName::Function(_) | ResolvedName::Static(_) => {}
            _ => unreachable!("only lexical declarations enter a body scope"),
        }
        if let Some(scope) = self.scopes.last_mut() {
            self.resolved.insert_binding(Binding {
                name: name.to_owned(),
                resolved: resolved.clone(),
                owner: scope.owner,
                writeability,
            });
            scope.latest.insert(name.to_owned(), resolved);
        }
    }

    fn push_scope(&mut self, owner: BodyOwner) {
        self.scopes.push(ActiveScope {
            owner,
            latest: HashMap::default(),
        });
    }

    fn push_child_scope(&mut self) {
        let owner = self.scopes.last().expect("body owns its scopes").owner;
        self.push_scope(owner);
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn assert_current_owner(&self, owner: HirOwner) {
        let current = self.scopes.last().expect("body owns its nodes").owner;
        assert_eq!(
            owner,
            HirOwner::Body(current),
            "HIR traversal crossed a body boundary"
        );
    }
}
