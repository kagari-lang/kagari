//! Structural equality constraints keep compatible facts after a mismatch.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::ty::{Ty, TyKind};
use smallvec::{SmallVec, smallvec};

use super::{InferVar, InferenceTable, VarSlot};

impl InferenceTable {
    /// Pairs are visited LIFO in the original child order. A mismatch does not
    /// undo earlier bindings or skip independent pairs: the checked pass owns
    /// their diagnostics at the original source locations.
    pub(in crate::typeck) fn equate(
        &mut self,
        left: &Ty,
        right: &Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut pending: SmallVec<[(Ty, Ty); 8]> = smallvec![(left.clone(), right.clone())];
        let mut compatible = true;
        while let Some((left, right)) = pending.pop() {
            #[cfg(test)]
            checkpoint(Checkpoint::Constraints);
            cancel.check()?;
            let left = self.shallow_resolve(left);
            let right = self.shallow_resolve(right);
            if left == right {
                continue;
            }
            compatible &= match (left.kind(), right.kind()) {
                (TyKind::Unknown | TyKind::Error, _) | (_, TyKind::Unknown | TyKind::Error) => true,
                (TyKind::Infer(a), TyKind::Infer(b)) => self.union(InferVar(*a), InferVar(*b)),
                (TyKind::Infer(var), _) => self.bind(InferVar(*var), right, cancel)?,
                (_, TyKind::Infer(var)) => self.bind(InferVar(*var), left, cancel)?,
                (TyKind::Projection { .. }, TyKind::Projection { .. }) => {
                    // These opaque types may become equal through existing facts,
                    // but their children cannot supply new equality constraints.
                    self.deep_resolve(&left) == self.deep_resolve(&right)
                }
                _ => push_children(&left, &right, &mut pending),
            };
        }
        Ok(compatible)
    }

    fn shallow_resolve(&mut self, ty: Ty) -> Ty {
        match InferVar::of(&ty) {
            None => ty,
            Some(id) => self.shallow_variable(id),
        }
    }

    fn bind(
        &mut self,
        root: InferVar,
        ty: Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        // Recovery placeholders must not freeze an otherwise refinable type.
        if ty.has_unknown() || ty.has_error() {
            return Ok(true);
        }
        if !self.unbound(root).kind.accepts(&ty) || self.occurs_in(root, &ty, cancel)? {
            return Ok(false);
        }
        self.slots[root.index()] = VarSlot::Resolved {
            value: ty,
            from_divergence: false,
        };
        self.revision += 1;
        Ok(true)
    }
}

fn push_children(left: &Ty, right: &Ty, pending: &mut SmallVec<[(Ty, Ty); 8]>) -> bool {
    let mut push = |a: &Ty, b: &Ty| pending.push((a.clone(), b.clone()));
    match (left.kind(), right.kind()) {
        (TyKind::Struct(a), TyKind::Struct(b))
        | (TyKind::ValueStruct(a), TyKind::ValueStruct(b))
        | (TyKind::NativeObject(a), TyKind::NativeObject(b))
        | (TyKind::Enum(a), TyKind::Enum(b))
        | (TyKind::Trait(a), TyKind::Trait(b))
            if a.declaration == b.declaration
                && a.arguments.len() == b.arguments.len()
                && a.associated_types.keys().eq(b.associated_types.keys()) =>
        {
            // Ty::map_children visited associated values before positional inputs.
            for (a, b) in a.associated_types.values().zip(b.associated_types.values()) {
                push(a, b);
            }
            for (a, b) in a.arguments.iter().zip(&b.arguments) {
                push(a, b);
            }
        }
        (TyKind::Tuple(a), TyKind::Tuple(b)) if a.len() == b.len() => {
            for (a, b) in a.iter().zip(b) {
                push(a, b);
            }
        }
        (
            TyKind::Function {
                params: a,
                result: ar,
            },
            TyKind::Function {
                params: b,
                result: br,
            },
        ) if a.len() == b.len() => {
            for (a, b) in a.iter().zip(b) {
                push(a, b);
            }
            push(ar, br);
        }
        (TyKind::Array(a), TyKind::Array(b)) => push(a, b),
        (TyKind::Range(a, ak), TyKind::Range(b, bk)) if ak == bk => push(a, b),
        _ => return false,
    }
    true
}
