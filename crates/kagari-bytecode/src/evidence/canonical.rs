//! Portable instruction identity: local slots and instruction ordinals, never wire indices.

use crate::{
    catalog::{
        callee, check, graph::Graph, helper, interfaces, named_application, ordinary_native,
        range_bound_import, require, result::origin_import, strings::format_member,
    },
    evidence::update_error,
    program::{CompactFunction, CompactModule, SlotBank, SlotType, TypedConstant},
    verify::{ClosureEntry, VerifyError},
    word::{
        AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot,
        formatting::BuiltinFormat, read::Extension,
    },
};
use bincode::{DefaultOptions, Options};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness},
    exec_types::{ClosureKind, GeneratedEntry, InterfaceTableApplication},
    native_import::NativeImport,
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand, NativeWitness, UnknownReason,
        limits::{Budget, MAX_NESTED},
    },
};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty},
};
use std::collections::{HashMap, HashSet};

const FORMAT: u32 = 0x4b424302;
const HEADER: u32 = 0x100;
const REF_VALUE: u32 = 0x101;
const REF_CELL: u32 = 0x102;
const SCALAR_VALUE: u32 = 0x103;
const SCALAR_CELL: u32 = 0x104;
const SWITCH_CASE: u32 = 0x105;

type Operand = CanonicalOperand;

fn record_native(
    module: &CompactModule,
    index: u32,
    import: &NativeImport,
    edges: &mut Edges,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    if edges.natives.insert(index) {
        budget
            .records(1 + import.callables.len())
            .map_err(update_error)?;
        let witness = NativeWitness::new(&module.identity, import.clone());
        edges.calls.push(CallRequirement::Native(Box::new(witness)));
    }
    Ok(())
}

pub(super) struct Context<'a, 'g> {
    graph: &'g Graph<'a>,
    cancel: &'g CancellationToken,
    constructed: HashSet<usize>,
}

impl<'a, 'g> Context<'a, 'g> {
    pub(super) fn new(graph: &'g Graph<'a>, cancel: &'g CancellationToken) -> Self {
        Self {
            graph,
            cancel,
            constructed: HashSet::new(),
        }
    }

