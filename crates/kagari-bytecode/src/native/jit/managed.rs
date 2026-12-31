//! Resolve the sealed declaring body's operands. A live object supplies
//! the base. Never project or retain a payload address across a transition.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotBank, opaque_storage_reference},
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{
        CallArgs, Constructor, ConstructorKind, EnumOp, EnumPayload, FieldLayout, FieldShape,
        JitInstruction, JitSlot, ProductTransfer, TagStorage, Transfer, text::LiteralSource,
    },
    layout::{
        storage::{ArrayStorage, Product},
        transport::ScalarGroup,
    },
};
use kagari_types::ty::{Ty, TyKind};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use super::ProjectionError;
use crate::{
    program::{CompactFunction, ModuleRef},
    verify::{
        VerifiedCompactProgram,
        groups::flat_product,
        layout::{EnumStorage, ModuleLayout, TailPlan},
    },
    word::{AggregateMember, DecodedInstruction, Opcode, Operands},
};

pub(super) struct Layouts<'a> {
    pub(super) has_literals: bool,
    module: &'a ModuleLayout,
    program: &'a VerifiedCompactProgram,
    structures: &'a [Ty],
    function: &'a CompactFunction,
    tuples: HashMap<u32, TailPlan>,
}

impl<'a> Layouts<'a> {
    pub(super) fn struct_field(&self, index: u32, field: u32, ordinal: u16) -> FieldLayout {
        let tail = &self.module.structures[index as usize];
        let mutable = self.field_mutable(index, field);
        FieldLayout {
            refs: tail.counts[0].try_into().expect("verified struct extent"),
            scalars: tail.counts[1].try_into().expect("verified struct extent"),
            ordinal,
            shape: FieldShape::Struct { mutable },
        }
    }

    fn field_mutable(&self, index: u32, field: u32) -> bool {
        let ty = &self.structures[index as usize];
        self.program
            .layout_definition(ty)
            .and_then(|layout| layout.structure())
            .expect("verified struct operand")
            .fields[field as usize]
            .mutable
    }

    fn array_element(&self, receiver: u32) -> &Ty {
        self.function.refs[receiver as usize]
            .array_element()
            .expect("verified array")
    }

    fn array_storage(&self, receiver: u32) -> ArrayStorage {
        self.program
            .storage_layouts()
            .array(self.array_element(receiver))
    }

    pub(super) fn array_repeat(
        &self,
        pc: usize,
        dst: u32,
        value: JitSlot,
        count: u32,
    ) -> JitInstruction {
        let element = self.array_element(dst);
        JitInstruction::ArrayRepeat {
            pc,
            dst,
            storage: self.program.storage_layouts().array(element),
            requires_host_check: matches!(value, JitSlot::Root(_))
                && !opaque_storage_reference(element),
            value,
            count,
        }
    }

    pub(super) fn new(
        program: &'a VerifiedCompactProgram,
        owner: ModuleRef,
        function: &'a CompactFunction,
    ) -> Self {
        Self {
            has_literals: false,
            module: program.layout(owner),
            program,
            structures: &program.program().modules[owner.index()].structures,
            function,
            tuples: HashMap::new(),
        }
    }

