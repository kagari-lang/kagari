//! Compare the executed integer range protocol with the installed Core witness.
//! All IDs returned here belong to the candidate product only.

use std::collections::HashMap;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    program::CompactTarget,
    verify::VerifiedCompactProgram,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands},
};
use kagari_exec::{
    declarations::TraitDef,
    exec_types::{
        ConcreteFunctionIdentity,
        named::{
            NamedContract, NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
        trait_contract,
    },
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    updates::{BodyClassification, BodyRecord},
};
use kagari_types::{
    language::{Protocol, binding::bound_declaration},
    ty::{Ty, TyKind},
};

use crate::code::{LinkError, poll};

pub(in crate::code) fn admit(
    product: &VerifiedCompactProgram,
    official: Option<&'static VerifiedCompactProgram>,
    cancel: &CancellationToken,
) -> Result<HashMap<FunctionRef, u32>, LinkError> {
    poll(cancel)?;
    let Some(official) = official else {
        return Ok(HashMap::new());
    };
    // Missing correspondence or a projection limit disables this optimization.
    // Cancellation alone must abort publication.
    let result = compare(product, official, cancel);
    poll(cancel)?;
    Ok(result.unwrap_or_default())
}

fn compare(
    product: &VerifiedCompactProgram,
    official: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Option<HashMap<FunctionRef, u32>> {
    let bound = bound_declaration();
    let mut candidates = Vec::new();
    for (index, body) in product.program().functions.iter().enumerate() {
        cancel.check().ok()?;
        if body.identity.module() == bound.module()
            && matches!(body.signature.params.as_slice(), [ty] if matches!(ty.kind(), TyKind::Range(..)))
            && matches!(body.signature.result.kind(), TyKind::Trait(view)
                if view.declaration == Protocol::Iterator.definition())
        {
            candidates.push(FunctionRef::new(index));
        }
    }
    if candidates.is_empty() || iterator(product, cancel)? != iterator(official, cancel)? {
        return None;
    }
    let mut correspondence = DeclarationCorrespondence::new();
    let reference = Index::new(official, &mut correspondence, cancel)?;
    let candidate = Index::new(product, &mut correspondence, cancel)?;
    let roots = reference.roots()?;
    let mut admitted = HashMap::new();
    for id in candidates {
        cancel.check().ok()?;
        if let Some(identity) = candidate.normalize(&product.function(id)?.identity)
            && let Some(&(root, slot)) = roots.get(&identity)
            && same_chain(&reference, root, &candidate, id, slot).is_some()
        {
            admitted.insert(id, slot);
        }
    }
    Some(admitted)
}

fn iterator<'a>(
    product: &'a VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Option<&'a TraitDef> {
    let id = Protocol::Iterator.definition();
    for module in &product.program().modules {
        cancel.check().ok()?;
        if &module.identity == id.module() {
            return trait_contract(
                &module.identity,
                &module.contract.public_items,
                &module.contract.trait_contracts,
                &id,
            );
        }
    }
    None
}

// Only Core ops supplies executable bodies in this protocol. A call into
// another module would need its own fixed-provider and declaration evidence.
struct Index<'a> {
    product: &'a VerifiedCompactProgram,
    declarations: HashMap<&'a DefinitionId, NamedDeclaration>,
    bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyRecord>,
    cancel: &'a CancellationToken,
}

impl<'a> Index<'a> {
    fn new(
        product: &'a VerifiedCompactProgram,
        correspondence: &mut DeclarationCorrespondence,
        cancel: &'a CancellationToken,
    ) -> Option<Self> {
        let bound = bound_declaration();
        let mut declarations = HashMap::new();
        for module in &product.program().modules {
            cancel.check().ok()?;
            if &module.identity != bound.module() {
                continue;
            }
            let records = &module.contract.named_declarations;
            let headers = records
                .iter()
                .filter(|record| matches!(record.contract, NamedContract::Implementation(_)))
                .cloned();
            let normalized = correspondence.import(records, headers, cancel).ok()?;
            for (raw, mapped) in records.iter().zip(normalized) {
                cancel.check().ok()?;
                declarations.insert(&raw.declaration, mapped);
            }
        }
        // Evidence order is independent of executable slots.
        let mut bodies = HashMap::new();
        for body in &product.program().update_evidence.bodies {
            cancel.check().ok()?;
            if body.requirement.origin.module() == bound.module() {
                bodies.insert(&body.requirement.origin, body);
            }
        }
        Some(Self {
            product,
            declarations,
            bodies,
            cancel,
        })
    }

    fn normalize<T: NormalizeDefinitions>(&self, value: &T) -> Option<T> {
        value
            .normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| {
                    if let Some(record) = self.declarations.get(id) {
                        return Ok(record.declaration.clone());
                    }
                    if id
                        .segments()
                        .iter()
                        .any(|part| part.kind == DefinitionKind::Impl)
                    {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    Ok(id.clone())
                },
                self.cancel,
            ))
            .ok()
    }

    // The bundled synthetic client pairs an actual direct iter call with
    // its next dispatch. Never search the candidate by a method name or slot.
    fn roots(&self) -> Option<HashMap<ConcreteFunctionIdentity, (FunctionRef, u32)>> {
        let program = self.product.program();
        let entry = program.exports.entry.as_ref()?;
        let mut main = None;
        for (index, body) in program.functions.iter().enumerate() {
            self.cancel.check().ok()?;
            if &body.identity.declaration == entry {
                main = Some(FunctionRef::new(index));
                break;
            }
        }
        let main = main?;
        let mut roots = HashMap::new();
        let mut pending = None;
        for op in self.product.instructions(main)? {
            self.cancel.check().ok()?;
            match (op.opcode, op.operands) {
                (Opcode::CallDirect, Operands::CallDirect { target, .. }) if pending.is_none() => {
                    pending = Some(FunctionRef::new(target as usize));
                }
                (Opcode::CallInterface, Operands::CallInterface { contract, .. }) => {
                    let root = pending.take()?;
                    let body = self.product.function(root)?;
                    let call = self.product.interface_call(main, contract)?;
                    if call.interface.declaration != Protocol::Iterator.definition()
                        || body.signature.result != Ty::interface(call.interface.clone())
                        || roots
                            .insert(self.normalize(&body.identity)?, (root, call.method_slot))
                            .is_some()
                    {
                        return None;
                    }
                }
                (Opcode::CallDirect, _) => return None,
                _ => {}
            }
        }
        pending.is_none().then_some(roots)
    }

    fn body(&self, id: FunctionRef) -> Option<(&BodyRecord, Option<&NamedDeclaration>)> {
        let identity = &self.product.function(id)?.identity;
        let body = *self.bodies.get(identity)?;
        let author = match &body.classification {
            BodyClassification::Named(author) => Some(self.declarations.get(author)?),
            BodyClassification::IntrinsicAdapter(_) => None,
            _ => return None,
        };
        Some((body, author))
    }

    fn dependency(
        &self,
        id: FunctionRef,
        op: &DecodedInstruction,
        slot: u32,
    ) -> Option<Dependency<'_>> {
        Some(match op.operands {
            Operands::CallDirect { target, .. }
                if matches!(op.opcode, Opcode::CallDirect | Opcode::CallHelper) =>
            {
                Dependency::Call(FunctionRef::new(target as usize))
            }
            Operands::MakeInterface { table, .. } => {
                let (supplier, _) = self.product.interface_vtable(id, table)?;
                let CompactTarget::Function(next) = *supplier.targets.get(slot as usize)? else {
                    return None;
                };
                Dependency::Next(next)
            }
            Operands::Construct {
                layout,
                variant: None,
                ..
            }
            | Operands::StructFieldWrite { layout, .. }
            | Operands::AggregateRead {
                layout,
                member: AggregateMember::Field(_),
                ..
            } => Dependency::Struct(self.product.struct_layout(id, layout)?),
            // RangeBound is a separately verified protocol primitive. Canonical
            // evidence includes its binding, application and destination type.
            Operands::RangeBound { layout, .. }
            | Operands::Construct { layout, .. }
            | Operands::AggregateRead { layout, .. } => {
                Dependency::Enum(self.product.enum_layout(id, layout)?)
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
    Struct(&'a StructLayout),
    Enum(&'a EnumLayout),
    Call(FunctionRef),
    Next(FunctionRef),
}

fn same_chain(
    reference: &Index<'_>,
    root: FunctionRef,
    candidate: &Index<'_>,
    id: FunctionRef,
    slot: u32,
) -> Option<()> {
    let mut pending = vec![(root, id)];
    let mut seen = HashMap::new();
    let mut found_next = false;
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
        let (a, author) = reference.body(left)?;
        let (b, other) = candidate.body(right)?;
        if author != other
            || a.signature != b.signature
            || a.captures != b.captures
            || a.actual_format != b.actual_format
            || a.actual_instructions.len() != b.actual_instructions.len()
            || reference.normalize(&a.requirement.origin)?
                != candidate.normalize(&b.requirement.origin)?
            || reference.normalize(&a.classification)? != candidate.normalize(&b.classification)?
            || reference.normalize(&a.actual_instructions)?
                != candidate.normalize(&b.actual_instructions)?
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
                reference.dependency(left, a, slot)?,
                candidate.dependency(right, b, slot)?,
            ) {
                (Dependency::Call(x), Dependency::Call(y)) => pending.push((x, y)),
                (Dependency::Next(x), Dependency::Next(y)) => {
                    found_next = true;
                    pending.push((x, y));
                }
                (a, b) if a == b => {}
                _ => return None,
            }
        }
    }
    found_next.then_some(())
}
