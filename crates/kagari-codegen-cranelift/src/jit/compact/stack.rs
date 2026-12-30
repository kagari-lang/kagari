//! Close stack evidence on emitted fragments, not on the source call schedule.
use super::check_cancel;
use crate::internal_error;
use cranelift_codegen::{
    CompiledCode, MachBufferFrameLayout, RelocTarget,
    binemit::Reloc,
    ir::{self, ExternalName, Function, Opcode, StackSlot, StackSlotKind, types},
};
use cranelift_module::{DataDescription, DataId, FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::origins::StackMap;
use std::slice;

/// Cranelift 0.139 sets FP before probing or saving clobbers, including on
/// Win64. Require the frame record at [FP, FP + 8], not just an ISA setting.
pub(super) fn checked_layout(
    code: &CompiledCode,
) -> Result<&MachBufferFrameLayout, BackendCompileError> {
    let text = code.buffer.data();
    let linked = if cfg!(target_arch = "aarch64") {
        // Optional BTI C, then stp x29,x30,[sp,#-16]!; mov x29,sp. No signed LR.
        let text = text.strip_prefix(&[0x5f, 0x24, 0x03, 0xd5]).unwrap_or(text);
        text.starts_with(&[0xfd, 0x7b, 0xbf, 0xa9, 0xfd, 0x03, 0x00, 0x91])
    } else {
        text.starts_with(&[0x55, 0x48, 0x89, 0xe5]) // push rbp; mov rbp,rsp
    };
    code.buffer
        .frame_layout()
        .filter(|layout| linked && layout.frame_to_fp_offset.is_multiple_of(16))
        .ok_or_else(|| internal_error("invalid Compact JIT frame record"))
}

/// The pinned emitters use BL/BLR and CALL rel32/register. A jump (including
/// a machine tail call) cannot own a post-call stack map. Direct targets are
/// independently checked again after relocation and veneer insertion.
pub(super) fn is_call(text: &[u8], ret: u32, direct: bool) -> bool {
    let Some(end) = text.get(..ret as usize) else {
        return false;
    };
    if cfg!(target_arch = "aarch64") {
        ret.is_multiple_of(4)
            && end.last_chunk::<4>().is_some_and(|bytes| {
                let inst = u32::from_le_bytes(*bytes);
                if direct {
                    inst >> 26 == 0b100101
                } else {
                    inst & !0x3e0 == 0xd63f_0000
                }
            })
    } else if direct {
        end.last_chunk::<5>().is_some_and(|bytes| bytes[0] == 0xe8)
    } else {
        matches!(end.last_chunk::<2>(), Some([0xff, 0xd0..=0xd7]))
    }
}

const WORD: u32 = size_of::<u64>() as u32;

pub(super) struct Safepoint {
    roots: Box<[(StackSlot, u32)]>,
    tail: Option<StackSlot>,
}

impl Safepoint {
    pub(super) fn register(
        f: &mut Function,
        call: ir::Inst,
        roots: &[(StackSlot, u32)],
        tail: Option<StackSlot>,
    ) -> Option<Self> {
        // Never hand an invalid slot or offset to Cranelift's bitset builder.
        let valid = |slot, offset: u32| {
            f.sized_stack_slots.get(slot).is_some_and(|data| {
                data.kind == StackSlotKind::ExplicitSlot
                    && offset.checked_add(WORD).is_some_and(|end| end <= data.size)
            })
        };
        if !matches!(
            f.dfg.insts[call].opcode(),
            Opcode::Call | Opcode::CallIndirect
        ) || !roots.iter().all(|&(slot, offset)| valid(slot, offset))
            || tail.is_some_and(|slot| !valid(slot, 0))
        {
            return None;
        }
        f.dfg.append_user_stack_map_entries(
            call,
            roots.iter().map(|&(slot, offset)| ir::UserStackMapEntry {
                ty: types::I64,
                slot,
                offset,
            }),
        );
        Some(Self {
            roots: roots.into(),
            tail,
        })
    }

    pub(super) fn reconcile(
        &self,
        layout: &MachBufferFrameLayout,
        offset: u32,
        emitted: &mut slice::Iter<'_, (u32, u32, ir::UserStackMap)>,
    ) -> Result<StackMap, BackendCompileError> {
        // Both frame_slot_metadata and UserStackMap use the active SP below
        // outgoing arguments, slots, spills and saved registers. Neither the
        // linkage record nor transient probe reach is part of this span.
        let span = layout.frame_to_fp_offset;
        let home = |slot, within| {
            layout
                .stackslots
                .get(slot)
                .and_then(|home| home.offset.checked_add(within))
                .filter(|base| {
                    base.is_multiple_of(WORD)
                        && base.checked_add(WORD).is_some_and(|end| end <= span)
                })
                .ok_or_else(|| internal_error("invalid Compact stack map home"))
        };
        let tail = self.tail.map(|slot| home(slot, 0)).transpose()?;
        let mut roots = self
            .roots
            .iter()
            .map(|&(slot, within)| home(slot, within))
            .collect::<Result<Box<[_]>, _>>()?;
        roots.sort_unstable();
        // Empty iterators produce no Cranelift map. Consume exactly one map
        // for every other site in machine order, never CLIF insertion order.
        if !roots.is_empty() {
            let Some((pc, size, map)) = emitted.next() else {
                return Err(internal_error("missing Compact user stack map"));
            };
            if *pc != offset
                || *size != span
                || tail.is_some_and(|flag| roots.binary_search(&flag).is_ok())
                || !map
                    .entries()
                    .eq(roots.iter().map(|&home| (types::I64, home)))
            {
                return Err(internal_error("mismatched Compact user stack map"));
            }
        }
        Ok(StackMap {
            offset,
            span,
            roots,
            tail,
        })
    }
}

#[derive(Default)]
pub(super) struct Evidence {
    frames: Vec<Frame>,
}

/// Caller pre-call SP to the steady frame bottom and deepest transient touch.
#[derive(Default)]
pub(super) struct Reach {
    pub(super) held: u32,
    pub(super) local: u32,
}

impl Reach {
    pub(super) fn peak(&self, child: u32, helper: bool) -> Result<u32, BackendCompileError> {
        // A helper competes with private children. x64 CALL pushes a return
        // word before the Rust margin begins; AArch64 BLR writes LR instead.
        let linkage = if helper && cfg!(target_arch = "x86_64") {
            8
        } else {
            0
        };
        self.held
            .checked_add(child.max(linkage))
            .map(|nested| nested.max(self.local))
            .ok_or_else(|| internal_error("reserved private stack bound overflow"))
    }
}

#[derive(Default)]
struct Frame {
    reach: Reach,
    text: u32,
    helper: bool,
    edges: Vec<Edge>,
}

struct Edge {
    target: FuncId,
    checked: bool,
    ret: u32,
}

impl Evidence {
    pub(super) fn record(
        &mut self,
        id: FuncId,
        reach: Reach,
        code: &CompiledCode,
        function: &Function,
        helper: bool,
        mut calls: impl Iterator<Item = (u32, FuncId, bool)>,
    ) -> Result<(), BackendCompileError> {
        let index = id.as_u32() as usize;
        if self.frames.len() <= index {
            self.frames.resize_with(index + 1, Frame::default);
        }
        let frame = &mut self.frames[index];
        if reach.held == 0 || reach.local < reach.held || frame.reach.local != 0 {
            return Err(internal_error("invalid Compact stack fragment"));
        }
        frame.reach = reach;
        frame.helper = helper;
        frame.text = code.code_info().total_size;
        for reloc in code.buffer.relocs() {
            let branch = matches!(
                reloc.kind,
                Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 | Reloc::Arm64Call
            );
            let name = match reloc.target {
                RelocTarget::ExternalName(ExternalName::User(key)) => {
                    &function.params.user_named_funcs()[key]
                }
                RelocTarget::Label(_) if !branch => continue,
                _ => return Err(internal_error("unaudited Compact JIT helper relocation")),
            };
            if !branch && name.namespace == 1 {
                continue; // immutable column or stack data
            }
            let Some((ret, target, checked)) = calls.next() else {
                return Err(internal_error("unexpected Compact JIT call relocation"));
            };
            let valid = match reloc.kind {
                Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 => {
                    cfg!(target_arch = "x86_64") && reloc.addend == -4
                }
                Reloc::Arm64Call => cfg!(target_arch = "aarch64") && reloc.addend == 0,
                _ => false,
            };
            if !valid
                || name.namespace != 0
                || name.index != target.as_u32()
                || reloc.offset.checked_add(4) != Some(ret)
            {
                return Err(internal_error("mismatched Compact JIT call relocation"));
            }
            frame.edges.push(Edge {
                target,
                checked,
                ret,
            });
        }
        if calls.next().is_some() {
            return Err(internal_error("missing Compact JIT call relocation"));
        }
        Ok(())
    }

    // Fixed frames already include outgoing arguments, spills and alignment.
    // A transient probe competes with, but is not held across, a child.
    pub(super) fn solve(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<u32>, BackendCompileError> {
        let mut callers = vec![Vec::new(); self.frames.len()];
        let mut pending = vec![0usize; self.frames.len()];
        let mut peaks = vec![0u32; self.frames.len()];
        let mut ready = Vec::new();
        for (id, frame) in self.frames.iter().enumerate() {
            check_cancel(cancel)?;
            if frame.reach.local == 0 {
                return Err(internal_error("missing Compact stack fragment"));
            }

            for edge in &frame.edges {
                check_cancel(cancel)?;
                let parents = callers
                    .get_mut(edge.target.as_u32() as usize)
                    .ok_or_else(|| internal_error("missing private stack target"))?;
                if !edge.checked {
                    parents.push(id);
                    pending[id] = pending[id]
                        .checked_add(1)
                        .ok_or_else(|| internal_error("private edge count overflow"))?;
                }
            }
            if pending[id] == 0 {
                ready.push(id);
            }
        }
        while let Some(child) = ready.pop() {
            check_cancel(cancel)?;
            let frame = &self.frames[child];
            peaks[child] = frame.reach.peak(peaks[child], frame.helper)?;
            for &parent in &callers[child] {
                check_cancel(cancel)?;
                peaks[parent] = peaks[parent].max(peaks[child]);
                pending[parent] -= 1;
                if pending[parent] == 0 {
                    ready.push(parent);
                }
            }
        }
        if pending.iter().any(|&count| count != 0) {
            return Err(internal_error("unchecked Compact JIT stack cycle"));
        }
        Ok(peaks)
    }

    /// # Safety
    /// `address` must return the finalized, readable JITModule allocations
    /// corresponding to these exact definitions, including their veneer slots.
    pub(super) unsafe fn verify(
        &self,
        address: impl Fn(FuncId) -> *const u8,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for (id, frame) in self.frames.iter().enumerate() {
            check_cancel(cancel)?;
            let start = address(FuncId::from_u32(id as u32));
            // SAFETY: the producer recorded the exact compiled text length.
            let text = unsafe { slice::from_raw_parts(start, frame.text as usize) };
            let mut next = text.len();
            for edge in &frame.edges {
                check_cancel(cancel)?;
                let target = address(edge.target).addr();
                let destination = branch_target(text, edge.ret as usize)
                    .ok_or_else(|| internal_error("invalid finalized Compact call"))?;
                if destination == target {
                    continue;
                }
                // A decoded destination alone cannot prove the slot was
                // initialized. JITModule 0.139 writes one slot per out-of-range
                // branch, consecutively in relocation order.
                let return_pc = start.addr() + edge.ret as usize;
                if direct_fits(return_pc, target) || destination != start.wrapping_add(next).addr()
                {
                    return Err(internal_error("wrong finalized Compact call target"));
                }
                // SAFETY: the branch count bounds the allocation. Read only
                // the initialized bytes of the corresponding transparent stub.
                let len = if cfg!(target_arch = "aarch64") {
                    16
                } else {
                    14
                };
                let stub = unsafe { slice::from_raw_parts(start.add(next), len) };
                if !veneer(stub, target) {
                    return Err(internal_error("unknown Compact JIT stack veneer"));
                }
                next += 16;
            }
        }
        Ok(())
    }
}

fn direct_fits(return_pc: usize, target: usize) -> bool {
    let delta = target as i128 - return_pc as i128;
    if cfg!(target_arch = "aarch64") {
        // BL is relative to the instruction, not the following PC.
        (-(1 << 27)..(1 << 27)).contains(&(delta + 4))
    } else {
        i32::try_from(delta).is_ok()
    }
}

fn branch_target(text: &[u8], ret: usize) -> Option<usize> {
    let end = text.get(..ret)?;
    let word = i32::from_le_bytes(*end.last_chunk::<4>()?);
    let pc = text.as_ptr().addr().checked_add(ret)?;
    if cfg!(target_arch = "aarch64") {
        if word as u32 >> 26 != 0b100101 {
            return None;
        }
        pc.checked_sub(4)?
            .checked_add_signed(((word << 6) >> 4) as isize)
    } else {
        if end.last_chunk::<5>()?[0] != 0xe8 {
            return None;
        }
        pc.checked_add_signed(word as isize)
    }
}

fn veneer(stub: &[u8], target: usize) -> bool {
    let prefix: &[u8] = if cfg!(target_arch = "aarch64") {
        &[0x50, 0, 0, 0x58, 0, 2, 0x1f, 0xd6] // ldr x16, #8; br x16
    } else {
        &[0xff, 0x25, 0, 0, 0, 0] // jmp [rip]
    };
    stub.strip_prefix(prefix) == Some(target.to_le_bytes().as_slice())
}

pub(super) fn publish(
    module: &mut impl Module,
    table: Option<DataId>,
    peaks: &[u32],
) -> Result<usize, BackendCompileError> {
    let Some(id) = table else { return Ok(0) };
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size_of_val(peaks))
        .map_err(|_| internal_error("private stack table allocation failed"))?;
    for peak in peaks {
        bytes.extend(peak.to_ne_bytes());
    }
    let mut data = DataDescription::new();
    data.set_align(4);
    data.define(bytes.into_boxed_slice());
    module
        .define_data(id, &data)
        .map_err(|e| internal_error(format!("define private stack table: {e}")))?;
    Ok(size_of_val(peaks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_codegen::diagnostic::BackendDiagnosticKind;

    fn frame(local: u32, targets: &[u32]) -> Frame {
        Frame {
            reach: Reach { held: local, local },
            text: 64,
            helper: false,
            edges: targets
                .iter()
                .map(|&target| Edge {
                    target: FuncId::from_u32(target),
                    checked: false,
                    ret: 4,
                })
                .collect(),
        }
    }

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn only_out_of_range_calls_initialize_veneer_slots() {
        let (reach, step, bias) = if cfg!(target_arch = "aarch64") {
            (1 << 27, 4, 4)
        } else {
            (1 << 31, 1, 0)
        };
        let pc = 2 * reach;
        let ret = pc + bias;
        assert!(direct_fits(ret, pc - reach));
        assert!(direct_fits(ret, pc + reach - step));
        assert!(!direct_fits(ret, pc - reach - step));
        assert!(!direct_fits(ret, pc + reach));
    }

    #[test]
    fn terminal_calls_share_the_largest_private_stack_reservation() {
        // Repeated, forward and backward edges. Adapters 3 and 4 are
        // charged only on their own paths; general entry 5 has no child.
        let mut graph = Evidence {
            frames: vec![
                frame(32, &[]),
                frame(128, &[0, 2, 0]),
                frame(8208, &[]),
                frame(16352, &[0]),
                frame(64, &[1]),
                frame(96, &[]),
                frame(48, &[1]),
            ],
        };
        let cancel = CancellationToken::default();
        assert_eq!(
            graph.solve(&cancel).unwrap(),
            [32, 8336, 8208, 16384, 8400, 96, 8384]
        );
        graph.frames[1].reach.local = 4096;
        assert_eq!(graph.solve(&cancel).unwrap()[1], 8336);
        graph.frames[1].reach.local = 12288;
        assert_eq!(graph.solve(&cancel).unwrap()[1], 12288);
        graph.frames[1] = frame(u32::MAX - 31, &[0]);
        let error = graph.solve(&cancel).unwrap_err();
        assert_eq!(error.diagnostics.len(), 1);
        assert_eq!(
            error.diagnostics[0].kind,
            BackendDiagnosticKind::InternalError
        );
        assert_eq!(
            error.diagnostics[0].message,
            "reserved private stack bound overflow"
        );
    }

    #[test]
    fn helper_linkage_competes_with_unchecked_children() {
        let graph = Evidence {
            frames: vec![
                Frame {
                    helper: true,
                    ..frame(16, &[])
                },
                Frame {
                    helper: true,
                    ..frame(32, &[0])
                },
            ],
        };
        let linkage = if cfg!(target_arch = "x86_64") { 8 } else { 0 };
        assert_eq!(
            graph.solve(&CancellationToken::default()).unwrap(),
            [16 + linkage, 48 + linkage]
        );
    }

    #[test]
    fn only_checked_edges_cut_cycles_and_still_require_a_target() {
        let cancel = CancellationToken::default();
        let mut graph = Evidence {
            frames: vec![frame(16, &[1]), frame(32, &[0])],
        };
        assert_eq!(
            graph.solve(&cancel).unwrap_err().diagnostics[0].message,
            "unchecked Compact JIT stack cycle"
        );
        graph.frames[1].edges[0].checked = true;
        assert_eq!(graph.solve(&cancel).unwrap(), [48, 32]);
        graph.frames[1].edges[0].target = FuncId::from_u32(2);
        assert_eq!(
            graph.solve(&cancel).unwrap_err().diagnostics[0].message,
            "missing private stack target"
        );
    }
}
