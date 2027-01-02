package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.util.List;
import java.util.Objects;
import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

public record Signature(Type result, List<Type> parameters) {
    public Signature {
        Objects.requireNonNull(result);
        parameters = List.copyOf(parameters);
    }

    public Signature(Type result, Type... parameters) { this(result, List.of(parameters)); }

    MemorySegment encode(Frame f) {
        var sig = f.arena.allocate(C.KagariSignatureDesc);
        var params = f.array(JAVA_INT, parameters.size());
        for (int i = 0; i < parameters.size(); i++) params.setAtIndex(JAVA_INT, i, parameters.get(i).tag);
        sig.set(ADDRESS, 0, params);
        sig.set(JAVA_LONG, 8, parameters.size());
        sig.set(JAVA_INT, 16, result.tag);
        return sig;
    }
}
