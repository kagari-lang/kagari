//! Sparse written paths and implicit Future participation from one HIR arena.

use crate::hir::{
    expr::{ExprKind, ExprPath},
    ids::{ExprId, PatternId, PlaceId, TypeRefId},
    nodes::HirNodes,
    path::PathNames,
    pattern::{PatternBound, PatternKind},
    place::PlaceKind,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::names::NameNamespace;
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
    constructs_future: bool,
}

impl HirNodes {
    /// Retain only distinct qualified path sites and their syntactic lookup roles.
    /// This is derived entirely from the immutable node arena. The import graph
    /// resolves these references independently against each current catalog.
    pub(crate) fn qualified_paths(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(bool, impl Iterator<Item = (PathNames<'_>, PathRole)>), Cancelled> {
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
            paths.constructs_future,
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
        let mut constructs_future = false;
        let mut record = |path: PathNames<'a>, role, node| {
            if !path.qualifier().is_empty() {
                paths.entry((path, role)).or_insert(node);
            }
        };
        let value = PathRole::Name(NameNamespace::Value);
        for (id, ty) in nodes.types() {
            cancel.check()?;
            if let Some(path) = ty.kind.path() {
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
                    constructs_future = true;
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
            constructs_future,
        })
    }
}

impl PathNode {
    fn path(self, nodes: &HirNodes) -> PathNames<'_> {
        match self {
            Self::Type(id) => nodes.type_ref(id).kind.path(),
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
