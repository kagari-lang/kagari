//! Assignment-path syntax kept separate from ordinary value expressions.

use crate::hir::{
    ids::{ExprId, PlaceId},
    path::{Path, PathNames, Symbol},
    stmt::{IdRange, LocalSlot},
};

/// A potential assignment destination decoded without cloning its source spelling.
/// Use [`HirNodes::place_span`](crate::hir::nodes::HirNodes::place_span) for its source range.
#[derive(Debug, Clone, Copy)]
pub struct PlaceView<'a> {
    pub kind: PlaceKind<'a>,
}

/// An unresolved assignment root or projection, with same-body qualified links.
/// In `items[next_index()].count += step()`, the field's base links an index
/// place, which links the named `items` place and the `next_index()` expression.
/// A general expression root is retained even when checking rejects assignment.
#[derive(Debug, Clone, Copy)]
pub enum PlaceKind<'a> {
    Name(PathNames<'a>),
    Expr(ExprId),
    Field { base: PlaceId, name: &'a str },
    Index { base: PlaceId, index: ExprId },
}

pub(crate) enum LoweredPlace<'a> {
    Name(Path<'a>),
    Expr(ExprId),
    Field { base: PlaceId, name: String },
    Index { base: PlaceId, index: ExprId },
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Place {
    Name(IdRange<Symbol>),
    Expr(LocalSlot<ExprId>),
    Field {
        base: LocalSlot<PlaceId>,
        name: Symbol,
    },
    Index {
        base: LocalSlot<PlaceId>,
        index: LocalSlot<ExprId>,
    },
}

const _: () = assert!(size_of::<Place>() <= 12);
