//! Prepare verified structural hash fields in authored order.
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::{ValueType, builtin_representation};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use super::{LinkError, aggregate::field_position, poll};

#[derive(Debug)]
pub(in crate::kernel) struct HashPlan(pub(in crate::kernel) Box<[HashAtom]>);

#[derive(Debug)]
pub(in crate::kernel) enum HashAtom {
    Scalar {
        index: usize,
        ty: ValueType,
    },
    String {
        index: usize,
    },
    Tuple {
        index: usize,
        len: usize,
        end: usize,
    },
}

impl HashPlan {
    pub(super) fn new(ty: &Ty, cancel: &CancellationToken) -> Result<Self, LinkError> {
        let mut atoms = Vec::new();
        prepare(ty, 0, &mut atoms, cancel)?;
        Ok(Self(atoms.into_boxed_slice()))
    }
}

fn prepare(
    ty: &Ty,
    index: usize,
    atoms: &mut Vec<HashAtom>,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    poll(cancel)?;
    match ty.kind() {
        TyKind::Builtin(BuiltinType::String) => atoms.push(HashAtom::String { index }),
        TyKind::Builtin(ty) => atoms.push(HashAtom::Scalar {
            index,
            ty: builtin_representation(*ty),
        }),
        TyKind::Tuple(fields) => {
            let start = atoms.len();
            let len = fields.len();
            atoms.push(HashAtom::Tuple { index, len, end: 0 });
            let mut counts = [0; 2];
            for field in fields {
                let (_, offset) = field_position(&mut counts, field);
                prepare(field, offset, atoms, cancel)?;
            }
            atoms[start] = HashAtom::Tuple {
                index,
                len,
                end: atoms.len(),
            };
        }
        _ => unreachable!("verified compact hash shape"),
    }
    Ok(())
}
