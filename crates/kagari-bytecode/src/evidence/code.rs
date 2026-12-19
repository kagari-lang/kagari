//! Normalize selected code for fixed provider matching. Resolve operand
//! tables and replace relative word offsets with instruction ordinals.
use super::{Cell, Dispatch, Import};
use crate::{
    program::{
        CompactFunction, CompactModule, SwitchCase, SwitchTable, TypedConstant,
        contract::{BodyRole, Call, HostField},
    },
    verify::VerifiedCompactProgram,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
    updates::UpdateError,
};
use kagari_types::{callable::Signature, ty::Ty, visibility::Visibility};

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

/// Capture a selected body with resolved operand identities. The provider
/// owns traversal of the exact dependencies it requires.
pub fn body(
    product: &VerifiedCompactProgram,
    id: FunctionRef,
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
        scope.normalize(op, &mut args, &mut snapshot.references, cancel)?;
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
