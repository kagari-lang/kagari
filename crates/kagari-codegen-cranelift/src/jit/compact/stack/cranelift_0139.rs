//! Cranelift 0.139 machine encodings for the two admitted native ISAs.
use cranelift_codegen::binemit::Reloc;

pub(super) const VENEER_SLOT: usize = 16;
pub(super) const VENEER_BYTES: usize = if cfg!(target_arch = "aarch64") {
    16
} else {
    14
};

pub(super) fn linked(text: &[u8]) -> bool {
    if cfg!(target_arch = "aarch64") {
        // Optional BTI C, then stp x29,x30,[sp,#-16]!; mov x29,sp. No signed LR.
        let text = text.strip_prefix(&[0x5f, 0x24, 0x03, 0xd5]).unwrap_or(text);
        text.starts_with(&[0xfd, 0x7b, 0xbf, 0xa9, 0xfd, 0x03, 0x00, 0x91])
    } else {
        text.starts_with(&[0x55, 0x48, 0x89, 0xe5]) // push rbp; mov rbp,rsp
    }
}

pub(super) fn call_ends_at(end: &[u8], direct: bool) -> bool {
    if cfg!(target_arch = "aarch64") {
        end.len().is_multiple_of(4)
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

pub(super) fn call_relocation(kind: Reloc) -> bool {
    matches!(
        kind,
        Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 | Reloc::Arm64Call
    )
}

pub(super) fn valid_relocation(kind: Reloc, addend: i64) -> bool {
    match kind {
        Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 => {
            cfg!(target_arch = "x86_64") && addend == -4
        }
        Reloc::Arm64Call => cfg!(target_arch = "aarch64") && addend == 0,
        _ => false,
    }
}

pub(super) fn direct_fits(return_pc: usize, target: usize) -> bool {
    let delta = target as i128 - return_pc as i128;
    if cfg!(target_arch = "aarch64") {
        // BL is relative to the instruction, not the following PC.
        (-(1 << 27)..(1 << 27)).contains(&(delta + 4))
    } else {
        i32::try_from(delta).is_ok()
    }
}

pub(super) fn branch_target(text: &[u8], ret: usize) -> Option<usize> {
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

pub(super) fn veneer(stub: &[u8], target: usize) -> bool {
    let prefix: &[u8] = if cfg!(target_arch = "aarch64") {
        &[0x50, 0, 0, 0x58, 0, 2, 0x1f, 0xd6] // ldr x16, #8; br x16
    } else {
        &[0xff, 0x25, 0, 0, 0, 0] // jmp [rip]
    };
    stub.strip_prefix(prefix) == Some(target.to_le_bytes().as_slice())
}
