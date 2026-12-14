mod aggregates;
mod arrays;
mod closures;
pub(super) mod control;
mod interfaces;
mod ops;
mod ranges;

use self::control::{Starts, scan, switch_tables};
use super::{
    Budget, ClosureEntry, KnownReceiver, ParkLiveness, SelfTailCall, VerifyError, flow, liveness,
    origins::{Origins, Watches},
    product::Product,
    receiver, require, tail,
};
use crate::{
    catalog::interfaces as interface_catalog,
    program::{CompactFunction, SlotBank, SlotType},
    word::{DecodedInstruction, MAX_BANK, MAX_INTERFACE_CONTRACT, Opcode, Operands, ResultSlot},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::exec_types::GeneratedEntry;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::{HashMap, hash_map::Entry};

#[derive(Debug)]
pub(super) struct VerifiedBody {
    pub decoded: Vec<DecodedInstruction>,
    pub owner: usize,
    pub known_receivers: Vec<KnownReceiver>,
    pub single_use: Vec<u32>,
    pub park_liveness: Box<[ParkLiveness]>,
    pub self_tail_calls: Box<[SelfTailCall]>,
}

pub(super) fn verify_function<'a>(
    product: &mut Product<'a>,
    index: usize,
    budget: &mut Budget<'_>,
) -> Result<VerifiedBody, VerifyError> {
    let function = &product.program().functions[index];
    let entry = product.closure(index);
    require(
        function.is_async
            == function
                .identity
                .generated
                .as_deref()
                .is_some_and(GeneratedEntry::is_future_body),
        "compact suspension role must match Future body identity",
    )?;
    let layout = Layout { function };
    let (refs, scalars) = entry.map_or((0, 0), ClosureEntry::capture_counts);
    let params = layout.verify_banks([refs, scalars], budget)?;
    let owner = product.module_index(function.identity.module())?;
    // A verified default placement supplies local tables, but the inherited
    // method and its generated children retain the authored lexical scope.
    let accessor = product
        .graph()
        .authored_source(&function.identity)
        .unwrap_or(&function.identity.declaration);
    let mut origins = Origins::new(product, function);
    let entry_pc = entry.map_or(0, ClosureEntry::entry_pc);
    let (decoded, starts) = scan(function, entry_pc, budget)?;
    if function.signature.params.iter().any(Ty::is_never) {
        let entry = decoded.partition_point(|instruction| instruction.start_pc < entry_pc);
        require(
            matches!(&decoded[entry..], [trap] if trap.opcode == Opcode::Trap),
            "uninhabited entry must trap without a body",
        )?;
    }
    switch_tables(function, budget)?;
    if function.interface_calls.len() > MAX_INTERFACE_CONTRACT as usize + 1 {
        return Err(VerifyError::Limit("interface call contracts"));
    }
    for call in &function.interface_calls {
        budget.work(1)?;
        interface_catalog::call_trait(product.graph(), owner, call)?;
    }
    let watches = Watches::new(function, &starts, budget)?;
    let mut checker = Checker {
        product,
        layout,
        entry,
        owner,
        accessor,
        types: HashMap::new(),
        starts: &starts,
    };
    let mut steps = Vec::with_capacity(decoded.len());
    let mut used_calls = vec![false; function.interface_calls.len()];
    let mut parks = Vec::new();
    let mut dynamic = false;
    let mut candidates = Vec::new();
    let mut watch = 0;
    for (index, instruction) in decoded.iter().enumerate() {
        budget.work(1)?;
        let next = decoded.get(index + 1).map(|op| op.opcode);
        let (mut step, origin_required) = checker.instruction(instruction, next, budget)?;
        if instruction.opcode == Opcode::MakeStruct
            && next == Some(Opcode::MoveToOutRef)
            && let Operands::Construct { dst, .. } = instruction.operands
            && let Operands::Ab { b, .. } = decoded[index + 1].operands
            && dst == b
        {
            candidates.push((instruction.start_pc as u32, dst));
        }
        match instruction.operands {
            Operands::CallInterface { contract, .. } => {
                used_calls[contract as usize] = true;
                dynamic = true;
            }
            Operands::CallClosure { .. } => dynamic = true,
            Operands::Await { .. } => parks.push(liveness::await_site(
                instruction.start_pc as u32,
                function.refs.len(),
                &watches,
                budget,
            )?),
            _ => {}
        }
        if step.control.falls_through() {
            require(
                starts.contains(instruction.next_pc),
                "function falls through its end",
            )?;
        }
        origins.instruction(instruction, origin_required, budget)?;
        watch = watches.advance(watch, instruction.start_pc as u32);
        step.watch = watch;
        steps.push(step);
    }
    require(
        used_calls.into_iter().all(|used| used),
        "unused compact interface call contract",
    )?;
    origins.finish()?;
    let ref_count = function.refs.len();
    let flow = flow::verify(
        &steps,
        &watches,
        ref_count + function.scalars.len(),
        usize::from(function.max_out_refs) + usize::from(function.max_out_scalars),
        (0..params[0])
            .chain(ref_count..ref_count + params[1])
            .map(|slot| slot as u32),
        budget,
    )?;
    liveness::derive(
        &mut parks, ref_count, &decoded, &steps, &flow, &watches, budget,
    )?;
    let self_tail_calls = tail::collect(function, index, &decoded, &flow, budget)?;
    let known_receivers = if dynamic {
        receiver::collect(index, ref_count, params[0], &decoded, &steps, &flow, budget)?
    } else {
        Vec::new()
    };
    // Reuse checked effects. A second read (including on another
    // path) rules out elision. Decline local array ranges wholesale
    // to avoid expanding them or charging the verifier twice.
    let mut single_use = Vec::new();
    if !candidates.is_empty() {
        let mut reads = vec![0u8; ref_count];
        for step in &steps {
            budget.check()?;
            if matches!(step.effect.window, flow::Window::LocalRefs(_)) {
                candidates.clear();
                break;
            }
            for slot in step.effect.reads.into_iter().flatten() {
                if let Some(n) = reads.get_mut(slot as usize) {
                    *n = n.saturating_add(1);
                }
            }
        }
        for (pc, dst) in candidates {
            budget.check()?;
            if reads[dst as usize] == 1 {
                single_use.push(pc);
            }
        }
    }
    Ok(VerifiedBody {
        single_use,
        decoded,
        known_receivers,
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
        budget: &mut Budget<'_>,
    ) -> Result<[usize; 2], VerifyError> {
        for bank in [SlotBank::Ref, SlotBank::Scalar] {
            let (slots, window) = self.bank(bank);
            if slots.len() > MAX_BANK - window {
                return Err(VerifyError::Limit("compact slot bank"));
            }
            for slot in slots {
                budget.work(1)?;
                require(
                    slot.bank() == bank && !is_never(slot.semantic_type()),
                    "invalid exact slot bank type",
                )?;
            }
        }
        for ty in &self.function.signature.params {
            budget.work(1)?;
            if ty.is_never() {
                continue;
            }
            let bank = SlotBank::for_value(ty);
            let count = &mut counts[bank_index(bank)];
            let slot = self.bank(bank).0.get(*count);
            require(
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
            .ok_or(VerifyError::InvalidProduct("local register index"))?;
        let offset = match bank {
            SlotBank::Ref => 0,
            SlotBank::Scalar => self.function.refs.len() as u32,
        };
        Ok((offset + register, ty))
    }

    fn value(self, bank: SlotBank, register: u32, expected: &Ty) -> Result<u32, VerifyError> {
        let (local, ty) = self.local(bank, register)?;
        require(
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
            require(base == 0, "nonzero unused call base")?;
            return Ok(0);
        }
        let (locals, max_out) = self.bank(bank);
        let (base, local_count) = (base as usize, locals.len());
        require(
            base >= local_count && base + len <= local_count + max_out,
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
    product: &'b mut Product<'a>,
    layout: Layout<'a>,
    entry: Option<&'a ClosureEntry>,
    owner: usize,
    accessor: &'a DefinitionId,
    types: HashMap<SlotType, u32>,
    starts: &'b Starts,
}

impl Checker<'_, '_> {
    fn window_inputs<'a>(
        &mut self,
        params: impl ExactSizeIterator<Item = &'a Ty> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Box<[(u32, u32)]>, VerifyError> {
        self.window_carriers(params.cloned().map(SlotType::Value), bases, budget)
    }

    fn window_carriers(
        &mut self,
        carriers: impl ExactSizeIterator<Item = SlotType> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Box<[(u32, u32)]>, VerifyError> {
        budget.operands(carriers.len())?;
        budget.work(carriers.len())?;
        let mut counts = [0; 2];
        for ty in carriers.clone() {
            require(
                !ty.semantic_type().is_never(),
                "uninhabited outgoing window input",
            )?;
            counts[bank_index(ty.bank())] += 1;
        }
        let mut slots = [
            self.layout.window(SlotBank::Ref, bases[0], counts[0])?,
            self.layout.window(SlotBank::Scalar, bases[1], counts[1])?,
        ];
        Ok(carriers
            .map(|ty| {
                let slot = &mut slots[bank_index(ty.bank())];
                let entry = (*slot, self.type_id(ty));
                *slot += 1;
                entry
            })
            .collect())
    }

    fn type_id(&mut self, slot: SlotType) -> u32 {
        let next = self.types.len() as u32 + 1;
        match self.types.entry(slot) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => *entry.insert(next),
        }
    }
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
            require(
                slot == ResultSlot::Unit,
                "Never operation has a destination",
            )?;
            require(
                next == Some(Opcode::Trap),
                "Never operation lacks its trap continuation",
            )?;
            return Ok(None);
        }
        if is_unit(ty) {
            require(slot == ResultSlot::Unit, mismatch)?;
            return Ok(None);
        }
        let (bank, reg) = match slot {
            ResultSlot::Unit => return Err(VerifyError::InvalidProduct(mismatch)),
            ResultSlot::Ref(reg) => (SlotBank::Ref, reg),
            ResultSlot::Scalar(reg) => (SlotBank::Scalar, reg),
        };
        require(bank == SlotBank::for_value(ty), mismatch)?;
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
