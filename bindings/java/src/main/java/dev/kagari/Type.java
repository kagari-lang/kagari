package dev.kagari;

/** Exact descriptor types. STRUCT, ARRAY and STRING use the same root carrier. */
public enum Type {
    UNIT(C.VAL_UNIT), BOOL(C.VAL_BOOL), CHAR(C.VAL_CHAR),
    I8(C.VAL_I8), I16(C.VAL_I16), I32(C.VAL_I32), I64(C.VAL_I64),
    U8(C.VAL_U8), U16(C.VAL_U16), U32(C.VAL_U32), U64(C.VAL_U64),
    F32(C.VAL_F32), F64(C.VAL_F64), STRING(C.TYPE_STRING), STRUCT(C.TYPE_STRUCT),
    ARRAY(C.TYPE_ARRAY), HOST(C.VAL_HOST_OBJ), CALLBACK(C.VAL_CALLBACK);

    final int tag;
    Type(int tag) { this.tag = tag; }

    static Type of(int tag) {
        for (var type : values()) if (type.tag == tag) return type;
        throw new LinkageError("Unknown signature tag " + tag);
    }
}
