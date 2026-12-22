//! Reconcile independently recovered source facts without mutating shared types.
use kagari_types::ty::{Ty, TyKind};

enum Step<'a> {
    Visit(&'a Ty, &'a Ty),
    Finish(&'a Ty, usize),
}

pub(super) fn fill(left: &Ty, right: &Ty) -> Ty {
    let mut pending = vec![Step::Visit(left, right)];
    let mut results = Vec::new();
    while let Some(step) = pending.pop() {
        match step {
            Step::Visit(left, right) => {
                if matches!(right.kind(), TyKind::Unknown | TyKind::Error)
                    || (!left.has_unknown() && !left.has_error())
                {
                    results.push(left.clone());
                } else if matches!(left.kind(), TyKind::Unknown | TyKind::Error) {
                    results.push(right.clone());
                } else {
                    let start = pending.len();
                    pending.push(Step::Finish(left, results.len()));
                    pair_children(left, right, &mut pending);
                    if pending.len() == start + 1 {
                        pending.pop();
                        results.push(left.clone());
                    } else {
                        pending[start + 1..].reverse();
                    }
                }
            }
            Step::Finish(ty, start) => {
                let mut children = results.drain(start..);
                let value = ty.map_children(|_| children.next().expect("one result per child"));
                drop(children);
                results.push(value);
            }
        }
    }
    results.pop().expect("root result")
}

// Pair direct children in map_children order. Projections are not recovery shapes.
fn pair_children<'a>(left: &'a Ty, right: &'a Ty, pending: &mut Vec<Step<'a>>) {
    match (left.kind(), right.kind()) {
        (TyKind::Tuple(left), TyKind::Tuple(right)) if left.len() == right.len() => {
            pending.extend(left.iter().zip(right).map(|(a, b)| Step::Visit(a, b)));
        }
        (TyKind::Range(left, a), TyKind::Range(right, b)) if a == b => {
            pending.push(Step::Visit(left, right));
        }
        (TyKind::Array(left), TyKind::Array(right)) => pending.push(Step::Visit(left, right)),
        (
            TyKind::Function {
                params: a,
                result: left,
            },
            TyKind::Function {
                params: b,
                result: right,
            },
        ) if a.len() == b.len() => {
            pending.extend(a.iter().zip(b).map(|(a, b)| Step::Visit(a, b)));
            pending.push(Step::Visit(left, right));
        }
        (TyKind::NativeObject(left), TyKind::NativeObject(right))
        | (TyKind::Struct(left), TyKind::Struct(right))
        | (TyKind::ValueStruct(left), TyKind::ValueStruct(right))
        | (TyKind::Enum(left), TyKind::Enum(right))
        | (TyKind::Trait(left), TyKind::Trait(right))
            if left.declaration == right.declaration
                && left.arguments.len() == right.arguments.len() =>
        {
            if left
                .associated_types
                .keys()
                .eq(right.associated_types.keys())
            {
                pending.extend(
                    left.associated_types
                        .values()
                        .zip(right.associated_types.values())
                        .map(|(a, b)| Step::Visit(a, b)),
                );
            } else {
                pending.extend(left.associated_types.values().map(|ty| Step::Visit(ty, ty)));
            }
            pending.extend(
                left.arguments
                    .iter()
                    .zip(&right.arguments)
                    .map(|(a, b)| Step::Visit(a, b)),
            );
        }
        _ => {}
    }
}
