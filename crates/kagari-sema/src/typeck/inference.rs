//! Body-local inference variables, equality classes, and deferred defaults.

use kagari_hir::{
    collections::{HashMap, HashSet},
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
    receiver: bool,
    /// Final-pass reporting only. Never participates in binding or defaulting.
    diagnosed: bool,
}

enum VarSlot {
    Unbound(Unbound),
    Link(InferVar),
    Resolved { value: Ty, from_divergence: bool },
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

    /// A type supplied solely by a terminating expression is useful for
    /// expression recovery but supplies no constraint to a call's binders.
    pub(super) fn defaulted_by_divergence(&self, site: ExprId, role: usize) -> bool {
        self.site_vars.get(&(site, role)).is_some_and(|id| {
            matches!(
                self.slots[self.root(*id).index()],
                VarSlot::Resolved {
                    from_divergence: true,
                    ..
                }
            )
        })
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
            receiver: false,
            diagnosed: false,
        }));
        id
    }

    fn shallow_variable(&mut self, id: InferVar) -> Ty {
        let root = self.compress(id);
        match &self.slots[root.index()] {
            VarSlot::Unbound(state) => state.ty.clone(),
            VarSlot::Resolved { value, .. } => value.clone(),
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
        let receiver = a.receiver || b.receiver;
        let diagnosed = a.diagnosed || b.diagnosed;
        if a.rank < b.rank {
            mem::swap(&mut left, &mut right);
        }
        let VarSlot::Unbound(root) = &mut self.slots[left.index()] else {
            unreachable!("expected an unbound representative");
        };
        root.kind = kind;
        root.rank = rank;
        root.diverging = diverging;
        root.receiver = receiver;
        root.diagnosed = diagnosed;
        self.slots[right.index()] = VarSlot::Link(left);
        self.revision += 1;
        true
    }

    /// Seal a final result without changing solver evidence. A constructor, its
    /// receiver methods and an enclosing expression can all share one hole.
    /// Only the first use reports it; a fresh binder still needs its own error.
    pub(super) fn seal_inference(&mut self, ty: &Ty) -> (Ty, bool) {
        if !ty.has_infer() && !ty.has_unknown() {
            return (ty.clone(), false);
        }
        let mut missing = false;
        let sealed = ty.substitute_once(|part| {
            if let Some(id) = InferVar::of(part) {
                let root = self.compress(id);
                if let VarSlot::Unbound(state) = &mut self.slots[root.index()] {
                    missing |= !state.diagnosed;
                    state.diagnosed = true;
                } else {
                    missing = true;
                }
            } else if matches!(part.kind(), TyKind::Unknown) {
                missing = true;
            } else {
                return None;
            }
            Some(Ty::error())
        });
        (sealed, missing)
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

    /// A receiver of unknown type can hide the entire signature of a
    /// pending call. Give it the first defaulting round, so the next round
    /// can constrain its arguments and uses of the result before fallback.
    pub(super) fn pending_receiver(&mut self, ty: &Ty) {
        if !ty.has_infer() || !matches!(ty.kind(), TyKind::Infer(_) | TyKind::Projection { .. }) {
            return;
        }
        // A projection may hide the receiver until its inputs are known.
        // Shared subtrees only contribute their variables once.
        let mut pending = vec![ty];
        let mut seen = HashSet::default();
        while let Some(part) = pending.pop() {
            if let Some(id) = InferVar::of(part) {
                let root = self.compress(id);
                if let VarSlot::Unbound(state) = &mut self.slots[root.index()] {
                    state.receiver = true;
                }
            } else if part.has_infer() && seen.insert(part) {
                part.for_each_child(|child| pending.push(child));
            }
        }
    }

    pub(super) fn apply_numeric_defaults(&mut self) -> bool {
        self.apply_defaults(|state| state.kind.fallback().filter(|_| state.receiver))
            || self.apply_defaults(|state| state.kind.fallback())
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
                *slot = VarSlot::Resolved {
                    value: Ty::builtin(ty),
                    from_divergence: ty == BuiltinType::Never,
                };
                self.revision += 1;
            }
        }
        self.revision != before
    }
}

#[cfg(test)]
mod tests;
