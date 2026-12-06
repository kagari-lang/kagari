//! Body-local inference variables, equality classes, and deferred defaults.

use kagari_hir::{
    collections::HashMap,
    hir::ids::{ExprId, TypeRefId},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::mem;

mod equate;
mod resolve;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct InferVar(u32);

impl InferVar {
    fn of(ty: &Ty) -> Option<Self> {
        match ty.kind() {
            TyKind::Infer(id) => Some(Self(*id)),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InferVarKind {
    General,
    Int,
    Float,
}

impl InferVarKind {
    pub(super) fn fallback(self) -> Option<BuiltinType> {
        match self {
            Self::General => None,
            Self::Int => Some(BuiltinType::I32),
            Self::Float => Some(BuiltinType::F64),
        }
    }

    fn merge(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::General, kind) | (kind, Self::General) => Some(kind),
            _ => (self == other).then_some(self),
        }
    }

    pub(super) fn accepts(self, ty: &Ty) -> bool {
        match self {
            Self::General => true,
            Self::Int => ty.is_integer(),
            Self::Float => matches!(
                ty.kind(),
                TyKind::Builtin(BuiltinType::F32 | BuiltinType::F64)
            ),
        }
    }
}

struct Unbound {
    // Share this root's Ty handle across queries. Sites store IDs and never
    // allocate a fresh Ty just to resolve an existing variable.
    ty: Ty,
    kind: InferVarKind,
    rank: u8,
    diverging: bool,
}

enum VarSlot {
    Unbound(Unbound),
    Link(InferVar),
    Resolved(Ty),
}

/// Storage for one body across its inference and final checked passes.
/// Variable IDs name stable slots, not representatives, and never cross bodies.
#[derive(Default)]
pub(super) struct InferenceTable {
    slots: Vec<VarSlot>,
    site_vars: HashMap<(ExprId, usize), InferVar>,
    hole_vars: HashMap<TypeRefId, InferVar>,
    /// Semantic progress only; allocating a site and compressing links do not count.
    pub(super) revision: usize,
}

impl InferenceTable {
    /// An expression role always reuses the same variable slot between passes.
    pub(super) fn variable(&mut self, site: ExprId, role: usize) -> Ty {
        self.site_variable(site, role, InferVarKind::General)
    }

    /// Slot 1 is reserved for the numeric literal's own variable.
    pub(super) fn numeric_variable(&mut self, site: ExprId, kind: InferVarKind) -> Ty {
        self.site_variable(site, 1, kind)
    }

    fn site_variable(&mut self, site: ExprId, role: usize, kind: InferVarKind) -> Ty {
        let id = *self
            .site_vars
            .entry((site, role))
            .or_insert_with(|| Self::allocate(&mut self.slots, kind));
        self.shallow_variable(id)
    }

    pub(super) fn annotation_hole(&mut self, site: TypeRefId) -> Ty {
        let id = *self
            .hole_vars
            .entry(site)
            .or_insert_with(|| Self::allocate(&mut self.slots, InferVarKind::General));
        let ty = self.shallow_variable(id);
        self.deep_resolve(&ty)
    }

    fn allocate(slots: &mut Vec<VarSlot>, kind: InferVarKind) -> InferVar {
        let id = InferVar(u32::try_from(slots.len()).expect("body inference variable index"));
        slots.push(VarSlot::Unbound(Unbound {
            ty: Ty::infer(id.0),
            kind,
            rank: 0,
            diverging: false,
        }));
        id
    }

    fn shallow_variable(&mut self, id: InferVar) -> Ty {
        let root = self.compress(id);
        match &self.slots[root.index()] {
            VarSlot::Unbound(state) => state.ty.clone(),
            VarSlot::Resolved(ty) => ty.clone(),
            VarSlot::Link(_) => unreachable!("representative is not a link"),
        }
    }

    fn root(&self, mut id: InferVar) -> InferVar {
        while let VarSlot::Link(parent) = self.slots[id.index()] {
            id = parent;
        }
        id
    }

    fn compress(&mut self, mut id: InferVar) -> InferVar {
        let root = self.root(id);
        while let VarSlot::Link(parent) = self.slots[id.index()] {
            if parent == root {
                break;
            }
            self.slots[id.index()] = VarSlot::Link(root);
            id = parent;
        }
        root
    }

    fn unbound(&self, id: InferVar) -> &Unbound {
        let VarSlot::Unbound(state) = &self.slots[id.index()] else {
            unreachable!("expected an unbound representative");
        };
        state
    }

    fn union(&mut self, mut left: InferVar, mut right: InferVar) -> bool {
        let a = self.unbound(left);
        let b = self.unbound(right);
        let Some(kind) = a.kind.merge(b.kind) else {
            return false;
        };
        let rank = a.rank.max(b.rank) + u8::from(a.rank == b.rank);
        let diverging = a.diverging || b.diverging;
        if a.rank < b.rank {
            mem::swap(&mut left, &mut right);
        }
        let VarSlot::Unbound(root) = &mut self.slots[left.index()] else {
            unreachable!("expected an unbound representative");
        };
        root.kind = kind;
        root.rank = rank;
        root.diverging = diverging;
        self.slots[right.index()] = VarSlot::Link(left);
        self.revision += 1;
        true
    }

    /// Divergence supplies a last-resort default, not an equality with `never`.
    pub(super) fn defer_never(&mut self, ty: &Ty) {
        if let Some(id) = InferVar::of(ty) {
            let root = self.compress(id);
            if let VarSlot::Unbound(state) = &mut self.slots[root.index()] {
                state.diverging = true;
            }
        }
    }

    pub(super) fn apply_numeric_defaults(&mut self) -> bool {
        self.apply_defaults(|state| state.kind.fallback())
    }

    pub(super) fn apply_never_defaults(&mut self) -> bool {
        self.apply_defaults(|state| state.diverging.then_some(BuiltinType::Never))
    }

    fn apply_defaults(&mut self, fallback: impl Fn(&Unbound) -> Option<BuiltinType>) -> bool {
        let before = self.revision;
        for slot in &mut self.slots {
            if let VarSlot::Unbound(state) = slot
                && let Some(ty) = fallback(state)
            {
                *slot = VarSlot::Resolved(Ty::builtin(ty));
                self.revision += 1;
            }
        }
        self.revision != before
    }
}

#[cfg(test)]
mod tests;
