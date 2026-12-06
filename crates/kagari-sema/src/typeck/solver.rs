//! Body-local constraint variables, occurs-checked substitutions and deferred numeric/never defaults.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::ids::{ExprId, TypeRefId},
};

/// Constraint storage belongs to one function body, never to a cached signature.
#[derive(Default)]
pub(super) struct Solver {
    /// Stable per-expression/role slots to temporary inference variable numbers.
    variables: HashMap<(ExprId, usize), u32>,
    /// Explicit type-hole sites to temporary inference variables.
    holes: HashMap<TypeRefId, u32>,
    /// Variable-number to optional bound type; occurs checks keep substitutions acyclic.
    bindings: Vec<Option<Ty>>,
    /// Unsolved numeric variables and their fallback intrinsic types.
    numeric: HashMap<u32, BuiltinType>,
    /// Unsolved variables eligible for a deferred `never` fallback.
    diverging: HashSet<u32>,
    /// Monotonic change counter used to detect inference progress.
    pub revision: usize,
}

impl Solver {
    /// A divergent expression supplies a fallback, not an equality constraint.
    pub fn defer_never(&mut self, ty: &Ty) {
        if let TyKind::Infer(id) = self.resolve(ty).into_kind() {
            self.diverging.insert(id);
        }
    }

    pub fn apply_never_defaults(&mut self) -> bool {
        let mut defaults = self.diverging.iter().copied().collect::<Vec<_>>();
        defaults.sort_unstable();
        let before = self.revision;
        for id in defaults {
            if let TyKind::Infer(root) = self.resolve(&Ty::infer(id)).into_kind() {
                self.bindings[root as usize] = Some(Ty::builtin(BuiltinType::Never));
                self.revision += 1;
            }
        }
        self.revision != before
    }

    /// Gets/allocates an inference variable for an explicit type-hole site.
    pub fn annotation_hole(&mut self, site: TypeRefId) -> Ty {
        let next = self.bindings.len() as u32;
        let id = *self.holes.entry(site).or_insert_with(|| {
            self.bindings.push(None);
            next
        });
        self.resolve(&Ty::infer(id))
    }

    pub fn numeric_variable(&mut self, site: ExprId, fallback: BuiltinType) -> Ty {
        let variable = self.variable(site, 1);
        let TyKind::Infer(id) = variable.kind() else {
            unreachable!()
        };
        self.numeric.insert(*id, fallback);
        self.resolve(&variable)
    }

    pub fn apply_numeric_defaults(&mut self) -> bool {
        let mut defaults = self
            .numeric
            .iter()
            .map(|(id, ty)| (*id, *ty))
            .collect::<Vec<_>>();
        defaults.sort_by_key(|(id, _)| *id);
        let before = self.revision;
        for (id, fallback) in defaults {
            if let TyKind::Infer(root) = self.resolve(&Ty::infer(id)).into_kind() {
                self.bindings[root as usize] = Some(Ty::builtin(fallback));
                self.revision += 1;
            }
        }
        self.revision != before
    }

    /// Gets/allocates the stable inference variable for an expression and local role slot.
    pub fn variable(&mut self, site: ExprId, slot: usize) -> Ty {
        let next = self.bindings.len() as u32;
        let id = *self.variables.entry((site, slot)).or_insert_with(|| {
            self.bindings.push(None);
            next
        });
        Ty::infer(id)
    }

    /// Follows acyclic inference substitutions until stable, retaining unresolved variables.
    pub fn resolve(&self, ty: &Ty) -> Ty {
        let mut result = ty.clone();
        if !ty.has_infer() {
            return result;
        }
        // Occurs checks guarantee an acyclic substitution graph.
        for _ in 0..=self.bindings.len() {
            let next = result.substitute_once(|ty| match ty.kind() {
                TyKind::Infer(id) => self.bindings[*id as usize].clone(),
                _ => None,
            });
            if next == result {
                return result;
            }
            result = next;
        }
        unreachable!("acyclic inference substitutions");
    }

