//! Structural encoding of frozen body rows, without qualifying their local edges.

use blake3::Hasher;

use crate::hir::{
    expr::{
        literal::{Literal, LiteralKind},
        storage::{Expr, StoredCondition, StoredExprPath},
    },
    nodes::storage::{Body, LocalRoot},
    path::Symbol,
    pattern::{
        Pattern, PatternLiteral, PatternLiteralSlot, StoredPatternBound, StoredPositionalPatterns,
    },
    place::Place,
    stmt::{IdRange, LocalSlot, StoredStmtKind},
};

impl Body {
    pub(in crate::hir::nodes) fn encode_fingerprint(&self, hash: &mut Hasher) {
        let mut e = BodyEncoder { body: self, hash };
        match self.root {
            LocalRoot::Block(slot) => {
                e.tag(0);
                e.slot(slot);
            }
            LocalRoot::Expr(slot) => {
                e.tag(1);
                e.slot(slot);
            }
        }
        e.sequence(&self.blocks, |e, block| {
            e.sequence(
                slice(block.statements, &self.block_statements),
                |e, slot| {
                    e.number(slot.index());
                },
            );
            e.optional(block.tail_expr, BodyEncoder::slot);
        });
        e.sequence(&self.stmts, BodyEncoder::stmt);
        e.sequence(&self.exprs, BodyEncoder::expr);
        e.sequence(&self.places, BodyEncoder::place);
        e.sequence(&self.patterns, BodyEncoder::pattern);
        if let Some(types) = &self.types {
            types.encode_fingerprint(&mut e);
        } else {
            e.number(0);
        }
        e.sequence(&self.locals, |e, name| e.symbol(*name));
    }
}

// Rows are encoded in local slot order. Child lists are encoded at their use
// sites, so pool offsets and the symbol table's insertion order do not enter
// the stream. Only node edges retain numeric slots.
pub(super) struct BodyEncoder<'body, 'hash> {
    body: &'body Body,
    hash: &'hash mut Hasher,
}

impl BodyEncoder<'_, '_> {
    pub(super) fn tag(&mut self, value: u8) {
        self.hash.update(&[value]);
    }

    pub(super) fn flag(&mut self, value: bool) {
        self.tag(u8::from(value));
    }

    fn number(&mut self, value: usize) {
        self.hash.update(&(value as u64).to_le_bytes());
    }

    fn text(&mut self, value: &str) {
        self.number(value.len());
        self.hash.update(value.as_bytes());
    }

    pub(super) fn sequence<T>(&mut self, values: &[T], mut encode: impl FnMut(&mut Self, &T)) {
        self.number(values.len());
        for value in values {
            encode(self, value);
        }
    }

    pub(super) fn optional<T>(&mut self, value: Option<T>, encode: impl FnOnce(&mut Self, T)) {
        self.flag(value.is_some());
        if let Some(value) = value {
            encode(self, value);
        }
    }

    pub(super) fn slot<T>(&mut self, value: LocalSlot<T>) {
        self.number(value.index());
    }

    pub(super) fn slots<T: Copy>(&mut self, values: &[LocalSlot<T>]) {
        self.sequence(values, |e, value| e.slot(*value));
    }

    pub(super) fn symbol(&mut self, name: Symbol) {
        self.text(self.body.names.resolve(name));
    }

    pub(super) fn path(&mut self, segments: IdRange<Symbol>) {
        let names = self.body.names.path(segments);
        self.number(names.len());
        for name in names.iter() {
            self.text(name);
        }
    }

    fn literal(&mut self, literal: &Literal) {
        let Literal { kind, text } = literal;
        match kind {
            LiteralKind::Number => self.tag(0),
            LiteralKind::Float => self.tag(1),
            LiteralKind::String => self.tag(2),
            LiteralKind::Bool => self.tag(3),
            LiteralKind::Char => self.tag(4),
            LiteralKind::Byte(byte) => {
                self.tag(5);
                self.tag(*byte);
            }
        }
        self.text(text);
    }

    fn condition(&mut self, condition: StoredCondition) {
        let StoredCondition { pattern, value } = condition;
        self.optional(pattern, Self::slot);
        self.slot(value);
    }

