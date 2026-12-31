mod aggregates;
mod arrays;
mod closures;
pub(super) mod control;
mod interfaces;
mod ops;

use self::control::{Starts, scan, switch_tables};
use super::{
    Budget, ClosureEntry, KnownReceiver, ParkLiveness, Rule, SelfTailCall, VerifyError, allocate,
    decode_body,
    flow::{self, Inputs},
    liveness::{Analysis as ParkAnalysis, Demand},
    operands::Slot,
    origins::Diagnostics,
    positions::InstructionStarts,
    product::Product,
    receiver::{self, Receivers},
    tail,
};
use crate::{
    catalog::interfaces as interface_catalog,
    program::CompactFunction,
    word::{DecodedInstruction, MAX_BANK, MAX_INTERFACE_CONTRACT, Opcode, Operands, ResultSlot},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Debug)]
pub(super) struct VerifiedBody {
    pub decoded: Vec<DecodedInstruction>,
    pub starts: InstructionStarts,
    pub relocates: bool,
    pub owner: usize,
    pub calls: Vec<KnownReceiver>,
    pub length_bindings: Vec<u32>,
    pub flow: flow::VerifiedFlow,
    pub park_liveness: Box<[ParkLiveness]>,
    pub self_tail_calls: Box<[SelfTailCall]>,
}

pub(super) fn verify_function<'a>(
    product: &Product<'a>,
    index: usize,
    decoded: Option<Vec<DecodedInstruction>>,
    diagnostics: &mut Diagnostics,
    budget: &mut Budget<'_>,
) -> Result<VerifiedBody, VerifyError> {
    let function = &product.program().functions[index];
    let entry = product.closure(index);
    let layout = Layout { function };
    let (refs, scalars) = entry.map_or((0, 0), ClosureEntry::capture_counts);
    let params = layout.verify_banks([refs, scalars], budget)?;
    let owner = product.graph().body_owner(index);
    let entry_pc = entry.map_or(0, ClosureEntry::entry_pc);
    let decoded = match decoded {
        Some(decoded) => decoded,
        None => decode_body(function, budget.cancel)?,
    };
    let starts = scan(function, &decoded, entry_pc, budget)?;
    if function.signature.params.iter().any(Ty::is_never) {
        let entry = decoded.partition_point(|instruction| instruction.start_pc < entry_pc);
        Rule::Type.require(
            matches!(&decoded[entry..], [trap] if trap.opcode == Opcode::Trap),
            "uninhabited entry must trap without a body",
        )?;
    }
    switch_tables(function, budget)?;
    if function.interface_calls.len() > MAX_INTERFACE_CONTRACT as usize + 1 {
        return Err(VerifyError::Limit("interface call contracts"));
    }
    let mut interface_calls = allocate(function.interface_calls.len(), "interface call contracts")?;
    for call in &function.interface_calls {
        budget.check()?;
        let method = interface_catalog::method(product.graph(), owner, call)?;
        interface_calls.push((&call.interface, &method.signature));
    }
    let mut watch_budget = Budget::for_watches(budget.cancel);
    let watches = diagnostics.admit_body(
        product.program(),
        function,
        &starts,
        &decoded,
        &mut watch_budget,
    )?;
    let mut checker = Checker {
        product,
        layout,
        id: index,
        owner,
        types: HashMap::new(),
        switches: HashMap::new(),
        mixed: HashSet::new(),
        scratch: Vec::new(),
        starts: &starts,
        interface_calls: &interface_calls,
    };
    let mut steps = allocate(decoded.len(), "verification steps")?;
    let mut parks = Vec::new();
    let mut inspect_receivers = false;
    let mut relocates = false;
    for (index, instruction) in decoded.iter().enumerate() {
        budget.check()?;
        let next = decoded.get(index + 1).map(|op| op.opcode);
        let step = checker
            .instruction(instruction, next, budget)
            .map_err(|error| error.at_pc(instruction.start_pc))?;
        relocates |= instruction.operands.script_target().is_some();
        inspect_receivers |= receiver::constructor(instruction.opcode);
        match instruction.operands {
            Operands::CallInterface { .. } => {
                inspect_receivers = true;
            }
            Operands::CallClosure { .. } => inspect_receivers = true,
            Operands::Await { .. } => {
                parks
                    .try_reserve(1)
                    .map_err(|_| VerifyError::Limit("suspension sites"))?;
                parks.push(ParkLiveness {
                    pc: instruction.start_pc as u32,
                    ordinal: index as u32,
                    program: None,
                    watched: None,
                    host_free: None,
                });
            }
            _ => {}
        }
        if step.control.falls_through() {
            Rule::Edge
                .require(
                    starts.contains(instruction.next_pc),
                    "function falls through its end",
                )
                .map_err(|error| error.at_pc(instruction.start_pc))?;
        }
        steps.push(step);
    }
    drop(checker);
    drop(interface_calls);
    let ref_count = function.refs.len();
    let (flow, watch_valid) = flow::verify(
        &steps,
        (!watches.is_empty()).then_some((&watches, &mut watch_budget)),
        ref_count + function.scalars.len(),
        (0..params[0])
            .chain(ref_count..ref_count + params[1])
            .map(|slot| slot as u32),
        budget,
    )?;
    if !watch_valid {
        diagnostics.reject_watches();
    }
    let liveness = if parks.is_empty() {
        None
    } else {
        let analysis = ParkAnalysis::new(&steps, &flow, ref_count, &parks, budget)?;
        analysis.solve(&mut parks, Demand::Program, budget)?;
        Some(analysis)
    };
    if *diagnostics == Diagnostics::Complete && !watches.is_empty() {
        let watched = watches
            .verify_reachability(&steps, &flow, &mut watch_budget)
            .and_then(|()| match &liveness {
                Some(analysis) if watches.references => {
                    analysis.solve(&mut parks, Demand::Debug(&watches), &mut watch_budget)
                }
                _ => Ok(()),
            });
        diagnostics.optional(watched)?;
    }
    drop(liveness);
    drop(watches);
    let self_tail_calls = tail::collect(function, index, &decoded, &flow, budget)?;
    let Receivers {
        calls,
        length_bindings,
    } = if inspect_receivers {
        receiver::collect(
            index,
            &function.refs,
            params[0],
            &decoded,
            &steps,
            &flow,
            budget,
        )?
    } else {
        Receivers::default()
    };
    Ok(VerifiedBody {
        starts: starts.positions,
        relocates,
        decoded,
        flow: flow.seal(
            &steps,
            refs + scalars,
            params,
            [ref_count as u32, function.max_out_refs.into()],
            budget,
        )?,
        calls,
        length_bindings,
        owner,
        park_liveness: parks.into_boxed_slice(),
        self_tail_calls,
    })
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    function: &'a CompactFunction,
}