    // The compact role requires an exact surviving construction site even without
    // a source manifest. A retained dead site counts, as in MIR's dead-site
    // contract: this records body ownership, not proof of a reachable call.
    pub(super) fn require_constructions(&self, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
        for (index, function) in self.graph.program.functions.iter().enumerate() {
            budget.visit().map_err(update_error)?;
            require(
                !function.is_async || self.constructed.contains(&index),
                "compact Future body has no MakeFuture construction",
            )?;
            if matches!(
                function.identity.generated.as_deref(),
                Some(GeneratedEntry::Closure {
                    kind: ClosureKind::Sync | ClosureKind::AsyncFactory,
                    ..
                })
            ) {
                require(
                    self.constructed.contains(&index),
                    "compact generated closure has no MakeClosure construction",
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn extract(
        &mut self,
        function: &CompactFunction,
        decoded: &[DecodedInstruction],
        classification: BodyClassification,
        entry: Option<&ClosureEntry>,
        preserved_calls: &[CallRequirement],
        budget: &mut Budget<'_>,
    ) -> Result<BodyRecord, VerifyError> {
        let owner = self.graph.owner(function.identity.module())?;
        let module = &self.graph.program.modules[owner];
        let mut starts = HashMap::new();
        let mut next = 0;
        for (ordinal, instruction) in decoded.iter().enumerate() {
            budget.visit().map_err(update_error)?;
            require(
                instruction.start_pc == next
                    && instruction.next_pc > next
                    && instruction.next_pc <= function.words.len(),
                "compact evidence instruction boundary",
            )?;
            starts.insert(
                next,
                u32::try_from(ordinal)
                    .map_err(|_| VerifyError::Limit("compact instruction ordinal"))?,
            );
            next = instruction.next_pc;
        }
        require(
            next > 0 && next == function.words.len(),
            "compact evidence word coverage",
        )?;
        let mut instructions = Vec::new();
        let mut edges = Edges::default();
        emit(
            &mut instructions,
            HEADER,
            vec![
                length(function.refs.len())?,
                length(function.scalars.len())?,
                unsigned(function.max_out_refs),
                unsigned(function.max_out_scalars),
            ],
            budget,
        )?;
        for (slots, value, cell) in [
            (&function.refs, REF_VALUE, REF_CELL),
            (&function.scalars, SCALAR_VALUE, SCALAR_CELL),
        ] {
            for slot in slots {
                let opcode = match slot {
                    SlotType::Value(_) => value,
                    SlotType::Cell(_) => cell,
                };
                emit(
                    &mut instructions,
                    opcode,
                    vec![Operand::Type(slot.semantic_type().clone())],
                    budget,
                )?;
            }
        }
        let mut constructions = HashMap::new();
        for call in preserved_calls {
            budget.visit().map_err(update_error)?;
            if let CallRequirement::Construction(witness) = call
                && let ConstructionSelection::Declared { implementation, .. } = &witness.selection
            {
                constructions
                    .entry(implementation)
                    .or_insert(witness.as_ref());
            }
        }
        let block = Body {
            constructions,
            function,
            module,
            owner,
            starts,
        };
        for instruction in decoded {
            self.instruction(&block, instruction, &mut instructions, &mut edges, budget)?;
        }
        let mut signature = function.signature.clone();
        let mut captures = if let Some(entry) = entry {
            budget
                .records(entry.captures().len())
                .map_err(update_error)?;
            let captures = entry
                .captures()
                .iter()
                .map(|slot| slot.semantic_type().clone())
                .collect::<Vec<_>>();
            // The preserved MIR evidence uses the complete capture-first signature.
            // Compact code exposes only the user signature and derives this prefix.
            signature.params.splice(..0, captures.iter().cloned());
            captures
        } else {
            Vec::new()
        };
        if matches!(classification, BodyClassification::Resume(_)) {
            // A cold Future carries both the lexical prefix and the factory's
            // user arguments. MIR records all of them as captures of the resume.
            budget
                .records(function.signature.params.len())
                .map_err(update_error)?;
            captures.extend(function.signature.params.iter().cloned());
        }
        Ok(BodyRecord {
            requirement: BodyRequirement {
                origin: function.identity.clone(),
                calls: edges.calls,
            },
            classification,
            signature,
            captures,
            initializer_code: None,
            actual_format: FORMAT,
            actual_instructions: instructions,
        })
    }

    fn instruction(
        &mut self,
        body: &Body<'_>,
        instruction: &DecodedInstruction,
        out: &mut Vec<CanonicalInstruction>,
        edges: &mut Edges,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        budget.visit().map_err(update_error)?;
        let mut opcode = instruction.opcode;
        let branch = |offset| body.branch(instruction.start_pc, offset);
        if matches!(
            opcode,
            Opcode::StringPartsJoin
                | Opcode::DisplayString
                | Opcode::FormatBuiltin
                | Opcode::HashValue
                | Opcode::StrConcatN
                | Opcode::HostGetFieldScalar
                | Opcode::HostGetFieldRef
                | Opcode::HostSetFieldScalar
                | Opcode::HostSetFieldRef
        ) && !edges.native_reentry
        {
            // Match MIR's coarse demand. Admission still checks each instruction's
            // own authority, such as the Display declaration or Host field schema.
            budget.records(1).map_err(update_error)?;
            edges.native_reentry = true;
            edges
                .calls
                .push(CallRequirement::Unknown(UnknownReason::NativeReentry));
        }
        let operands =
            match instruction.operands {
                Operands::None => Vec::new(),
                Operands::A { a } => vec![Operand::Local(a)],
                Operands::Ab { a, b } if opcode == Opcode::DisplayString => vec![
                    Operand::Local(a),
                    Operand::Local(b),
                    Operand::Declaration(format_member(self.graph, body.owner, Protocol::Display)?),
                ],
                Operands::Ab { a, b } if opcode == Opcode::UpcastInterface => {
                    let view = |register: u32| {
                        body.function
                            .refs
                            .get(register as usize)
                            .map(|ty| Operand::Type(ty.semantic_type().clone()))
                            .ok_or(VerifyError::InvalidProduct(
                                "compact interface upcast register",
                            ))
                    };
                    vec![Operand::Local(a), Operand::Local(b), view(b)?, view(a)?]
                }
                Operands::Ab { a, b } => vec![Operand::Local(a), Operand::Local(b)],
                Operands::Abc { a, b, c } if opcode == Opcode::FormatBuiltin => {
                    let format = BuiltinFormat::decode(c).ok_or(VerifyError::InvalidProduct(
                        "invalid builtin formatting mode",
                    ))?;
                    vec![
                        Operand::Local(a),
                        Operand::Local(b),
                        Operand::Unsigned(u64::from(c)),
                        Operand::Declaration(format_member(
                            self.graph,
                            body.owner,
                            format.protocol(),
                        )?),
                    ]
                }
                Operands::Abc { a, b, c } if opcode == Opcode::HashValue => {
                    vec![
                        Operand::Local(a),
                        Operand::Local(b),
                        Operand::Unsigned(u64::from(c)),
                    ]
                }
                Operands::Abc { a, b, c } => {
                    vec![Operand::Local(a), Operand::Local(b), Operand::Local(c)]
                }
                Operands::NumericImm { dst, lhs, imm, op } => vec![
                    Operand::Local(dst),
                    Operand::Local(lhs),
                    Operand::Signed(i64::from(imm)),
                    Operand::Unsigned(u64::from(
                        op.extension_bits().expect("decoded numeric descriptor"),
                    )),
                ],
                Operands::Numeric { dst, lhs, rhs, op } => {
                    let mut operands = vec![Operand::Local(dst), Operand::Local(lhs)];
                    operands.extend(rhs.map(Operand::Local));
                    let bits = op.extension_bits().expect("decoded numeric descriptor");
                    operands.push(Operand::Unsigned(u64::from(bits)));
                    operands
                }
                Operands::Imm { dst, imm } => {
                    vec![Operand::Local(dst), Operand::Signed(i64::from(imm))]
                }
                Operands::AluImm { dst, lhs, imm }
                    if matches!(
                        opcode,
                        Opcode::AddI32Imm
                            | Opcode::SubI32Imm
                            | Opcode::MulI32Imm
                            | Opcode::RemI32Imm
                    ) =>
                {
                    vec![
                        Operand::Local(dst),
                        Operand::Local(lhs),
                        Operand::Signed(i64::from(imm)),
                    ]
                }
                Operands::Index { reg, index } if opcode == Opcode::Switch => {
                    let table = body
                        .function
                        .switches
                        .get(index as usize)
                        .ok_or(VerifyError::InvalidProduct("compact evidence switch index"))?;
                    emit(
                        out,
                        opcode as u32,
                        vec![
                            Operand::Local(reg),
                            branch(i64::from(table.default))?,
                            length(table.cases.len())?,
                        ],
                        budget,
                    )?;
                    for case in &table.cases {
                        emit(
                            out,
                            SWITCH_CASE,
                            vec![
                                constant(&case.choice, budget)?,
                                branch(i64::from(case.offset))?,
                            ],
                            budget,
                        )?;
                    }
                    return Ok(());
                }
                Operands::Index { reg, index }
                    if matches!(
                        opcode,
                        Opcode::LoadConst
                            | Opcode::LoadConstWide
                            | Opcode::LoadString
                            | Opcode::LoadStringWide
                    ) =>
                {
                    opcode = match opcode {
                        Opcode::LoadConstWide => Opcode::LoadConst,
                        Opcode::LoadStringWide => Opcode::LoadString,
                        _ => opcode,
                    };
                    let value = body.module.constants.get(index as usize).ok_or(
                        VerifyError::InvalidProduct("compact evidence constant index"),
                    )?;
                    vec![Operand::Local(reg), constant(value, budget)?]
                }
                Operands::Index { reg, index } if opcode.is_static_access() => {
                    let slot = body
                        .module
                        .statics
                        .get(index as usize)
                        .ok_or(VerifyError::InvalidProduct("compact evidence static index"))?;
                    vec![
                        Operand::Local(reg),
                        Operand::Declaration(slot.contract.declaration.clone()),
                    ]
                }
                Operands::Jump { offset } => {
                    opcode = match opcode {
                        Opcode::JumpLong => Opcode::Jump,
                        Opcode::JumpBackLong => Opcode::JumpBack,
                        other => other,
                    };
                    vec![branch(offset)?]
                }
                Operands::Branch { condition, offset } => {
                    opcode = match opcode {
                        Opcode::JumpIfTrueLong => Opcode::JumpIfTrue,
                        Opcode::JumpIfFalseLong => Opcode::JumpIfFalse,
                        other => other,
                    };
                    vec![Operand::Local(condition), branch(offset)?]
                }
                Operands::CallDirect {
                    ref_base,
                    scalar_base,
                    result,
                    target,
                } => {
                    let callee = if opcode == Opcode::CallHelper {
                        helper(self.graph, body.owner, target)?
                    } else {
                        self.callee(body, target)?
                    };
                    if edges.targets.insert(target) {
                        budget.records(1).map_err(update_error)?;
                        let call = if opcode == Opcode::CallHelper {
                            CallRequirement::RetainedBody(callee.identity.clone())
                        } else {
                            CallRequirement::Direct(named_application(&callee.identity))
                        };
                        edges.calls.push(call);
                    }
                    let mut operands = vec![Operand::Local(ref_base), Operand::Local(scalar_base)];
                    result_operands(&mut operands, result);
                    operands.push(Operand::Application(callee.identity.clone()));
                    operands
                }
                Operands::CallNative {
                    ref_base,
                    scalar_base,
                    result,
                    import,
                } => {
                    let native = ordinary_native(self.graph, body.owner, import)?;
                    record_native(body.module, import, native, edges, budget)?;
                    let mut operands = vec![Operand::Local(ref_base), Operand::Local(scalar_base)];
                    result_operands(&mut operands, result);
                    operands.extend([
                        Operand::Application(native.instance.clone()),
                        Operand::Declaration(native.binding.clone()),
                    ]);
                    operands
                }
                Operands::MakeInterface {
                    dst,
                    receiver,
                    bank,
                    table,
                } => {
                    let entry = body.module.vtables.get(table as usize).ok_or(
                        VerifyError::InvalidProduct("compact interface vtable index"),
                    )?;
                    let app = &entry.application;
                    if edges.constructions.insert(table) {
                        budget.records(1).map_err(update_error)?;
                        edges.calls.push(CallRequirement::Construction(Box::new(
                            body.construction(app, receiver, bank, dst, self.cancel)?,
                        )));
                    }
                    vec![
                        Operand::Local(dst),
                        Operand::Local(receiver),
                        Operand::Table(app.clone()),
                    ]
                }
                Operands::CallInterface {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                    contract,
                } => {
                    let (call, _, method) =
                        interfaces::call(self.graph, body.owner, body.function, contract)?;
                    if edges.interfaces.insert(contract) {
                        budget.records(1).map_err(update_error)?;
                        edges
                            .calls
                            .push(CallRequirement::Interface(Box::new(call.clone())));
                    }
                    let member = call
                        .interface
                        .declaration
                        .child(DefinitionKind::Method, &method.signature.name, 0)
                        .map_err(|_| {
                            VerifyError::InvalidProduct("compact interface member identity")
                        })?;
                    let mut operands = vec![
                        Operand::Local(receiver),
                        Operand::Local(ref_base),
                        Operand::Local(scalar_base),
                    ];
                    result_operands(&mut operands, result);
                    operands.extend([
                        Operand::Type(Ty::interface(call.interface.clone())),
                        Operand::Declaration(member),
                    ]);
                    operands
                }
                Operands::MakeClosure {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                } => {
                    let (callee, retained) = self.callable_creation(body, target)?;
                    if edges.targets.insert(target) {
                        budget.records(1).map_err(update_error)?;
                        edges.calls.push(if retained {
                            CallRequirement::RetainedBody(callee.identity.clone())
                        } else {
                            CallRequirement::Direct(named_application(&callee.identity))
                        });
                    }
                    vec![
                        Operand::Local(ref_base),
                        Operand::Local(scalar_base),
                        Operand::Local(dst),
                        Operand::Application(callee.identity.clone()),
                    ]
                }
                Operands::CallClosure {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                } => {
                    if !edges.dynamic_function {
                        budget.records(1).map_err(update_error)?;
                        edges.dynamic_function = true;
                        edges
                            .calls
                            .push(CallRequirement::Unknown(UnknownReason::FunctionValue));
                    }
                    let mut operands = vec![
                        Operand::Local(receiver),
                        Operand::Local(ref_base),
                        Operand::Local(scalar_base),
                    ];
                    result_operands(&mut operands, result);
                    operands
                }
                Operands::MakeFuture {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                } => {
                    let future_body = self.future_body(body, target)?;
                    if edges.targets.insert(target) {
                        budget.records(1).map_err(update_error)?;
                        edges
                            .calls
                            .push(CallRequirement::RetainedBody(future_body.identity.clone()));
                    }
                    vec![
                        Operand::Local(ref_base),
                        Operand::Local(scalar_base),
                        Operand::Local(dst),
                        Operand::Application(future_body.identity.clone()),
                    ]
                }
                Operands::Await { future, result } => {
                    let mut operands = vec![Operand::Local(future)];
                    result_operands(&mut operands, result);
                    operands
                }
                Operands::Field {
                    receiver,
                    value,
                    field,
                } => {
                    let reference = body
                        .module
                        .host_fields
                        .get(field as usize)
                        .ok_or(VerifyError::InvalidProduct("compact Host field index"))?;
                    vec![
                        Operand::Local(receiver),
                        Operand::Local(value),
                        Operand::Declaration(reference.field().clone()),
                    ]
                }
                Operands::ResultOrigin {
                    dst,
                    original,
                    payload,
                    import,
                    ..
                } => {
                    let native = origin_import(body.module, opcode, import)?;
                    record_native(body.module, import, native, edges, budget)?;
                    vec![
                        Operand::Local(dst),
                        Operand::Local(original),
                        Operand::Local(payload),
                        Operand::Application(native.instance.clone()),
                        Operand::Declaration(native.binding.clone()),
                    ]
                }
                Operands::StrConcatN {
                    dst,
                    base,
                    array,
                    count,
                } => vec![
                    Operand::Local(dst),
                    Operand::Local(base),
                    Operand::Local(array),
                    unsigned(count),
                ],
                Operands::MakeArray { dst, base, count } => {
                    vec![Operand::Local(dst), Operand::Local(base), unsigned(count)]
                }
                Operands::Construct {
                    ref_base,
                    scalar_base,
                    dst,
                    layout,
                    variant,
                } => {
                    let mut operands = vec![
                        Operand::Local(ref_base),
                        Operand::Local(scalar_base),
                        Operand::Local(dst),
                    ];
                    let ty = if let Some(variant) = variant {
                        body.enum_operands(
                            layout,
                            AggregateMember::Variant(variant),
                            &mut operands,
                            budget,
                        )?
                    } else {
                        body.struct_operands(layout, None, &mut operands, budget)?
                    };
                    edges.layout(ty, budget)?;
                    operands
                }
                Operands::MakeRange {
                    dst,
                    start,
                    end,
                    kind,
                } => {
                    let mut operands = vec![
                        Operand::Local(dst),
                        unsigned(Extension::for_range(kind).bits()),
                    ];
                    operands.extend(start.into_iter().chain(end).map(Operand::Local));
                    operands
                }
                Operands::RangeBound {
                    dst,
                    range,
                    upper,
                    import,
                    layout,
                } => {
                    let native = range_bound_import(body.module, import)?;
                    record_native(body.module, import, native, edges, budget)?;
                    let mut operands = vec![
                        Operand::Local(dst),
                        Operand::Local(range),
                        Operand::Local(upper),
                        Operand::Application(native.instance.clone()),
                        Operand::Declaration(native.binding.clone()),
                    ];
                    let ty =
                        body.enum_operands(layout, AggregateMember::Tag, &mut operands, budget)?;
                    edges.layout(ty, budget)?;
                    operands
                }
                Operands::MakeTuple {
                    ref_base,
                    scalar_base,
                    dst,
                } => vec![
                    Operand::Local(ref_base),
                    Operand::Local(scalar_base),
                    Operand::Local(dst),
                ],
                Operands::TupleField {
                    receiver,
                    dst,
                    field,
                } => vec![
                    Operand::Local(receiver),
                    Operand::Local(dst),
                    unsigned(field),
                ],
                Operands::StructFieldWrite {
                    receiver,
                    src,
                    layout,
                    field,
                } => {
                    let mut operands = vec![Operand::Local(receiver), Operand::Local(src)];
                    let ty = body.struct_operands(layout, Some(field), &mut operands, budget)?;
                    edges.layout(ty, budget)?;
                    operands
                }
                Operands::AggregateRead {
                    receiver,
                    dst,
                    layout,
                    member,
                } => {
                    let mut operands = vec![Operand::Local(receiver), Operand::Local(dst)];
                    let ty = match member {
                        AggregateMember::Field(field) => {
                            body.struct_operands(layout, Some(field), &mut operands, budget)?
                        }
                        _ => body.enum_operands(layout, member, &mut operands, budget)?,
                    };
                    edges.layout(ty, budget)?;
                    operands
                }
                Operands::CompareBranch {
                    lhs,
                    rhs,
                    invert,
                    offset,
                } => vec![
                    Operand::Local(lhs),
                    Operand::Local(rhs),
                    unsigned(u32::from(invert)),
                    branch(offset)?,
                ],
                Operands::CompareBranchImm {
                    lhs,
                    imm,
                    invert,
                    offset,
                } => vec![
                    Operand::Local(lhs),
                    Operand::Signed(i64::from(imm)),
                    unsigned(u32::from(invert)),
                    branch(offset)?,
                ],
                Operands::ForLoop {
                    index,
                    limit,
                    step,
                    offset,
                } => vec![
                    Operand::Local(index),
                    Operand::Local(limit),
                    Operand::Signed(i64::from(step)),
                    branch(offset)?,
                ],
                Operands::Index { .. } | Operands::AluImm { .. } => {
                    return Err(VerifyError::InvalidProduct(
                        "unsupported compact evidence opcode",
                    ));
                }
            };
        emit(out, opcode as u32, operands, budget)
    }

    fn callable_creation(
        &mut self,
        body: &Body<'_>,
        index: u32,
    ) -> Result<(&'a CompactFunction, bool), VerifyError> {
        let target =
            self.graph
                .program
                .functions
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct(
                    "compact MakeClosure target index",
                ))?;
        if target.identity.named_declaration().is_some() {
            require(
                !target.is_async
                    && self
                        .graph
                        .named_value_access(&body.function.identity, &target.identity),
                "compact MakeClosure named target outside its declaring body",
            )?;
            return Ok((target, false));
        }
        require(
            !target.is_async
                && matches!(target.identity.generated.as_deref(), Some(GeneratedEntry::Closure { owner, kind: ClosureKind::Sync | ClosureKind::AsyncFactory, .. }) if owner.as_ref() == &body.function.identity),
            "compact MakeClosure target owner or role",
        )?;
        self.constructed.insert(index as usize);
        Ok((target, true))
    }

    fn future_body(
        &mut self,
        body: &Body<'_>,
        target: u32,
    ) -> Result<&'a CompactFunction, VerifyError> {
        let target_body = self.graph.program.functions.get(target as usize).ok_or(
            VerifyError::InvalidProduct("compact MakeFuture target index"),
        )?;
        require(
            target_body.is_async
                && target_body
                    .identity
                    .matches_creation(Some(&body.function.identity), true),
            "compact MakeFuture target owner or role",
        )?;
        self.constructed.insert(target as usize);
        Ok(target_body)
    }

    fn callee(&self, body: &Body<'_>, target: u32) -> Result<&'a CompactFunction, VerifyError> {
        callee(self.graph, &body.function.identity, body.owner, target)
    }
}

#[derive(Default)]
struct Edges {
    calls: Vec<CallRequirement>,
    targets: HashSet<u32>,
    natives: HashSet<u32>,
    constructions: HashSet<u32>,
    interfaces: HashSet<u32>,
    layouts: HashSet<Ty>,
    dynamic_function: bool,
    native_reentry: bool,
}

impl Edges {
    fn layout(&mut self, ty: Ty, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
        if self.layouts.insert(ty.clone()) {
            budget.records(1).map_err(update_error)?;
            self.calls.push(CallRequirement::Layout(ty));
        }
        Ok(())
    }
}

struct Body<'a> {
    function: &'a CompactFunction,
    module: &'a CompactModule,
    owner: usize,
    starts: HashMap<usize, u32>,
    constructions: HashMap<&'a InterfaceTableApplication, &'a ConstructionWitness>,
}

impl<'a> Body<'a> {
    fn construction(
        &self,
        app: &InterfaceTableApplication,
        receiver: u32,
        bank: SlotBank,
        dst: u32,
        cancel: &CancellationToken,
    ) -> Result<ConstructionWitness, VerifyError> {
        let ty = |slots: &'a [SlotType], register: u32| {
            slots
                .get(register as usize)
                .map(SlotType::semantic_type)
                .ok_or(VerifyError::InvalidProduct(
                    "compact interface construction register",
                ))
        };
        let receivers = match bank {
            SlotBank::Ref => &self.function.refs,
            SlotBank::Scalar => &self.function.scalars,
        };
        let bare =
            interfaces::construction(app, ty(receivers, receiver)?, ty(&self.function.refs, dst)?)?;
        // Evidence can supply the original bound capabilities, but not change
        // the instruction's receiver, view, or exact table application.
        let Some(&witness) = self
            .constructions
            .get(app)
            .filter(|witness| witness.requirement == bare.requirement)
        else {
            return Ok(bare);
        };
        if witness == &bare {
            return Ok(bare);
        }
        let valid = witness.structurally_valid(&[], cancel);
        check(cancel)?;
        require(valid, "compact construction witness shape")?;
        Ok(witness.clone())
    }

    fn struct_operands(
        &self,
        index: u32,
        field: Option<u32>,
        operands: &mut Vec<Operand>,
        budget: &mut Budget<'_>,
    ) -> Result<Ty, VerifyError> {
        let layout =
            self.module
                .structures
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct(
                    "compact evidence struct layout index",
                ))?;
        budget
            .records(layout.arguments.len())
            .map_err(update_error)?;
        let ty = Ty::structure(nominal(&layout.declaration, &layout.arguments));
        operands.push(Operand::Type(ty.clone()));
        if let Some(field) = field {
            let field = layout
                .fields
                .get(field as usize)
                .ok_or(VerifyError::InvalidProduct(
                    "compact evidence struct field index",
                ))?;
            operands.push(Operand::Declaration(field.declaration.clone()));
        }
        Ok(ty)
    }

