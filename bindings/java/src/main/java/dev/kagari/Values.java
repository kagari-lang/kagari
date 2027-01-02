package dev.kagari;

import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.JAVA_DOUBLE;
import static java.lang.foreign.ValueLayout.JAVA_FLOAT;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/** Signed integers, Bool and floats use their exact Java boxed types. */
public final class Values {
    private Values() {}

    public enum Unit { INSTANCE }

    public record U8(int value) {
        public U8 { range(value, 255); }
    }

    public record U16(int value) {
        public U16 { range(value, 65535); }
    }

    public record U32(long value) {
        public U32 { range(value, 0xffff_ffffL); }
    }

    /** All bit patterns are valid, including the unsigned upper half. */
    public record U64(long bits) {
        @Override public String toString() { return Long.toUnsignedString(bits); }
    }

    public record Char(int scalar) {
        public Char {
            range(scalar, Character.MAX_CODE_POINT);
            if (scalar >= 0xd800 && scalar <= 0xdfff) throw KagariException.argument("Surrogate is not a scalar");
        }
    }

    private static void range(long n, long max) {
        if (n < 0 || n > max) throw KagariException.argument("Out of range: " + n);
    }

    static void write(MemorySegment v, Object value, Object owner) {
        v.fill((byte) 0);
        int tag = switch (value) {
            case Unit u -> C.VAL_UNIT;
            case Boolean b -> integer(v, C.VAL_BOOL, b ? 1 : 0);
            case Char c -> integer(v, C.VAL_CHAR, c.scalar);
            case Byte n -> integer(v, C.VAL_I8, n);
            case Short n -> integer(v, C.VAL_I16, n);
            case Integer n -> integer(v, C.VAL_I32, n);
            case Long n -> integer(v, C.VAL_I64, n);
            case U8 n -> integer(v, C.VAL_U8, n.value);
            case U16 n -> integer(v, C.VAL_U16, n.value);
            case U32 n -> integer(v, C.VAL_U32, n.value);
            case U64 n -> integer(v, C.VAL_U64, n.bits);
            case Float n -> { v.set(JAVA_FLOAT, 8, n); yield C.VAL_F32; }
            case Double n -> { v.set(JAVA_DOUBLE, 8, n); yield C.VAL_F64; }
            case Root root -> {
                if (owner == null) throw KagariException.argument("Not a detached scalar");
                root.write(v.asSlice(8), owner);
                yield root.tag;
            }
            case null, default -> throw KagariException.argument("Expected an exact-width value or a root");
        };
        v.set(JAVA_INT, 0, tag);
    }

    private static int integer(MemorySegment v, int tag, long n) {
        v.set(JAVA_LONG, 8, n);
        return tag;
    }

    static Object read(MemorySegment v, Object owner) {
        int tag = v.get(JAVA_INT, 0);
        return switch (tag) {
            case C.VAL_UNIT -> Unit.INSTANCE;
            case C.VAL_BOOL -> v.get(JAVA_LONG, 8) != 0;
            case C.VAL_CHAR -> new Char((int) v.get(JAVA_LONG, 8));
            case C.VAL_I8 -> (byte) v.get(JAVA_LONG, 8);
            case C.VAL_I16 -> (short) v.get(JAVA_LONG, 8);
            case C.VAL_I32 -> (int) v.get(JAVA_LONG, 8);
            case C.VAL_I64 -> v.get(JAVA_LONG, 8);
            case C.VAL_U8 -> new U8((int) v.get(JAVA_LONG, 8));
            case C.VAL_U16 -> new U16((int) v.get(JAVA_LONG, 8));
            case C.VAL_U32 -> new U32(v.get(JAVA_LONG, 8));
            case C.VAL_U64 -> new U64(v.get(JAVA_LONG, 8));
            case C.VAL_F32 -> v.get(JAVA_FLOAT, 8);
            case C.VAL_F64 -> v.get(JAVA_DOUBLE, 8);
            case C.VAL_ROOT, C.VAL_HOST_OBJ, C.VAL_CALLBACK -> new Root(owner, tag, v.asSlice(8));
            case C.VAL_BYTES -> Frame.text(v.asSlice(8));
            default -> throw new LinkageError("Unknown value tag " + tag);
        };
    }

    static MemorySegment arguments(Frame frame, Object owner, Object[] args) {
        var data = frame.array(C.KagariVal, args.length);
        for (int i = 0; i < args.length; i++) write(data.asSlice(i * 24L, C.KagariVal), args[i], owner);
        return data;
    }

    static Object[] snapshot(MemorySegment ptr, long count, Context ctx) {
        var args = new Object[Math.toIntExact(count)];
        if (count != 0) {
            var data = ptr.reinterpret(count * 24);
            for (int i = 0; i < count; i++) args[i] = read(data.asSlice(i * 24L, C.KagariVal), ctx);
        }
        return args;
    }
}