impl<'a> Layout<'a> {
    fn verify_banks(
        self,
        mut counts: [usize; 2],
        budget: &Budget<'_>,
    ) -> Result<[usize; 2], VerifyError> {
        for bank in [SlotBank::Ref, SlotBank::Scalar] {
            let (slots, window) = self.bank(bank);
            if slots.len() > MAX_BANK - window {
                return Err(VerifyError::Limit("compact slot bank"));
            }
            for slot in slots {
                budget.check()?;
                Rule::Root.require(
                    slot.bank() == bank && !is_never(slot.semantic_type()),
                    "invalid exact slot bank type",
                )?;
            }
        }
        for ty in &self.function.signature.params {
            budget.check()?;
            if ty.is_never() {
                continue;
            }
            let bank = SlotBank::for_value(ty);
            let count = &mut counts[bank_index(bank)];
            let slot = self.bank(bank).0.get(*count);
            Rule::Type.require(
                matches!(slot, Some(SlotType::Value(actual)) if actual == ty),
                "parameter slot prefix type",
            )?;
            *count += 1;
        }
        Ok(counts)
    }

    fn bank(self, bank: SlotBank) -> (&'a [SlotType], usize) {
        match bank {
            SlotBank::Ref => (&self.function.refs, usize::from(self.function.max_out_refs)),
            SlotBank::Scalar => (
                &self.function.scalars,
                usize::from(self.function.max_out_scalars),
            ),
        }
    }

    fn local(self, bank: SlotBank, register: u32) -> Result<(u32, &'a SlotType), VerifyError> {
        let ty = self
            .bank(bank)
            .0
            .get(register as usize)
            .ok_or(Rule::Word.invalid("local register index"))?;
        let offset = match bank {
            SlotBank::Ref => 0,
            SlotBank::Scalar => self.function.refs.len() as u32,
        };
        Ok((offset + register, ty))
    }

    fn value(self, bank: SlotBank, register: u32, expected: &Ty) -> Result<u32, VerifyError> {
        let (local, ty) = self.local(bank, register)?;
        Rule::Word.require(
            matches!(ty, SlotType::Value(actual) if actual == expected),
            "local operand exact type",
        )?;
        Ok(local)
    }

    fn scalar(self, register: u32, ty: BuiltinType) -> Result<u32, VerifyError> {
        self.value(SlotBank::Scalar, register, &Ty::builtin(ty))
    }

    fn window(self, bank: SlotBank, base: u32, len: usize) -> Result<u32, VerifyError> {
        if len == 0 {
            Rule::Word.require(base == 0, "nonzero unused call base")?;
            return Ok(0);
        }
        let (locals, max_out) = self.bank(bank);
        let (base, local_count) = (base as usize, locals.len());
        Rule::Word.require(
            base >= local_count
                && base
                    .checked_add(len)
                    .is_some_and(|end| end <= local_count + max_out),
            "outgoing window range",
        )?;
        let offset = match bank {
            SlotBank::Ref => 0,
            SlotBank::Scalar => u32::from(self.function.max_out_refs),
        };
        Ok(offset + (base - local_count) as u32)
    }
}

