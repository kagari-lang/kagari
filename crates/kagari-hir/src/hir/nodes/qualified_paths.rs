//! Sparse written paths and implicit language type references from one HIR arena.

use crate::hir::{
    expr::{ExprKind, ExprPath},
    ids::{ExprId, PatternId, PlaceId, TypeRefId},
    nodes::HirNodes,
    path::PathNames,
    pattern::{PatternBound, PatternKind},
    place::PlaceKind,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{names::NameNamespace, range::RangeKind};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathRole {
    Name(NameNamespace),
    NamedFields,
    AbsoluteValue,
}

#[derive(Clone, Copy, Debug)]
enum PathNode {
    Type(TypeRefId),
    Expr(ExprId),
    Place(PlaceId),
    Pattern(PatternId),
    RangeStart(PatternId),
    RangeEnd(PatternId),
}

#[derive(Clone, Debug)]
pub(super) struct QualifiedPaths {
    paths: Box<[(PathNode, PathRole)]>,
    implicit: ImplicitTypes,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ImplicitTypes {
    pub(crate) future: bool,
    pub(crate) ranges: u8,
}

impl HirNodes {
    /// Returns the path this row contributes to Type lookup. In `api::Tag::<m::T>`,
    /// the expression owns `api::Tag` in Value and only `m::T` contributes a Type path.
    /// Panics for an invalid or foreign type reference.
    pub fn type_lookup_path(&self, id: TypeRefId) -> Option<PathNames<'_>> {
        let (types, names) = self
            .type_storage(id)
            .expect("foreign or invalid HIR type reference");
        types.lookup_path(id, names)
    }

    /// Retain only distinct qualified path sites and their syntactic lookup roles.
    /// This is derived entirely from the immutable node arena. The import graph
    /// resolves these references independently against each current catalog.
    pub(crate) fn qualified_paths(
        &self,
        cancel: &CancellationToken,
    ) -> Result<
        (
            ImplicitTypes,
            impl Iterator<Item = (PathNames<'_>, PathRole)>,
        ),
        Cancelled,
    > {
        cancel.check()?;
        if self.qualified_paths.get().is_none() {
            let paths = QualifiedPaths::collect(self, cancel)?;
            cancel.check()?;
            let _ = self.qualified_paths.set(paths);
        }
        let paths = self
            .qualified_paths
            .get()
            .expect("qualified path inventory");
        Ok((
            paths.implicit,
            paths
                .paths
                .iter()
                .map(|&(node, role)| (node.path(self), role)),
        ))
    }
}

impl QualifiedPaths {
    fn collect<'a>(nodes: &'a HirNodes, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut paths = BTreeMap::new();
        let mut implicit = ImplicitTypes::default();
        let mut record = |path: PathNames<'a>, role, node| {
            if !path.qualifier().is_empty() {
                paths.entry((path, role)).or_insert(node);
            }
        };
        let value = PathRole::Name(NameNamespace::Value);
        for (id, types, names) in nodes.type_storages() {
            cancel.check()?;
            if let Some(path) = types.lookup_path(id, names) {
                record(
                    path,
                    PathRole::Name(NameNamespace::Type),
                    PathNode::Type(id),
                );
            }
        }
        for (id, expr) in nodes.expressions() {
            cancel.check()?;
            match expr.kind {
                ExprKind::Name {
                    path: ExprPath::Absolute(path),
                } => record(path, PathRole::AbsoluteValue, PathNode::Expr(id)),
                ExprKind::Name { path } => record(path.names(nodes), value, PathNode::Expr(id)),
                ExprKind::StructInit { path, .. } => {
                    record(path.names(nodes), PathRole::NamedFields, PathNode::Expr(id));
                }
                ExprKind::AsyncBlock { .. } | ExprKind::Closure { is_async: true, .. } => {
                    implicit.future = true;
                }
                ExprKind::Range {
                    start,
                    end,
                    inclusive,
                } => {
                    if let Some(kind) =
                        RangeKind::from_parts(start.is_some(), end.is_some(), inclusive)
                    {
                        implicit.ranges |= 1 << kind as u8;
                    }
                }
                _ => {}
            }
        }
        for (id, place) in nodes.places() {
            cancel.check()?;
            if let PlaceKind::Name(path) = place.kind {
                record(path, value, PathNode::Place(id));
            }
        }
        for (id, pattern) in nodes.patterns() {
            cancel.check()?;
            match pattern.kind {
                PatternKind::Struct { path, .. } => {
                    record(path, PathRole::NamedFields, PathNode::Pattern(id));
                }
                PatternKind::EnumVariant { path, .. } => record(path, value, PathNode::Pattern(id)),
                PatternKind::Range { start, end, .. } => {
                    if let PatternBound::Path(path) = start {
                        record(path, value, PathNode::RangeStart(id));
                    }
                    if let PatternBound::Path(path) = end {
                        record(path, value, PathNode::RangeEnd(id));
                    }
                }
                _ => {}
            }
        }
        Ok(Self {
            paths: paths
                .into_iter()
                .map(|((_, role), node)| (node, role))
                .collect(),
            implicit,
        })
    }
}

impl PathNode {
    fn path(self, nodes: &HirNodes) -> PathNames<'_> {
        match self {
            Self::Type(id) => nodes.type_lookup_path(id),
            Self::Expr(id) => match nodes.expr(id).kind {
                ExprKind::Name { path } | ExprKind::StructInit { path, .. } => {
                    Some(path.names(nodes))
                }
                _ => None,
            },
            Self::Place(id) => match nodes.place(id).kind {
                PlaceKind::Name(path) => Some(path),
                _ => None,
            },
            Self::Pattern(id) => match nodes.pattern(id).kind {
                PatternKind::EnumVariant { path, .. } | PatternKind::Struct { path, .. } => {
                    Some(path)
                }
                _ => None,
            },
            Self::RangeStart(id) => match nodes.pattern(id).kind {
                PatternKind::Range {
                    start: PatternBound::Path(path),
                    ..
                } => Some(path),
                _ => None,
            },
            Self::RangeEnd(id) => match nodes.pattern(id).kind {
                PatternKind::Range {
                    end: PatternBound::Path(path),
                    ..
                } => Some(path),
                _ => None,
            },
        }
        .expect("qualified path belongs to this node")
    }
}
