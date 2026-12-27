//! Compare the executed integer range protocol with the installed Core witness.
//! All IDs returned here belong to the candidate product only.

use std::{collections::HashMap, slice};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    evidence::code,
    program::contract::Layout,
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::{
    language::binding::{bound_declaration, bounded_range, option},
    ty::{Ty, TyKind},
};

use crate::code::{LinkError, poll};

pub(in crate::code) fn admit(
    product: &VerifiedCompactProgram,
    official: Option<&'static VerifiedCompactProgram>,
    cancel: &CancellationToken,
) -> Result<HashMap<FunctionRef, FunctionRef>, LinkError> {
    poll(cancel)?;
    let Some(official) = official else {
        return Ok(HashMap::new());
    };
    // Missing exact code disables this optimization.
    // Cancellation alone must abort publication.
    let result = compare(product, official, cancel);
    poll(cancel)?;
    Ok(result.unwrap_or_default())
}

fn integer_item(range: &Ty) -> Option<&Ty> {
    let (item, _) = bounded_range(range)?;
    let TyKind::Builtin(ty) = item.kind() else {
        return None;
    };
    ty.integer_layout()?;
    Some(item)
}

fn compare(
    product: &VerifiedCompactProgram,
    official: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Option<HashMap<FunctionRef, FunctionRef>> {
    let bound = bound_declaration();
    let mut candidate_found = false;
    for body in &product.program().functions {
        cancel.check().ok()?;
        if body.identity.module() == bound.module()
            && matches!(body.signature.params.as_slice(), [ty] if integer_item(ty).is_some())
            && matches!(body.signature.result.kind(), TyKind::Struct(_))
        {
            candidate_found = true;
            break;
        }
    }
    if !candidate_found {
        return None;
    }
    let reference = Index {
        product: official,
        cancel,
    };
    let candidate = Index { product, cancel };
    let methods = candidate.methods()?;
    let mut admitted = HashMap::new();
    for (identity, (official_open, official_pull)) in reference.roots()? {
        cancel.check().ok()?;
        let next = &official.function(official_pull)?.identity;
        if let Some(&open) = methods.get(&identity)
            && let Some(&pull) = methods.get(next)
            && same_chain(
                &reference,
                &candidate,
                [(official_open, open), (official_pull, pull)],
                cancel,
            )
            .is_some()
        {
            admitted.insert(open, pull);
        }
    }
    Some(admitted)
}

struct Index<'a> {
    product: &'a VerifiedCompactProgram,
    cancel: &'a CancellationToken,
}