    fn expr_path(&mut self, path: StoredExprPath) {
        match path {
            StoredExprPath::Absolute(segments) => {
                self.tag(3);
                self.path(segments);
            }
            StoredExprPath::Plain(segments) => {
                self.tag(0);
                self.path(segments);
            }
            StoredExprPath::Applied {
                application,
                member,
            } => {
                self.tag(1);
                self.slot(application);
                self.optional(member, Self::symbol);
            }
            StoredExprPath::Qualified {
                projection,
                constructor_application,
            } => {
                self.tag(2);
                self.slot(projection);
                self.optional(constructor_application, Self::slot);
            }
        }
    }

    fn expr(&mut self, row: &Expr) {
        let pools = &self.body.expr_pools;
        let links = |range| slice(range, &pools.links);
        let extra = pools.extra.as_deref();
        // Fieldless operator and builtin-type enums use declaration-order tags.
        match *row {
            Expr::Missing => self.tag(0),
            Expr::Cast { expr, target } => {
                self.tag(1);
                self.slot(expr);
                self.slot(target);
            }
            Expr::InterpolatedString(parts) => {
                self.tag(2);
                self.slots(links(parts));
            }
            Expr::FormatPart { expr, debug } => {
                self.tag(3);
                self.slot(expr);
                self.flag(debug);
            }
            Expr::Name { path } => {
                self.tag(4);
                self.expr_path(path);
            }
            Expr::Literal(ref literal) => {
                self.tag(5);
                self.literal(literal);
            }
            Expr::Await { expr } => {
                self.tag(6);
                self.slot(expr);
            }
            Expr::Propagate { expr } => {
                self.tag(7);
                self.slot(expr);
            }
            Expr::Prefix { op, expr } => {
                self.tag(8);
                self.tag(op as u8);
                self.slot(expr);
            }
            Expr::Binary { lhs, op, rhs } => {
                self.tag(9);
                self.slot(lhs);
                self.tag(op as u8);
                self.slot(rhs);
            }
            Expr::Range {
                start,
                end,
                inclusive,
            } => {
                self.tag(10);
                self.optional(start, Self::slot);
                self.optional(end, Self::slot);
                self.flag(inclusive);
            }
            Expr::Call {
                callee,
                args,
                type_args,
            } => {
                self.tag(11);
                self.slot(callee);
                self.slots(links(args));
                self.optional(type_args, |e, range| {
                    e.slots(slice(range, extra.map_or(&[], |p| &p.call_types)));
                });
            }
            Expr::Field { receiver, name } => {
                self.tag(12);
                self.slot(receiver);
                self.symbol(name);
            }
            Expr::Index { receiver, index } => {
                self.tag(13);
                self.slot(receiver);
                self.slot(index);
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.tag(14);
                self.condition(condition);
                self.slot(then_branch);
                self.optional(else_branch, Self::slot);
            }
            Expr::Match { scrutinee, arms } => {
                self.tag(15);
                self.slot(scrutinee);
                self.sequence(slice(arms, extra.map_or(&[], |p| &p.arms)), |e, arm| {
                    e.slot(arm.pattern);
                    e.optional(arm.guard, Self::slot);
                    e.slot(arm.expr);
                });
            }
            Expr::Return(value) => {
                self.tag(24);
                self.optional(value, Self::slot);
            }
            Expr::Break(value) => {
                self.tag(25);
                self.optional(value, Self::slot);
            }
            Expr::Continue => self.tag(26),
            Expr::While { condition, body } => {
                self.tag(27);
                self.condition(condition);
                self.slot(body);
            }
            Expr::For {
                pattern,
                iterable,
                body,
            } => {
                self.tag(28);
                self.slot(pattern);
                self.slot(iterable);
                self.slot(body);
            }
            Expr::Loop { body } => {
                self.tag(16);
                self.slot(body);
            }
            Expr::Closure {
                is_async,
                params,
                body,
            } => {
                self.tag(17);
                self.flag(is_async);
                self.sequence(
                    slice(params, extra.map_or(&[], |p| &p.params)),
                    |e, param| {
                        e.slot(param.local);
                        e.optional(param.ty, Self::slot);
                    },
                );
                self.slot(body);
            }
            Expr::AsyncBlock { body } => {
                self.tag(18);
                self.slot(body);
            }
            Expr::StructInit { path, fields, base } => {
                self.tag(19);
                self.expr_path(path);
                self.sequence(
                    slice(fields, extra.map_or(&[], |p| &p.fields)),
                    |e, field| {
                        e.symbol(field.name);
                        e.slot(field.value);
                    },
                );
                self.optional(base, Self::slot);
            }
            Expr::Tuple(elements) => {
                self.tag(20);
                self.slots(links(elements));
            }
            Expr::Array {
                elements,
                element_type,
            } => {
                self.tag(21);
                self.slots(links(elements));
                self.optional(element_type, |e, ty| e.tag(ty as u8));
            }
            Expr::Collection {
                target,
                form,
                operands,
            } => {
                self.tag(29);
                self.slot(target);
                self.tag(form as u8);
                self.slots(links(operands));
            }
            Expr::ArrayRepeat { value, count } => {
                self.tag(22);
                self.slot(value);
                self.slot(count);
            }
            Expr::Block(body) => {
                self.tag(23);
                self.slot(body);
            }
        }
    }

