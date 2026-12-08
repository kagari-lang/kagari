use kagari_types::{
    language::binding,
    ty::{Ty, TyKind},
};

/// Linked, exact semantics of a cold pair Future. Managed edges to its two
/// operands live in the heap object, never in this shared plan.
#[derive(Debug)]
pub(in crate::kernel) struct PairPlan {
    pub(in crate::kernel) inputs: [Ty; 2],
    pub(in crate::kernel) output: Ty,
    pub(in crate::kernel) mode: PairMode,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) enum PairMode {
    Join,
    TryJoin,
}

impl PairPlan {
    pub(in crate::kernel) fn new(inputs: [&Ty; 2], mode: PairMode) -> Option<Self> {
        let [left, right] = inputs;
        let output = match mode {
            PairMode::Join => Ty::tuple(vec![left.clone(), right.clone()]),
            PairMode::TryJoin => {
                let [a, e] = result_parameters(left)?;
                let [b, f] = result_parameters(right)?;
                if e != f {
                    return None;
                }
                binding::result(Ty::tuple(vec![a.clone(), b.clone()]), e.clone())
            }
        };
        Some(Self {
            inputs: inputs.map(Ty::clone),
            output,
            mode,
        })
    }
}

pub(in crate::kernel) fn result_parameters(ty: &Ty) -> Option<[&Ty; 2]> {
    if let TyKind::Enum(ty) = ty.kind()
        && ty.declaration == binding::result_declaration()
        && ty.associated_types.is_empty()
        && let [ok, error] = ty.arguments.as_slice()
    {
        return Some([ok, error]);
    }
    None
}
