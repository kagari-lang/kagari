package dev.kagari;

import java.lang.foreign.Arena;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_BYTE;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/** One downcall's borrowed storage and handle pins. Never lends a heap address. */
final class Frame implements AutoCloseable {
    final Arena arena = Arena.ofShared();
    final MemorySegment err = arena.allocate(ADDRESS);
    final MemorySegment out = arena.allocate(C.KagariVal);
    private final ArrayList<Handle> pins = new ArrayList<>();

    MemorySegment pin(Handle h) {
        if (h == null) throw KagariException.argument("Missing handle");
        var p = h.pin();
        pins.add(h);
        return p;
    }

    MemorySegment token(Cancel cancel) { return cancel == null ? MemorySegment.NULL : pin(cancel); }

    MemorySegment pointer() { return out.get(ADDRESS, 0); }

    MemorySegment array(MemoryLayout layout, int length) {
        return length == 0 ? MemorySegment.NULL : arena.allocate(layout, length);
    }

    MemorySegment slice(String text) {
        if (!StandardCharsets.UTF_8.newEncoder().canEncode(text))
            throw KagariException.argument("Unpaired UTF-16 surrogate");
        return slice(text.getBytes(StandardCharsets.UTF_8));
    }

    MemorySegment slice(byte[] bytes) {
        var s = arena.allocate(C.KagariSlice);
        if (bytes.length != 0) s.set(ADDRESS, 0, arena.allocateFrom(JAVA_BYTE, bytes));
        s.set(JAVA_LONG, 8, bytes.length);
        return s;
    }

    static byte[] copy(MemorySegment slice) {
        int length = Math.toIntExact(slice.get(JAVA_LONG, 8));
        return length == 0 ? new byte[0] : slice.get(ADDRESS, 0).reinterpret(length).toArray(JAVA_BYTE);
    }

    static String text(MemorySegment slice) { return new String(copy(slice), StandardCharsets.UTF_8); }

    byte[] bytes() {
        var ptr = pointer();
        try { return copy(C.bytes_slice(arena, ptr)); }
        finally { C.bytes_free(ptr); }
    }

    String string() { return new String(bytes(), StandardCharsets.UTF_8); }

    void check(int status) {
        if (status == C.OK) return;
        var error = err.get(ADDRESS, 0);
        if (error.address() == 0) throw new KagariException(KagariException.Kind.of(status), "Kagari status " + status);
        err.set(ADDRESS, 0, MemorySegment.NULL);
        try {
            throw new KagariException(KagariException.Kind.of(C.error_kind(error)), text(C.error_message(arena, error)),
                    text(C.error_code(arena, error)), text(C.error_location(arena, error)),
                    text(C.error_conversion_stage(arena, error)), text(C.error_backtrace(arena, error)));
        } finally { C.error_free(error); }
    }

    @Override public void close() {
        for (var h : pins.reversed()) h.release();
        arena.close();
    }
}
