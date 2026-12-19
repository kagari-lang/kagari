//! B2/B3 comparison of final code. Resolve operand tables, erase instruction
//! width and replace relative word offsets with instruction ordinals. A
//! lexical edge is local to this image, ordinary calls stop at the stable key.
use super::{Cell, Dispatch, Import};
use crate::{
    program::{
        CompactFunction, CompactModule, ConstantOperand, SwitchCase, SwitchTable, TypedConstant,
        contract::{BodyRole, Call, HostField},
    },
    verify::VerifiedCompactProgram,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands},
};
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
    updates::UpdateError,
};
use kagari_types::{callable::Signature, ty::Ty, visibility::Visibility};
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    ptr,
    sync::Arc,
};

use kagari_base::cancellation::CancellationToken;
#[derive(Debug, PartialEq, Eq)]
pub struct Body {
    signature: Signature,
    access: Visibility,
    role: BodyRole,
    refs: Vec<SlotType>,
    scalars: Vec<SlotType>,
    instructions: Vec<(Opcode, Operands)>,
    references: Vec<Reference>,
}

#[derive(Debug, PartialEq, Eq)]
enum Reference {
    Literal(TypedConstant),
    Switch(SwitchTable),
    Cell(Cell),
    Function(ConcreteFunctionIdentity),
    Import(Import),
    Dispatch(Dispatch),
    Call(Call),
    Host(HostField),
    Layout(Ty),
}

/// Reuses exact literal comparisons across two immutable publications.
#[derive(Default)]
pub struct Comparison<'a> {
    strings: HashSet<LiteralPair<'a>>,
}

struct LiteralPair<'a>(&'a Arc<str>, &'a Arc<str>);

impl PartialEq for LiteralPair<'_> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(self.0, other.0) && Arc::ptr_eq(self.1, other.1)
    }
}

impl Eq for LiteralPair<'_> {}

impl Hash for LiteralPair<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        ptr::hash(self.0.as_ptr(), state);
        ptr::hash(self.1.as_ptr(), state);
    }
}

impl<'a> Comparison<'a> {
    /// Compare exact constant values independently of local pool indices.
    pub fn literal(
        &mut self,
        left: &'a TypedConstant,
        right: &'a TypedConstant,
        cancel: &CancellationToken,
    ) -> Result<bool, UpdateError> {
        if left.ty != right.ty {
            return Ok(false);
        }
        let (ConstantOperand::Str(left), ConstantOperand::Str(right)) = (&left.value, &right.value)
        else {
            return Ok(left == right);
        };
        self.string(left, right, cancel)
    }

    fn string(
        &mut self,
        left: &'a Arc<str>,
        right: &'a Arc<str>,
        cancel: &CancellationToken,
    ) -> Result<bool, UpdateError> {
        let pair = LiteralPair(left, right);
        if Arc::ptr_eq(left, right) || self.strings.contains(&pair) {
            return Ok(true);
        }
        if left.len() != right.len() {
            return Ok(false);
        }
        for (a, b) in left
            .as_bytes()
            .chunks(4096)
            .zip(right.as_bytes().chunks(4096))
        {
            cancel.check()?;
            if a != b {
                return Ok(false);
            }
        }
        self.strings
            .try_reserve(1)
            .map_err(|_| UpdateError::LimitExceeded)?;
        self.strings.insert(pair);
        Ok(true)
    }