    fn enum_operands(
        &self,
        index: u32,
        member: AggregateMember,
        operands: &mut Vec<Operand>,
        budget: &mut Budget<'_>,
    ) -> Result<Ty, VerifyError> {
        let layout =
            self.module
                .enumerations
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct(
                    "compact evidence enum layout index",
                ))?;
        budget
            .records(layout.arguments.len())
            .map_err(update_error)?;
        let ty = Ty::enumeration(nominal(&layout.declaration, &layout.arguments));
        operands.push(Operand::Type(ty.clone()));
        let (variant, field) = match member {
            AggregateMember::Tag => return Ok(ty),
            AggregateMember::Variant(variant) => (variant, None),
            AggregateMember::Payload { variant, field } => (variant, Some(field)),
            AggregateMember::Field(_) => {
                return Err(VerifyError::InvalidProduct("compact evidence enum member"));
            }
        };
        let variant = layout
            .variants
            .get(variant as usize)
            .ok_or(VerifyError::InvalidProduct(
                "compact evidence enum variant index",
            ))?;
        operands.push(Operand::Declaration(variant.declaration.clone()));
        if let Some(field) = field {
            require(
                (field as usize) < variant.payload.len(),
                "compact evidence enum payload index",
            )?;
            operands.push(unsigned(field));
        }
        Ok(ty)
    }

    fn branch(&self, base: usize, offset: i64) -> Result<Operand, VerifyError> {
        let pc = i64::try_from(base)
            .ok()
            .and_then(|base| base.checked_add(offset))
            .and_then(|pc| usize::try_from(pc).ok());
        pc.and_then(|pc| self.starts.get(&pc))
            .copied()
            .map(Operand::Block)
            .ok_or(VerifyError::InvalidProduct(
                "compact evidence branch boundary",
            ))
    }
}

