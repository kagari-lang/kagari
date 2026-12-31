//! Match the same single byte as the register segment. Matching the
//! nested Word payload separately can introduce a second indirect branch
//! on every ordinary instruction. No compiler-assigned niche is assumed.
use kagari_bytecode::word::{Opcode, read::Dispatch};
use std::mem;

// Derive each actual key, including the linked specializations. No wire
// discriminant or compiler-specific niche value is hardcoded by either dispatcher.
pub(super) const fn key(action: Dispatch) -> u8 {
    // SAFETY: Dispatch occupies one byte, fully used to distinguish its
    // variants and all Word values. Every bit pattern is valid for u8.
    unsafe { mem::transmute(action) }
}

macro_rules! keys {
    ($($name:ident = $action:ident),+ ; $($special:ident = $variant:ident),+ $(,)?) => {
        $(pub(super) const $name: u8 = key(Dispatch::Word(Opcode::$action));)+
        $(pub(super) const $special: u8 = key(Dispatch::$variant);)+
    };
}

keys! {
    LOAD_IMM_I = LoadImmI,
    LOAD_CONST = LoadConst,
    LOAD_CONST_WIDE = LoadConstWide,
    LOAD_STRING = LoadString,
    LOAD_STRING_WIDE = LoadStringWide,
    MOVE_SCALAR = MoveScalar,
    MOVE_TO_OUT_SCALAR = MoveToOutScalar,
    MOVE_REF = MoveRef,
    MOVE_TO_OUT_REF = MoveToOutRef,
    ADD_I32 = AddI32,
    ADD_I32_IMM = AddI32Imm,
    SUB_I32 = SubI32,
    SUB_I32_IMM = SubI32Imm,
    MUL_I32 = MulI32,
    MUL_I32_IMM = MulI32Imm,
    ADD_I64 = AddI64,
    SUB_I64 = SubI64,
    IDENTITY_EQ = IdentityEq,
    IDENTITY_NOT_EQ = IdentityNotEq,
    STRING_EQ = StringEq,
    STRING_NOT_EQ = StringNotEq,
    EQ_I32 = EqI32,
    LT_I32 = LtI32,
    LT_I64 = LtI64,
    REM_I32_IMM = RemI32Imm,
    NUMERIC_UNARY = NumericUnary,
    NUMERIC_CONVERT = NumericConvert,
    NUMERIC_BINARY = NumericBinary,
    NUMERIC_BINARY_IMM = NumericBinaryImm,
    JUMP = Jump,
    JUMP_LONG = JumpLong,
    JUMP_BACK = JumpBack,
    JUMP_BACK_LONG = JumpBackLong,
    JUMP_IF_TRUE = JumpIfTrue,
    JUMP_IF_TRUE_LONG = JumpIfTrueLong,
    JUMP_IF_FALSE = JumpIfFalse,
    JUMP_IF_FALSE_LONG = JumpIfFalseLong,
    JUMP_IF_EQ_I32 = JumpIfEqI32,
    JUMP_IF_LT_I32 = JumpIfLtI32,
    JUMP_IF_LT_I32_IMM = JumpIfLtI32Imm,
    FOR_LOOP_I32 = ForLoopI32,
    FOR_LOOP_I64 = ForLoopI64,
    FOR_LOOP_NE_I32 = ForLoopNeI32,
    FOR_LOOP_NE_I64 = ForLoopNeI64,
    SWITCH = Switch,
    CALL_DIRECT = CallDirect,
    CALL_INTERFACE = CallInterface,
    CALL_CLOSURE = CallClosure,
    RETURN_UNIT = ReturnUnit,
    RETURN_SCALAR = ReturnScalar,
    RETURN_REF = ReturnRef,
    CALL_NATIVE = CallNative,
    TRAP = Trap,
    GET_ENUM_PAYLOAD_REF = GetEnumPayloadRef,
    GET_STRUCT_FIELD_SCALAR = GetStructFieldScalar,
    GET_STRUCT_FIELD_REF = GetStructFieldRef,
    GET_ENUM_PAYLOAD_SCALAR = GetEnumPayloadScalar,
    SET_STRUCT_FIELD_SCALAR = SetStructFieldScalar,
    SET_STRUCT_FIELD_REF = SetStructFieldRef,
    ARRAY_GET_SCALAR = ArrayGetScalar,
    ARRAY_GET_REF = ArrayGetRef,
    ARRAY_SET_SCALAR = ArraySetScalar,
    ARRAY_SET_REF = ArraySetRef,
    ENUM_TAG = EnumTag,
    TEST_ENUM_VARIANT = TestEnumVariant;
    ADD_F64 = AddF64,
    MUL_F64 = MulF64,
    SUB_F64 = SubF64,
    DIV_F64 = DivF64,
    RANGE_BOUNDS = RangeBounds,
    RANGE_OPEN_SIGNED = RangeOpenSigned,
    RANGE_OPEN_UNSIGNED = RangeOpenUnsigned,
    RANGE_YIELD = RangeYield,
    COMPONENT_MOVE = ComponentMove,
    COMPONENT_STAGE = ComponentStage,
    COMPONENT_NATIVE = ComponentNative,
    ENUM_PORTABLE = EnumPortable,
    ENUM_TAG_ONLY = EnumTagOnly,
    ENUM_SCALAR = EnumScalar,
    ENUM_REF = EnumRef,
    SAFE_ENUM_REF = SafeEnumRef,
    SAFE_ENUM_PORTABLE = SafeEnumPortable,
    SAFE_SET_STRUCT_FIELD_REF = SafeSetStructFieldRef,
    SAFE_ARRAY_SET_REF = SafeArraySetRef,
    COMPONENT_SAFE_STORAGE = ComponentSafeStorage,
    COMPONENT_EFFECT = ComponentEffect,
    COMPONENT_WIDE_FIELD = ComponentWideField,
    COMPONENT_CLOSURE = ComponentClosure,
}