    /// Compare a normalized body and its exact operand contracts.
    pub fn body(
        &mut self,
        left: &'a Body,
        right: &'a Body,
        cancel: &CancellationToken,
    ) -> Result<bool, UpdateError> {
        if left.signature != right.signature
            || left.access != right.access
            || left.role != right.role
            || left.refs != right.refs
            || left.scalars != right.scalars
            || left.instructions.len() != right.instructions.len()
            || left.references.len() != right.references.len()
        {
            return Ok(false);
        }
        for (a, b) in left
            .instructions
            .chunks(1024)
            .zip(right.instructions.chunks(1024))
        {
            cancel.check()?;
            if a != b {
                return Ok(false);
            }
        }
        for (a, b) in left.references.iter().zip(&right.references) {
            cancel.check()?;
            let same = match (a, b) {
                (Reference::Literal(a), Reference::Literal(b)) => self.literal(a, b, cancel)?,
                (Reference::Host(a), Reference::Host(b)) => {
                    a.owner == b.owner
                        && a.ty == b.ty
                        && a.read == b.read
                        && a.write == b.write
                        && self.string(&a.binding, &b.binding, cancel)?
                }
                _ => a == b,
            };
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Compare a selected body, including the identities of referenced bodies.
/// The caller chooses whether to follow ordinary calls (for fixed code).
pub fn body(
    product: &VerifiedCompactProgram,
    id: FunctionRef,
    cancel: &CancellationToken,
) -> Result<Body, UpdateError> {
    let mut children = Vec::new();
    resolve(product, id, &mut children, cancel)
}

/// Capture each selected local body once, including cycles and fan-in.
pub fn lexical(
    product: &VerifiedCompactProgram,
    mut pending: Vec<FunctionRef>,
    cancel: &CancellationToken,
) -> Result<HashMap<ConcreteFunctionIdentity, Body>, UpdateError> {
    let mut seen = HashSet::new();
    let mut records = HashMap::new();
    while let Some(id) = pending.pop() {
        cancel.check()?;
        if !seen.insert(id) {
            continue;
        }
        let body = resolve(product, id, &mut pending, cancel)?;
        let key = &product
            .function(id)
            .ok_or(UpdateError::InvalidEvidence)?
            .identity;
        records.insert(key.clone(), body);
    }
    Ok(records)
}

fn resolve(
    product: &VerifiedCompactProgram,
    id: FunctionRef,
    children: &mut Vec<FunctionRef>,
    cancel: &CancellationToken,
) -> Result<Body, UpdateError> {
    let owner = product
        .owner_module(id)
        .ok_or(UpdateError::InvalidEvidence)?;
    let body = product.function(id).ok_or(UpdateError::InvalidEvidence)?;
    let code = product
        .instructions(id)
        .ok_or(UpdateError::InvalidEvidence)?;
    let mut snapshot = Body {
        signature: body.signature.clone(),
        access: body.access,
        role: body.role,
        refs: body.refs.clone(),
        scalars: body.scalars.clone(),
        instructions: Vec::with_capacity(code.len()),
        references: Vec::new(),
    };
    let scope = Scope {
        body,
        code,
        module: &product.program().modules[owner.index()],
        product,
        id,
    };
    for &op in code {
        cancel.check()?;
        let mut args = op.operands;
        scope.normalize(op, &mut args, &mut snapshot.references, children, cancel)?;
        snapshot.instructions.push((canonical(op.opcode), args));
    }
    Ok(snapshot)
}

struct Scope<'a> {
    body: &'a CompactFunction,
    code: &'a [DecodedInstruction],
    module: &'a CompactModule,
    product: &'a VerifiedCompactProgram,
    id: FunctionRef,
}

impl Scope<'_> {
    fn layout(&self, index: u32, structure: bool) -> Result<Reference, UpdateError> {
        let operands = if structure {
            &self.module.structures
        } else {
            &self.module.enumerations
        };
        Ok(Reference::Layout(
            operands
                .get(index as usize)
                .ok_or(UpdateError::InvalidEvidence)?
                .clone(),
        ))
    }

    fn import(&self, index: u32) -> Result<Reference, UpdateError> {
        let native = self
            .module
            .native_imports
            .get(index as usize)
            .ok_or(UpdateError::InvalidEvidence)?;
        Ok(Reference::Import(Import {
            importer: self.module.identity.clone(),
            instance: native.instance.clone(),
        }))
    }

    fn normalize(
        &self,
        op: DecodedInstruction,
        args: &mut Operands,
        refs: &mut Vec<Reference>,
        children: &mut Vec<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        let ordinal = |offset: i64| {
            let pc = (op.start_pc as i64 + offset) as usize;
            self.code
                .binary_search_by_key(&pc, |ins| ins.start_pc)
                .map(|target| target as i32)
                .map_err(|_| UpdateError::InvalidEvidence)
        };
        match args {
            Operands::Jump { offset }
            | Operands::Branch { offset, .. }
            | Operands::CompareBranch { offset, .. }
            | Operands::CompareBranchImm { offset, .. }
            | Operands::ForLoop { offset, .. } => {
                *offset = i64::from(ordinal(*offset)?);
            }
            Operands::Index { index, .. } => {
                let i = *index as usize;
                refs.push(match op.opcode {
                    Opcode::Switch => {
                        let table = self
                            .body
                            .switches
                            .get(i)
                            .ok_or(UpdateError::InvalidEvidence)?;
                        let mut cases = Vec::with_capacity(table.cases.len());
                        for case in &table.cases {
                            cancel.check()?;
                            cases.push(SwitchCase {
                                choice: case.choice.clone(),
                                offset: ordinal(i64::from(case.offset))?,
                            });
                        }
                        Reference::Switch(SwitchTable {
                            cases,
                            default: ordinal(i64::from(table.default))?,
                        })
                    }
                    Opcode::LoadConst
                    | Opcode::LoadConstWide
                    | Opcode::LoadString
                    | Opcode::LoadStringWide => Reference::Literal(
                        self.module
                            .constants
                            .get(i)
                            .ok_or(UpdateError::InvalidEvidence)?
                            .clone(),
                    ),
                    Opcode::LoadStaticRef
                    | Opcode::LoadStaticScalar
                    | Opcode::StoreStaticRef
                    | Opcode::StoreStaticScalar => Reference::Cell(
                        self.module
                            .statics
                            .get(i)
                            .ok_or(UpdateError::InvalidEvidence)?
                            .into(),
                    ),
                    _ => return Err(UpdateError::InvalidEvidence),
                });
                *index = 0;
            }
            Operands::CallDirect { target, .. }
            | Operands::MakeClosure { target, .. }
            | Operands::MakeFuture { target, .. } => {
                let id = FunctionRef::new(*target as usize);
                let callee = self
                    .product
                    .function(id)
                    .ok_or(UpdateError::InvalidEvidence)?;
                if matches!(
                    callee.role,
                    BodyRole::Captured | BodyRole::Resume | BodyRole::Helper
                ) {
                    children.push(id);
                }
                refs.push(Reference::Function(callee.identity.clone()));
                *target = 0;
            }
            Operands::CallNative { import, .. } => {
                refs.push(self.import(*import)?);
                *import = 0;
            }
            Operands::RangeBound { import, layout, .. } => {
                refs.push(self.import(*import)?);
                refs.push(self.layout(*layout, false)?);
                *import = 0;
                *layout = 0;
            }
            Operands::MakeInterface { table, .. } => {
                let item = self
                    .product
                    .interface_vtable(self.id, *table)
                    .ok_or(UpdateError::InvalidEvidence)?;
                refs.push(Reference::Dispatch(item.into()));
                *table = 0;
            }
            Operands::CallInterface { contract, .. } => {
                let call = self
                    .body
                    .interface_calls
                    .get(*contract as usize)
                    .ok_or(UpdateError::InvalidEvidence)?;
                refs.push(Reference::Call(call.clone()));
                *contract = 0;
            }
            Operands::Field { field, .. } => {
                let binding = self
                    .module
                    .host_fields
                    .get(*field as usize)
                    .ok_or(UpdateError::InvalidEvidence)?;
                refs.push(Reference::Host(binding.clone()));
                *field = 0;
            }
            Operands::Construct {
                layout, variant, ..
            } => {
                refs.push(self.layout(*layout, variant.is_none())?);
                *layout = 0;
            }
            Operands::StructFieldWrite { layout, .. }
            | Operands::AggregateRead {
                layout,
                member: AggregateMember::Field(_),
                ..
            } => {
                refs.push(self.layout(*layout, true)?);
                *layout = 0;
            }
            Operands::AggregateRead { layout, .. } => {
                refs.push(self.layout(*layout, false)?);
                *layout = 0;
            }
            Operands::None
            | Operands::A { .. }
            | Operands::Ab { .. }
            | Operands::Abc { .. }
            | Operands::Imm { .. }
            | Operands::AluImm { .. }
            | Operands::NumericImm { .. }
            | Operands::Numeric { .. }
            | Operands::CallClosure { .. }
            | Operands::Await { .. }
            | Operands::MakeArray { .. }
            | Operands::StrConcatN { .. }
            | Operands::MakeRange { .. }
            | Operands::MakeTuple { .. }
            | Operands::TupleField { .. } => {}
        }
        Ok(())
    }
}

fn canonical(opcode: Opcode) -> Opcode {
    match opcode {
        Opcode::LoadConstWide => Opcode::LoadConst,
        Opcode::LoadStringWide => Opcode::LoadString,
        Opcode::JumpLong => Opcode::Jump,
        Opcode::JumpBackLong => Opcode::JumpBack,
        Opcode::JumpIfTrueLong => Opcode::JumpIfTrue,
        Opcode::JumpIfFalseLong => Opcode::JumpIfFalse,
        op => op,
    }
}
