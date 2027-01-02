package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.util.Objects;
import java.util.function.Consumer;
import static java.lang.foreign.ValueLayout.JAVA_BYTE;
import static java.lang.foreign.ValueLayout.JAVA_DOUBLE;
import static java.lang.foreign.ValueLayout.JAVA_FLOAT;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;
import static java.lang.foreign.ValueLayout.JAVA_SHORT;
import static dev.kagari.Values.U8;
import static dev.kagari.Values.U16;
import static dev.kagari.Values.U32;
import static dev.kagari.Values.U64;

/** Zero-copy BX01 view. No MemorySegment escapes the visitor, including on failure. */
public final class NumericSlice {
    private final Type kind;
    private final boolean writable;
    private final Consumer<NumericSlice> visitor;
    private MemorySegment data;
    private Thread owner;
    private long length;

    NumericSlice(Type kind, boolean writable, Consumer<NumericSlice> visitor) {
        this.kind = kind;
        this.writable = writable;
        this.visitor = visitor;
    }

    private int visit(MemorySegment ignored, MemorySegment read, MemorySegment write, long count) {
        int width = switch (kind) {
            case I8, U8 -> 1;
            case I16, U16 -> 2;
            case I32, U32, F32 -> 4;
            case I64, U64, F64 -> 8;
            default -> throw KagariException.argument("Expected numeric array");
        };
        length = count;
        data = count == 0 ? MemorySegment.NULL : (writable ? write : read).reinterpret(Math.multiplyExact(count, width));
        owner = Thread.currentThread();
        try { visitor.accept(this); return C.OK; }
        finally { owner = null; data = null; }
    }

    public long length() {
        if (Thread.currentThread() != owner) throw KagariException.state("Expired or foreign slice");
        return length;
    }

    public Object get(long i) {
        Objects.checkIndex(i, length());
        return switch (kind) {
            case I8 -> data.getAtIndex(JAVA_BYTE, i);
            case U8 -> new U8(Byte.toUnsignedInt(data.getAtIndex(JAVA_BYTE, i)));
            case I16 -> data.getAtIndex(JAVA_SHORT, i);
            case U16 -> new U16(Short.toUnsignedInt(data.getAtIndex(JAVA_SHORT, i)));
            case I32 -> data.getAtIndex(JAVA_INT, i);
            case U32 -> new U32(Integer.toUnsignedLong(data.getAtIndex(JAVA_INT, i)));
            case I64 -> data.getAtIndex(JAVA_LONG, i);
            case U64 -> new U64(data.getAtIndex(JAVA_LONG, i));
            case F32 -> data.getAtIndex(JAVA_FLOAT, i);
            case F64 -> data.getAtIndex(JAVA_DOUBLE, i);
            default -> throw new AssertionError(kind);
        };
    }

    public void set(long i, Object v) {
        Objects.checkIndex(i, length());
        if (!writable) throw KagariException.state("Readonly slice");
        switch (kind) {
            case I8 -> data.setAtIndex(JAVA_BYTE, i, (Byte) v);
            case U8 -> data.setAtIndex(JAVA_BYTE, i, (byte) ((U8) v).value());
            case I16 -> data.setAtIndex(JAVA_SHORT, i, (Short) v);
            case U16 -> data.setAtIndex(JAVA_SHORT, i, (short) ((U16) v).value());
            case I32 -> data.setAtIndex(JAVA_INT, i, (Integer) v);
            case U32 -> data.setAtIndex(JAVA_INT, i, (int) ((U32) v).value());
            case I64 -> data.setAtIndex(JAVA_LONG, i, (Long) v);
            case U64 -> data.setAtIndex(JAVA_LONG, i, ((U64) v).bits());
            case F32 -> data.setAtIndex(JAVA_FLOAT, i, (Float) v);
            case F64 -> data.setAtIndex(JAVA_DOUBLE, i, (Double) v);
            default -> throw new AssertionError(kind);
        }
    }
}