    /// Consume the exact types verified for this window before
    /// relocation replaces the layout with an offset or a pair of counts.
    pub(super) fn constructor(
        &self,
        op: DecodedInstruction,
        args: CallArgs,
        physical: bool,
    ) -> Option<JitInstruction> {
        let (dst, kind, requires_host_check) = match (op.opcode, op.operands) {
            (Opcode::MakeStruct, Operands::Construct { dst, layout, .. }) => {
                let tail = &self.module.structures[layout as usize];
                if !physical && tail.storage.is_some() {
                    (dst, ConstructorKind::MappedStruct, true)
                } else {
                    (dst, ConstructorKind::Struct, !tail.opaque_inputs)
                }
            }
            (
                Opcode::MakeEnum,
                Operands::Construct {
                    dst,
                    layout,
                    variant: Some(tag),
                    ..
                },
            ) => {
                let plan = &self.module.enums[layout as usize];
                let variant = &plan.variants[tag as usize];
                let tag = tag as u16;
                let payload = match plan.storage.variant(tag, variant.counts) {
                    EnumStorage::Direct(_) => Some(EnumPayload::Root(args)),
                    EnumStorage::Nested { child, .. } => Some(EnumPayload::Nested { args, child }),
                    EnumStorage::Scalar if args.scalars.count == 0 => Some(EnumPayload::Empty),
                    EnumStorage::Scalar => Some(EnumPayload::Scalar(args.scalars)),
                    EnumStorage::Boxed => None,
                };
                if let Some(payload) = payload {
                    return Some(JitInstruction::Enum {
                        pc: op.start_pc,
                        dst,
                        operation: EnumOp::Construct { tag, payload },
                    });
                }
                (dst, ConstructorKind::Variant(tag), !variant.opaque_inputs)
            }
            (Opcode::MakeArrayRef, Operands::MakeArray { dst, .. }) => (
                dst,
                ConstructorKind::RefArray,
                !opaque_storage_reference(self.array_element(dst)),
            ),
            (Opcode::MakeClosure, Operands::MakeClosure { dst, target, .. }) => {
                let id = FunctionRef::new(target as usize);
                // Only this generated body owns a verified capture prefix.
                // Named function values still need ordinary Runtime selection.
                match self.program.closure_entry(id) {
                    Some(entry) => (
                        dst,
                        ConstructorKind::Closure(id),
                        !entry.definitely_host_free(),
                    ),
                    None => (dst, ConstructorKind::Named, true),
                }
            }
            // Keep the entire window. Runtime retrieves the exact target at this PC.
            (Opcode::MakeFuture, Operands::MakeFuture { dst, .. }) => {
                (dst, ConstructorKind::Future, true)
            }
            // Runtime owns the full construction, including storage checks.
            (Opcode::MakeArrayScalar, Operands::MakeArray { dst, .. }) => {
                (dst, ConstructorKind::ScalarArray, true)
            }
            (Opcode::MakeTuple, Operands::MakeTuple { dst, .. }) => {
                // Tuples keep the individual loans of their elements.
                // Like VM construction, they impose no storage check.
                (dst, ConstructorKind::Tuple, false)
            }
            _ => return None,
        };
        Some(JitInstruction::Construct(Constructor {
            pc: op.start_pc as u32,
            dst,
            kind,
            requires_host_check,
            args,
        }))
    }

    fn product(&self, receiver: u32) -> Option<&Arc<Product>> {
        let element = self.function.refs[receiver as usize].array_element()?;
        flat_product(self.program, element)
    }

    /// The verifier matched the element layout and retired just its root.
    pub(super) fn group_array(
        &self,
        op: DecodedInstruction,
        words: ScalarGroup<u32>,
    ) -> JitInstruction {
        let Operands::Abc { a, b, c } = op.operands else {
            unreachable!("verified array lanes")
        };
        if op.opcode == Opcode::ArrayRepeatRef {
            return self.array_repeat(op.start_pc, a, JitSlot::Group(words, None), c);
        }
        let storage = self.array_storage(a);
        if storage.physical() == ArrayKind::Product {
            let ids = words.as_slice().into();
            return JitInstruction::ProductArray {
                pc: op.start_pc,
                receiver: a,
                index: b,
                layout: self.product(a).expect("verified scalar product").clone(),
                transfer: match op.opcode {
                    Opcode::ArrayGetRef => ProductTransfer::Read(ids),
                    Opcode::ArraySetRef => ProductTransfer::Write(ids),
                    _ => unreachable!("verified product transfer"),
                },
            };
        }
        JitInstruction::Array {
            pc: op.start_pc,
            receiver: a,
            index: b,
            storage,
            transfer: match op.opcode {
                Opcode::ArrayGetRef => Transfer::ReadGroup(words),
                Opcode::ArraySetRef => Transfer::WriteGroup(words),
                _ => unreachable!("verified wide transfer"),
            },
        }
    }