    fn stmt(&mut self, row: &StoredStmtKind) {
        match *row {
            StoredStmtKind::Function(slot) => {
                self.tag(0);
                self.slot(slot);
            }
            StoredStmtKind::Static(slot) => {
                self.tag(11);
                self.slot(slot);
            }
            StoredStmtKind::Binding {
                pattern,
                writeability,
                ty,
                initializer,
                else_block,
            } => {
                self.tag(1);
                self.slot(pattern);
                self.flag(writeability.is_var());
                self.optional(ty, Self::slot);
                self.slot(initializer);
                self.optional(else_block, Self::slot);
            }
            StoredStmtKind::Assign { target, op, value } => {
                self.tag(2);
                self.slot(target);
                self.optional(op, |e, op| e.tag(op as u8));
                self.slot(value);
            }
            StoredStmtKind::Expr(value) => {
                self.tag(10);
                self.slot(value);
            }
        }
    }

    fn place(&mut self, row: &Place) {
        match *row {
            Place::Name(path) => {
                self.tag(0);
                self.path(path);
            }
            Place::Expr(value) => {
                self.tag(1);
                self.slot(value);
            }
            Place::Field { base, name } => {
                self.tag(2);
                self.slot(base);
                self.symbol(name);
            }
            Place::Index { base, index } => {
                self.tag(3);
                self.slot(base);
                self.slot(index);
            }
        }
    }

    fn pattern(&mut self, row: &Pattern) {
        match *row {
            Pattern::Missing => self.tag(8),
            Pattern::Wildcard => self.tag(0),
            Pattern::Or(children) => {
                self.tag(1);
                self.slots(self.body.pool_slice(children, |p| &p.children));
            }
            Pattern::Range {
                start,
                end,
                inclusive,
            } => {
                self.tag(2);
                self.pattern_bound(start);
                self.pattern_bound(end);
                self.flag(inclusive);
            }
            Pattern::Name(local) => {
                self.tag(3);
                self.slot(local);
            }
            Pattern::Literal(slot) => {
                self.tag(4);
                self.pattern_literal(slot);
            }
            Pattern::Tuple(fields) => {
                self.tag(5);
                self.positional_patterns(fields);
            }
            Pattern::Struct {
                path,
                fields,
                has_rest,
            } => {
                self.tag(6);
                self.path(path);
                self.sequence(self.body.pool_slice(fields, |p| &p.fields), |e, field| {
                    e.symbol(field.name);
                    e.slot(field.pattern);
                });
                self.flag(has_rest);
            }
            Pattern::EnumVariant { path, fields } => {
                self.tag(7);
                self.path(path);
                self.optional(fields, Self::positional_patterns);
            }
        }
    }

    fn positional_patterns(&mut self, fields: StoredPositionalPatterns) {
        let StoredPositionalPatterns { elements, rest } = fields;
        self.slots(self.body.pool_slice(elements, |p| &p.children));
        self.optional(rest, |e, rest| e.number((rest.get() - 1) as usize));
    }

    fn pattern_bound(&mut self, bound: StoredPatternBound) {
        match bound {
            StoredPatternBound::Literal(slot) => {
                self.tag(0);
                self.pattern_literal(slot);
            }
            StoredPatternBound::Path(path) => {
                self.tag(1);
                self.path(path);
            }
            StoredPatternBound::Missing => self.tag(2),
            StoredPatternBound::NonPlainPath(slot) => {
                self.tag(3);
                self.slot(slot);
            }
        }
    }

    fn pattern_literal(&mut self, slot: LocalSlot<PatternLiteralSlot>) {
        let PatternLiteral { value, negative } = self.body.pattern_literal(slot);
        self.literal(value);
        self.flag(*negative);
    }
}

fn slice<T>(range: IdRange<T>, pool: &[T]) -> &[T] {
    range.get(pool).expect("invalid HIR body pool range")
}