impl Index<'_> {
    // The bundled client calls iter and then next on its actual result.
    // Both roots are direct, and the two range kinds can share a pull.
    fn roots(&self) -> Option<HashMap<ConcreteFunctionIdentity, (FunctionRef, FunctionRef)>> {
        let main = self.product.program().entry?;
        let mut roots = HashMap::new();
        let mut code = self.product.instructions(main)?.iter();
        while let Some(op) = code.next() {
            self.cancel.check().ok()?;
            if op.opcode != Opcode::CallDirect {
                continue;
            }
            let Operands::CallDirect {
                target,
                result: ResultSlot::Ref(cursor),
                ..
            } = op.operands
            else {
                return None;
            };
            let open = FunctionRef::new(target as usize);
            let stage = code.next()?;
            let call = code.next()?;
            let Operands::CallDirect {
                target,
                ref_base,
                result: ResultSlot::Ref(_),
                ..
            } = call.operands
            else {
                return None;
            };
            let pull = FunctionRef::new(target as usize);
            let source = self.product.function(open)?;
            let next = self.product.function(pull)?;
            let [range] = source.signature.params.as_slice() else {
                return None;
            };
            let item = integer_item(range)?;
            let TyKind::Struct(result) = source.signature.result.kind() else {
                return None;
            };
            if stage.opcode != Opcode::MoveToOutRef
                || !matches!(stage.operands, Operands::Ab { a, b } if a == ref_base && b == cursor)
                || call.opcode != Opcode::CallDirect
                || result.single_argument() != Some(item)
                || next.signature.params.as_slice() != slice::from_ref(&source.signature.result)
                || next.signature.result != option(item.clone())
                || roots
                    .insert(source.identity.clone(), (open, pull))
                    .is_some()
            {
                return None;
            }
        }
        Some(roots)
    }

    // Resolve both executed roots in a single pass over the candidate.
    // A normalized identity must designate exactly one executable slot.
    fn methods(&self) -> Option<HashMap<ConcreteFunctionIdentity, FunctionRef>> {
        let owner = bound_declaration();
        let mut methods = HashMap::new();
        for (index, body) in self.product.program().functions.iter().enumerate() {
            self.cancel.check().ok()?;
            if body.identity.module() == owner.module()
                && methods
                    .insert(body.identity.clone(), FunctionRef::new(index))
                    .is_some()
            {
                return None;
            }
        }
        Some(methods)
    }

    fn dependency(&self, id: FunctionRef, op: &DecodedInstruction) -> Option<Dependency<'_>> {
        Some(match op.operands {
            Operands::CallDirect { target, .. }
                if matches!(op.opcode, Opcode::CallDirect | Opcode::CallHelper) =>
            {
                Dependency::Call(FunctionRef::new(target as usize))
            }
            // I6 ties the local to the exact application. Normalized code fixes
            // its identity and selector, not the definition (including the
            // ordered fields read by iter and end_bound).
            Operands::Construct { dst: slot, .. }
            | Operands::StructFieldWrite { receiver: slot, .. }
            | Operands::AggregateRead { receiver: slot, .. } => {
                let ty = self
                    .product
                    .function(id)?
                    .refs
                    .get(slot as usize)?
                    .semantic_type();
                Dependency::Layout(self.product.layout_definition(ty)?)
            }
            _ if matches!(
                op.opcode,
                Opcode::LoadConst
                    | Opcode::LoadConstWide
                    | Opcode::LoadImmI
                    | Opcode::MoveRef
                    | Opcode::MoveScalar
                    | Opcode::MoveToOutRef
                    | Opcode::MoveToOutScalar
                    | Opcode::ReturnRef
                    | Opcode::ReturnScalar
                    | Opcode::Trap
                    | Opcode::MakeTuple
                    | Opcode::GetTupleFieldScalar
                    | Opcode::EqI32
                    | Opcode::LtI32
                    | Opcode::LtI64
                    | Opcode::AddI32
                    | Opcode::AddI64
                    | Opcode::AddI32Imm
                    | Opcode::AddI64Imm
                    | Opcode::NumericBinary
                    | Opcode::NumericBinaryImm
                    | Opcode::Jump
                    | Opcode::JumpLong
                    | Opcode::JumpIfTrue
                    | Opcode::JumpIfFalse
                    | Opcode::JumpIfTrueLong
                    | Opcode::JumpIfFalseLong
                    | Opcode::JumpIfLtI32
                    | Opcode::JumpIfEqI32
                    | Opcode::Switch
            ) =>
            {
                Dependency::Local
            }
            _ => return None,
        })
    }
}

#[derive(PartialEq)]
enum Dependency<'a> {
    Local,
    Layout(&'a Layout),
    Call(FunctionRef),
}

fn same_chain(
    reference: &Index<'_>,
    candidate: &Index<'_>,
    roots: [(FunctionRef, FunctionRef); 2],
    cancel: &CancellationToken,
) -> Option<()> {
    let mut pending = roots.to_vec();
    let mut seen = HashMap::new();
    while let Some((left, right)) = pending.pop() {
        reference.cancel.check().ok()?;
        // One candidate per official body. Only matching streams can enqueue
        // edges, so neither cycles nor extra candidate calls grow the proof.
        if let Some(previous) = seen.insert(left, right) {
            if previous != right {
                return None;
            }
            continue;
        }
        if reference.product.function(left)?.identity != candidate.product.function(right)?.identity
            || code::body(reference.product, left, cancel).ok()?
                != code::body(candidate.product, right, cancel).ok()?
        {
            return None;
        }
        let expected = reference.product.instructions(left)?;
        let actual = candidate.product.instructions(right)?;
        if expected.len() != actual.len() {
            return None;
        }
        for (a, b) in expected.iter().zip(actual) {
            reference.cancel.check().ok()?;
            match (
                reference.dependency(left, a)?,
                candidate.dependency(right, b)?,
            ) {
                (Dependency::Call(x), Dependency::Call(y)) => pending.push((x, y)),
                (a, b) if a == b => {}
                _ => return None,
            }
        }
    }
    Some(())
}