fn nominal(declaration: &DefinitionId, arguments: &[Ty]) -> NominalTy {
    NominalTy {
        declaration: declaration.clone(),
        arguments: arguments.to_vec(),
        associated_types: Default::default(),
    }
}

fn result_operands(operands: &mut Vec<Operand>, slot: ResultSlot) {
    match slot {
        ResultSlot::Unit => operands.push(Operand::Unsigned(0)),
        ResultSlot::Scalar(index) => operands.extend([Operand::Unsigned(1), Operand::Local(index)]),
        ResultSlot::Ref(index) => operands.extend([Operand::Unsigned(2), Operand::Local(index)]),
    }
}

fn length(value: usize) -> Result<Operand, VerifyError> {
    Ok(unsigned(u32::try_from(value).map_err(|_| {
        VerifyError::Limit("compact canonical record length")
    })?))
}

fn unsigned(value: impl Into<u64>) -> Operand {
    Operand::Unsigned(value.into())
}

fn constant(value: &TypedConstant, budget: &mut Budget<'_>) -> Result<Operand, VerifyError> {
    require(
        value.is_canonical(),
        "noncanonical compact constant in evidence",
    )?;
    let codec = DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian();
    let size = codec
        .serialized_size(value)
        .ok()
        .and_then(|size| usize::try_from(size).ok())
        .ok_or(VerifyError::Limit("compact constant evidence bytes"))?;
    if size > MAX_NESTED {
        return Err(VerifyError::Limit("bytes in a canonical compact literal"));
    }
    budget.bytes(size).map_err(update_error)?;
    codec
        .serialize(value)
        .map(Operand::Bytes)
        .map_err(|_| VerifyError::InvalidProduct("compact constant evidence payload"))
}

fn emit(
    output: &mut Vec<CanonicalInstruction>,
    opcode: u32,
    operands: Vec<Operand>,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    budget.records(1 + operands.len()).map_err(update_error)?;
    output.push(CanonicalInstruction { opcode, operands });
    Ok(())
}