    /// Accumulate compatible structural facts. Conflicts remain for the checked
    /// pass to diagnose at their original expression and parameter locations.
    pub fn constrain(
        &mut self,
        left: &Ty,
        right: &Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut pending = vec![(left.clone(), right.clone())];
        let mut compatible = true;
        while let Some((left, right)) = pending.pop() {
            #[cfg(test)]
            checkpoint(Checkpoint::Constraints);
            cancel.check()?;
            let left = self.resolve(&left);
            let right = self.resolve(&right);
            if left == right {
                continue;
            }
            match (left.kind(), right.kind()) {
                (TyKind::Unknown | TyKind::Error, _) | (_, TyKind::Unknown | TyKind::Error) => {}
                (TyKind::Infer(id), _) | (_, TyKind::Infer(id)) => {
                    let ty = if matches!(left.kind(), TyKind::Infer(_)) {
                        &right
                    } else {
                        &left
                    };
                    // Recovery placeholders are not inference variables. Freezing one
                    // inside a callable signature would prevent later rounds from
                    // recovering its result after the receiver type becomes known.
                    if ty.has_unknown() || ty.has_error() {
                        continue;
                    }
                    if let Some(fallback) = self.numeric.get(id).copied() {
                        let floating = fallback == BuiltinType::F64;
                        let admissible = match ty.kind() {
                            TyKind::Infer(other) => self
                                .numeric
                                .get(other)
                                .is_none_or(|other| (*other == BuiltinType::F64) == floating),
                            TyKind::Builtin(target) => {
                                if floating {
                                    matches!(target, BuiltinType::F32 | BuiltinType::F64)
                                } else {
                                    matches!(
                                        target,
                                        BuiltinType::I8
                                            | BuiltinType::I16
                                            | BuiltinType::I32
                                            | BuiltinType::I64
                                            | BuiltinType::U8
                                            | BuiltinType::U16
                                            | BuiltinType::U32
                                            | BuiltinType::U64
                                    )
                                }
                            }
                            _ => false,
                        };
                        if !admissible {
                            compatible = false;
                            continue;
                        }
                        if let TyKind::Infer(other) = ty.kind() {
                            self.numeric.insert(*other, fallback);
                        }
                    }
                    if ty.has_infer()
                        && ty.any_component(
                            |member| matches!(member.kind(), TyKind::Infer(other) if other == id),
                        )
                    {
                        compatible = false;
                    } else {
                        self.bindings[*id as usize] = Some(ty.clone());
                        self.revision += 1;
                    }
                }
                _ => {
                    let same_shape = match (left.kind(), right.kind()) {
                        (TyKind::Struct(a), TyKind::Struct(b))
                        | (TyKind::NativeObject(a), TyKind::NativeObject(b))
                        | (TyKind::Enum(a), TyKind::Enum(b))
                        | (TyKind::Trait(a), TyKind::Trait(b)) => {
                            a.declaration == b.declaration
                                && a.arguments.len() == b.arguments.len()
                                && a.associated_types.keys().eq(b.associated_types.keys())
                        }
                        (TyKind::Tuple(a), TyKind::Tuple(b)) => a.len() == b.len(),

                        (
                            TyKind::Function { params: a, .. },
                            TyKind::Function { params: b, .. },
                        ) => a.len() == b.len(),
                        (TyKind::Range(_, a), TyKind::Range(_, b)) => a == b,
                        (TyKind::Array(..), TyKind::Array(..)) => true,
                        // Projections are not injective. Only the ordinary
                        // associated-type normalizer may reduce them.
                        _ => false,
                    };
                    if same_shape {
                        let mut a = Vec::new();
                        let mut b = Vec::new();
                        left.map_children(|ty| {
                            a.push(ty.clone());
                            ty.clone()
                        });
                        right.map_children(|ty| {
                            b.push(ty.clone());
                            ty.clone()
                        });
                        pending.extend(a.into_iter().zip(b));
                    } else {
                        compatible = false;
                    }
                }
            }
        }
        Ok(compatible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn later_constraints_resolve_nested_types_without_conflating_recovery() {
        // Variables are allocated directly here to avoid depending on HIR arenas.
        let mut solver = Solver {
            bindings: vec![None, None],
            ..Default::default()
        };
        let a = Ty::infer(0);
        let b = Ty::infer(1);
        let array = Ty::array(Box::new(b.clone()));
        let cancel = CancellationToken::default();
        assert!(solver.constrain(&a, &array, &cancel).unwrap());
        assert!(solver.constrain(&b, &Ty::unknown(), &cancel).unwrap());
        assert_eq!(solver.resolve(&b), b);
        let integer = Ty::builtin(BuiltinType::I32);
        assert!(solver.constrain(&b, &integer, &cancel).unwrap());
        assert_eq!(solver.resolve(&a), Ty::array(Box::new(integer)));
    }

    #[test]
    fn recovering_callable_results_do_not_poison_inference_variables() {
        let mut solver = Solver {
            bindings: vec![None],
            ..Default::default()
        };
        let variable = Ty::infer(0);
        let cancel = CancellationToken::default();
        for recovery in [Ty::unknown(), Ty::error()] {
            let signature = Ty::new(TyKind::Function {
                params: vec![],
                result: Box::new(recovery),
            });
            assert!(solver.constrain(&variable, &signature, &cancel).unwrap());
            assert_eq!(solver.resolve(&variable), variable);
        }
        let signature = Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(Ty::builtin(BuiltinType::I32)),
        });
        assert!(solver.constrain(&variable, &signature, &cancel).unwrap());
        assert_eq!(solver.resolve(&variable), signature);
    }

    #[test]
    fn recursive_constraints_are_rejected_without_installing_a_cycle() {
        let mut solver = Solver {
            bindings: vec![None],
            ..Default::default()
        };
        let variable = Ty::infer(0);
        let nested = Ty::tuple(vec![variable.clone()]);
        assert!(
            !solver
                .constrain(&variable, &nested, &CancellationToken::default())
                .unwrap()
        );
        assert_eq!(solver.resolve(&variable), variable);
    }

    #[test]
    fn cancelled_constraints_do_not_change_bindings() {
        let mut solver = Solver {
            bindings: vec![None],
            ..Default::default()
        };
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            solver.constrain(&Ty::infer(0), &Ty::builtin(BuiltinType::I32), &cancel),
            Err(Cancelled)
        );
        assert_eq!(solver.revision, 0);
    }
}