    pub(super) fn project(
        &mut self,
        op: DecodedInstruction,
        cancel: &CancellationToken,
    ) -> Result<Option<JitInstruction>, ProjectionError> {
        // An ungrouped scalar product still has an exact storage recipe.
        // Keep its managed semantics until the SSA use chain proves privacy.
        if matches!(op.opcode, Opcode::ArrayGetRef | Opcode::ArraySetRef)
            && let Operands::Abc { a, b, c } = op.operands
            && let Some(layout) = self.product(a)
        {
            return Ok(Some(JitInstruction::ProductArray {
                pc: op.start_pc,
                receiver: a,
                index: b,
                layout: layout.clone(),
                transfer: if op.opcode == Opcode::ArrayGetRef {
                    ProductTransfer::ReadRoot(c)
                } else {
                    ProductTransfer::WriteRoot(c)
                },
            }));
        }
        let source = match (op.opcode, op.operands) {
            (Opcode::SetStructFieldRef, Operands::StructFieldWrite { src, .. })
            | (Opcode::ArraySetRef, Operands::Abc { c: src, .. }) => Some(src),
            _ => None,
        };
        if let Some(src) = source
            && !opaque_storage_reference(self.function.refs[src as usize].semantic_type())
        {
            return Ok(None);
        }
        let pc = op.start_pc;
        Ok(match (op.opcode, op.operands) {
            (
                opcode @ (Opcode::StringEq
                | Opcode::StringNotEq
                | Opcode::IdentityEq
                | Opcode::IdentityNotEq),
                Operands::Abc {
                    a: dst,
                    b: left,
                    c: right,
                },
            ) => Some(JitInstruction::Equal {
                pc,
                dst,
                left,
                right,
                text: matches!(opcode, Opcode::StringEq | Opcode::StringNotEq),
                invert: matches!(opcode, Opcode::StringNotEq | Opcode::IdentityNotEq),
            }),
            // Ref writes must run check_parkable, including transitive edges.
            (
                opcode @ (Opcode::ReadCellScalar | Opcode::WriteCellScalar | Opcode::ReadCellRef),
                Operands::Ab {
                    a: receiver,
                    b: slot,
                },
            ) => {
                let reference = opcode == Opcode::ReadCellRef;
                let layout = FieldLayout {
                    refs: u16::from(reference),
                    scalars: u16::from(!reference),
                    ordinal: 0,
                    shape: FieldShape::Cell,
                };
                let transfer = match opcode {
                    Opcode::WriteCellScalar => Transfer::WriteScalar(slot),
                    Opcode::ReadCellRef => Transfer::ReadRoot(slot),
                    _ => Transfer::ReadScalar(slot),
                };
                Some(JitInstruction::Field {
                    pc,
                    receiver,
                    layout,
                    transfer,
                })
            }
            (Opcode::LoadString | Opcode::LoadStringWide, Operands::Index { reg: dst, index }) => {
                self.has_literals = true;
                Some(JitInstruction::Literal {
                    pc,
                    dst,
                    source: LiteralSource::Table(index),
                })
            }
            (
                Opcode::GetEnumPayloadScalar
                | Opcode::GetEnumPayloadRef
                | Opcode::EnumTag
                | Opcode::TestEnumVariant,
                Operands::AggregateRead {
                    receiver,
                    dst,
                    layout,
                    member,
                },
            ) => {
                let plan = &self.module.enums[layout as usize];
                // Offline code has no installed storage. The original effect
                // consumes the linked layout. JIT preparation can specialize
                // it once the same decision has been made for the VM.
                if plan.depends_on_storage() {
                    return Ok(None);
                }
                let operation = match member {
                    AggregateMember::Field(_) => return Ok(None),
                    AggregateMember::Payload { variant, field } => {
                        let tag = variant as u16;
                        match plan.storage {
                            EnumStorage::Scalar => EnumOp::Scalar { receiver, tag },
                            EnumStorage::Direct(_) => EnumOp::Direct { receiver },
                            EnumStorage::Nested { child, .. } => EnumOp::Nested {
                                receiver,
                                tag,
                                child,
                            },
                            EnumStorage::Boxed => {
                                return Ok(access(
                                    op,
                                    receiver,
                                    &plan.variants[variant as usize],
                                    field,
                                    dst,
                                    FieldShape::Variant(tag),
                                ));
                            }
                        }
                    }
                    AggregateMember::Variant(_) | AggregateMember::Tag => {
                        let storage = match plan.storage {
                            EnumStorage::Scalar | EnumStorage::Nested { .. } => {
                                TagStorage::Immediate
                            }
                            EnumStorage::Direct(tag) => TagStorage::Direct(u16::from(tag)),
                            EnumStorage::Boxed => TagStorage::Header,
                        };
                        let expected = if let AggregateMember::Variant(tag) = member {
                            Some(tag as u16)
                        } else {
                            None
                        };
                        EnumOp::Tag {
                            receiver,
                            storage,
                            expected,
                        }
                    }
                };
                Some(JitInstruction::Enum { pc, dst, operation })
            }
            (
                opcode @ (Opcode::ArrayGetRef
                | Opcode::ArrayGetScalar
                | Opcode::ArraySetScalar
                | Opcode::ArraySetRef),
                Operands::Abc {
                    a: receiver,
                    b: index,
                    c: local,
                },
            ) => {
                let storage = self.array_storage(receiver);
                if storage.logical() == ArrayKind::Never
                    || matches!(storage.physical(), ArrayKind::Wide | ArrayKind::Product)
                {
                    return Ok(None);
                }
                let transfer = match opcode {
                    Opcode::ArraySetRef => Transfer::WriteRoot(local),
                    Opcode::ArrayGetRef => Transfer::ReadRoot(local),
                    Opcode::ArrayGetScalar => Transfer::ReadScalar(local),
                    _ => Transfer::WriteScalar(local),
                };
                Some(JitInstruction::Array {
                    pc,
                    receiver,
                    index,
                    storage,
                    transfer,
                })
            }
            (
                Opcode::GetStructFieldScalar | Opcode::GetStructFieldRef,
                Operands::AggregateRead {
                    receiver,
                    dst: local,
                    layout,
                    member: AggregateMember::Field(field),
                },
            )
            | (
                Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef,
                Operands::StructFieldWrite {
                    receiver,
                    src: local,
                    layout,
                    field,
                },
            ) => {
                let mutable = self.field_mutable(layout, field);
                access(
                    op,
                    receiver,
                    &self.module.structures[layout as usize],
                    field,
                    local,
                    FieldShape::Struct { mutable },
                )
            }
            (
                Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef,
                Operands::TupleField {
                    receiver,
                    dst,
                    field,
                },
            ) => {
                let tail = match self.tuples.entry(receiver) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let TyKind::Tuple(fields) =
                            self.function.refs[receiver as usize].semantic_type().kind()
                        else {
                            return Ok(None);
                        };
                        entry.insert(
                            TailPlan::new(fields.iter(), cancel)
                                .map_err(|_| ProjectionError::Cancelled)?,
                        )
                    }
                };
                access(op, receiver, tail, field, dst, FieldShape::Tuple)
            }
            _ => None,
        })
    }
}

fn access(
    op: DecodedInstruction,
    receiver: u32,
    tail: &TailPlan,
    field: u32,
    local: u32,
    shape: FieldShape,
) -> Option<JitInstruction> {
    let pc = op.start_pc;
    let write = matches!(
        op.opcode,
        Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef
    );
    let (bank, ordinal) = tail.field(field)?;
    let transfer = match (bank, write) {
        (SlotBank::Ref, true) => Transfer::WriteRoot(local),
        (SlotBank::Ref, false) => Transfer::ReadRoot(local),
        (SlotBank::Scalar, false) => Transfer::ReadScalar(local),
        (SlotBank::Scalar, true) => Transfer::WriteScalar(local),
    };
    let layout = FieldLayout {
        refs: tail.counts[0].try_into().ok()?,
        scalars: tail.counts[1].try_into().ok()?,
        ordinal: ordinal.try_into().ok()?,
        shape,
    };
    Some(JitInstruction::Field {
        pc,
        receiver,
        layout,
        transfer,
    })
}