struct Checker<'a, 'b> {
    product: &'b Product<'a>,
    layout: Layout<'a>,
    id: usize,
    owner: usize,
    switches: HashMap<u32, control::Offsets>,
    mixed: HashSet<Arc<[(Slot, u32)]>>,
    scratch: Vec<(Slot, u32)>,
    types: HashMap<(&'b Ty, bool), u32>,
    starts: &'b Starts,
    interface_calls: &'b [(&'a NominalTy, &'a Signature)],
}

impl<'a: 'b, 'b> Checker<'a, 'b> {
    fn window_inputs(
        &mut self,
        params: impl ExactSizeIterator<Item = &'b Ty> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<flow::WindowInputs, VerifyError> {
        self.window_carriers(params.map(|ty| (ty, false)), bases, budget)
    }

    fn window_carriers(
        &mut self,
        carriers: impl ExactSizeIterator<Item = (&'b Ty, bool)> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<flow::WindowInputs, VerifyError> {
        let len = carriers.len();
        budget.work(len)?;
        let mut counts = [0; 2];
        let bank = |(ty, cell): (&Ty, bool)| {
            if cell {
                0
            } else {
                bank_index(SlotBank::for_value(ty))
            }
        };
        let first = carriers.clone().next();
        let mut homogeneous = true;
        for carrier in carriers.clone() {
            Rule::Word.require(!carrier.0.is_never(), "uninhabited outgoing window input")?;
            counts[bank(carrier)] += 1;
            homogeneous &= Some(carrier) == first;
        }
        let offsets = [
            self.layout.window(SlotBank::Ref, bases[0], counts[0])?,
            self.layout.window(SlotBank::Scalar, bases[1], counts[1])?,
        ];
        let slots = if homogeneous {
            let (first, ty) = match first {
                Some(c) => (offsets[bank(c)], self.type_id(c)?),
                None => (0, 0),
            };
            Inputs::Run {
                first,
                count: len as u32,
                ty,
            }
        } else {
            // Intern the ordered bank positions and exact carrier numbers
            // once per body. A use's checked bases remain independent.
            self.scratch.clear();
            self.scratch
                .try_reserve(len)
                .map_err(|_| VerifyError::Limit("window arguments"))?;
            let mut next = [0u16; 2];
            for carrier in carriers {
                let index = bank(carrier);
                let slot = if index == 0 {
                    Slot::Root(next[0])
                } else {
                    Slot::Scalar(next[1])
                };
                next[index] += 1;
                let ty = self.type_id(carrier)?;
                self.scratch.push((slot, ty));
            }
            let rows = if let Some(rows) = self.mixed.get(self.scratch.as_slice()) {
                Arc::clone(rows)
            } else {
                self.mixed
                    .try_reserve(1)
                    .map_err(|_| VerifyError::Limit("window layouts"))?;
                let rows = Arc::from(self.scratch.as_slice());
                self.mixed.insert(Arc::clone(&rows));
                rows
            };
            Inputs::Ordered { offsets, rows }
        };
        Ok(flow::WindowInputs {
            ancestor: 0,
            counts: counts.map(|n| n as u16),
            bases: bases.map(|base| base as u16),
            slots,
        })
    }

    fn type_id(&mut self, slot: (&'b Ty, bool)) -> Result<u32, VerifyError> {
        if let Some(&id) = self.types.get(&slot) {
            return Ok(id);
        }
        let next = u32::try_from(self.types.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(VerifyError::Limit("window type numbers"))?;
        self.types
            .try_reserve(1)
            .map_err(|_| VerifyError::Limit("window type numbers"))?;
        self.types.insert(slot, next);
        Ok(next)
    }
}

fn carrier(slot: &SlotType) -> (&Ty, bool) {
    (slot.semantic_type(), matches!(slot, SlotType::Cell(_)))
}

impl Layout<'_> {
    fn guarded_result_slot(
        self,
        ty: &Ty,
        slot: ResultSlot,
        next: Option<Opcode>,
        mismatch: &'static str,
    ) -> Result<Option<u32>, VerifyError> {
        if is_never(ty) {
            // No destination is not a Unit value. Only an impossible success
            // reaches the physical continuation; failures propagate normally.
            Rule::Word.require(
                slot == ResultSlot::Unit,
                "Never operation has a destination",
            )?;
            Rule::Edge.require(
                next == Some(Opcode::Trap),
                "Never operation lacks its trap continuation",
            )?;
            return Ok(None);
        }
        if is_unit(ty) {
            Rule::Word.require(slot == ResultSlot::Unit, mismatch)?;
            return Ok(None);
        }
        let (bank, reg) = match slot {
            ResultSlot::Unit => return Err(Rule::Word.invalid(mismatch)),
            ResultSlot::Ref(reg) => (SlotBank::Ref, reg),
            ResultSlot::Scalar(reg) => (SlotBank::Scalar, reg),
        };
        Rule::Word.require(bank == SlotBank::for_value(ty), mismatch)?;
        self.value(bank, reg, ty).map(Some)
    }
}

fn bank_index(bank: SlotBank) -> usize {
    match bank {
        SlotBank::Ref => 0,
        SlotBank::Scalar => 1,
    }
}

fn is_unit(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit))
}

fn is_never(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Never))
}
