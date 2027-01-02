//! Linear-memory context fields are byte offsets, independent of the host ABI.
//! The caller owns the context, argument words and disjoint reply space.
use crate::invalid;
use kagari_codegen::{
    compact::physical::{call, width},
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::{
    abi::{
        native_call::{JIT_STATUS_OK, LeafHelper},
        wasm::Context,
    },
    jit::{JitBody, JitSlot, ScalarTerminator},
};
use wasm_encoder::{
    BlockType, EntityType, Function, ImportSection, Instruction as I, MemArg, MemoryType, RefType,
    TableType, TypeSection, ValType,
};

use std::mem::offset_of;

pub(crate) const CALL_DEPTH: u64 = offset_of!(Context, depth) as u64;
pub(crate) const DEPTH_LIMIT: u64 = offset_of!(Context, limit) as u64;
pub(crate) const CANCEL_FLAG: u64 = offset_of!(Context, cancel) as u64;
pub(crate) const RETURN_PC: u64 = offset_of!(Context, return_pc) as u64;
pub(crate) const TRAP_ORIGIN: u64 = offset_of!(Context, origin) as u64;
pub(crate) const ROOTS: u64 = offset_of!(Context, roots) as u64;
pub(crate) const SCALARS: u64 = offset_of!(Context, scalars) as u64;
pub(crate) const REPLY: u64 = offset_of!(Context, reply) as u64;

const IMPORTS: [(LeafHelper, &str, ValType); 3] = [
    (LeafHelper::HashScalar, "kagari_hash_scalar", ValType::I64),
    (LeafHelper::RemF32, "kagari_f32_rem", ValType::F32),
    (LeafHelper::RemF64, "kagari_f64_rem", ValType::F64),
];
pub(crate) const LEAVES: u32 = IMPORTS.len() as u32;

pub(crate) fn leaf(helper: LeafHelper) -> u32 {
    IMPORTS
        .iter()
        .position(|row| row.0 == helper)
        .expect("registered scalar leaf") as u32
}

pub(crate) fn imports(types: &mut TypeSection, banked: bool) -> ImportSection {
    let mut imports = ImportSection::new();
    imports.import(
        "kagari",
        "memory",
        MemoryType {
            minimum: 1,
            maximum: None,
            shared: false,
            memory64: false,
            page_size_log2: None,
        },
    );
    imports.import(
        "kagari",
        "dispatch",
        TableType {
            element_type: RefType::FUNCREF,
            minimum: 0,
            maximum: None,
            table64: false,
            shared: false,
        },
    );
    for (_, name, ty) in IMPORTS {
        imports.import("kagari", name, EntityType::Function(types.len()));
        types.ty().function([ty; 2], [ty]);
    }
    if banked {
        imports.import(
            "kagari",
            "kagari_transfer",
            EntityType::Function(types.len()),
        );
        types.ty().function([ValType::I32; 3], [ValType::I32]);
    }
    imports
}

pub(crate) fn mem(offset: u64) -> MemArg {
    MemArg {
        offset,
        align: 2,
        target: Default::default(),
        ordering: None,
    }
}

pub(crate) fn word(offset: u64) -> MemArg {
    MemArg {
        align: 3,
        ..mem(offset)
    }
}

pub(crate) fn adapter(core: u32, body: &JitBody) -> Result<Function, Error> {
    // ctx, args, out, then the payload and control locals.
    let mut f = Function::new([(2, ValType::I64)]);
    let mut emit = |op| {
        f.instruction(&op);
    };
    emit(I::LocalGet(0));
    emit(I::LocalGet(2));
    for (i, &ty) in body.slots.iter().take(body.param_count).enumerate() {
        emit(I::LocalGet(1));
        emit(I::I64Load(word(i as u64 * 8)));
        if width(ty)? < 64 {
            emit(I::I32WrapI64);
        }
    }
    emit(I::Call(core));
    emit(I::LocalSet(4));
    emit(I::LocalSet(3));
    emit(I::LocalGet(4));
    emit(I::I32WrapI64);
    emit(I::I32Const(0));
    emit(I::I32LtS);
    emit(I::If(BlockType::Empty));
    emit(I::LocalGet(0));
    emit(I::LocalGet(3));
    emit(I::I64Store(word(TRAP_ORIGIN)));
    emit(I::LocalGet(4));
    emit(I::I64Const(32));
    emit(I::I64ShrU);
    emit(I::I32WrapI64);
    emit(I::Return);
    emit(I::End);
    if let Some(group) = body.group_result {
        if group.root {
            return Err(invalid("scalar entry with root result"));
        }
        emit(I::LocalGet(2));
        emit(I::I64Const(group.marker() as i64));
        emit(I::I64Store(word(group.words.width() as u64 * 8)));
    } else if body.blocks.iter().any(|b| {
        matches!(
            b.terminator,
            ScalarTerminator::Return {
                value: JitSlot::Scalar(_),
                ..
            }
        )
    }) {
        emit(I::LocalGet(2));
        emit(I::LocalGet(3));
        emit(I::I64Store(word(0)));
    }
    emit(I::LocalGet(0));
    emit(I::LocalGet(4));
    emit(I::I32WrapI64);
    emit(I::I32Const(call::PC_BIAS as i32));
    emit(I::I32Sub);
    emit(I::I32Store(mem(RETURN_PC)));
    emit(I::I32Const(JIT_STATUS_OK));
    emit(I::End);
    Ok(f)
}
