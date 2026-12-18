//! Compare the executed integer range protocol with the installed Core witness.
//! All IDs returned here belong to the candidate product only.

use std::{collections::HashMap, slice};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    verify::VerifiedCompactProgram,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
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
    language::{
        Protocol,
        binding::{bound_declaration, option},
    },
    ty::TyKind,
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
) -> Option<HashMap<FunctionRef, FunctionRef>> {
    let bound = bound_declaration();
    let mut candidate_found = false;
    for body in &product.program().functions {
        cancel.check().ok()?;
        if body.identity.module() == bound.module()
            && matches!(body.signature.params.as_slice(), [ty] if matches!(ty.kind(), TyKind::Range(..)))
            && matches!(body.signature.result.kind(), TyKind::Struct(_))
        {
            candidate_found = true;
            break;
        }
    }
    if !candidate_found {
        return None;
    }
    for role in [Protocol::Iterable, Protocol::Iterator] {
        if contract(product, role, cancel)? != contract(official, role, cancel)? {
            return None;
        }
    }
    let mut correspondence = DeclarationCorrespondence::new();
    let reference = Index::new(official, &mut correspondence, cancel)?;
    let candidate = Index::new(product, &mut correspondence, cancel)?;
    let methods = candidate.methods()?;
    let mut admitted = HashMap::new();
    for (identity, (official_open, official_pull)) in reference.roots()? {
        cancel.check().ok()?;
        let next = &official.function(official_pull)?.identity;
        if let Some(&open) = methods.get(&identity)
            && let Some(&pull) = methods.get(&reference.normalize(next)?)
            && same_chain(
                &reference,
                &candidate,
                [(official_open, open), (official_pull, pull)],
            )
            .is_some()
        {
            admitted.insert(open, pull);
        }
    }
    Some(admitted)
}

fn contract<'a>(
    product: &'a VerifiedCompactProgram,
    role: Protocol,
    cancel: &CancellationToken,
) -> Option<&'a TraitDef> {
    let id = role.definition();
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

    // The bundled client calls iter and then next on its actual result.
    // Both roots are direct, and the two range kinds can share a pull.
    fn roots(&self) -> Option<HashMap<ConcreteFunctionIdentity, (FunctionRef, FunctionRef)>> {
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
        let mut roots = HashMap::new();
        let mut code = self.product.instructions(main?)?.iter();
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
            let TyKind::Range(item, _) = range.kind() else {
                return None;
            };
            if stage.opcode != Opcode::MoveToOutRef
                || !matches!(stage.operands, Operands::Ab { a, b } if a == ref_base && b == cursor)
                || call.opcode != Opcode::CallDirect
                || next.signature.params.as_slice() != slice::from_ref(&source.signature.result)
                || next.signature.result != option((**item).clone())
                || roots
                    .insert(self.normalize(&source.identity)?, (open, pull))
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
            // Only corresponding authored roots can qualify. An inherited
            // default placed in Core may have no local named declaration.
            if body.identity.module() == owner.module()
                && let Some(identity) = self.normalize(&body.identity)
                && methods.insert(identity, FunctionRef::new(index)).is_some()
            {
                return None;
            }
        }
        Some(methods)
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

    fn dependency(&self, id: FunctionRef, op: &DecodedInstruction) -> Option<Dependency<'_>> {
        Some(match op.operands {
            Operands::CallDirect { target, .. }
                if matches!(op.opcode, Opcode::CallDirect | Opcode::CallHelper) =>
            {
                Dependency::Call(FunctionRef::new(target as usize))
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
}

fn same_chain(
    reference: &Index<'_>,
    candidate: &Index<'_>,
    roots: [(FunctionRef, FunctionRef); 2],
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
