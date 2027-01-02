package dev.kagari;

import java.lang.foreign.MemorySegment;

public final class Func extends Handle {
    Func(MemorySegment ptr, Adapters adapters) { super(ptr, C::func_free, adapters); }

    public Signature signature() {
        try (var f = new Frame()) {
            var ptr = f.pin(this);
            var params = new Type[Math.toIntExact(C.func_param_count(ptr))];
            for (int i = 0; i < params.length; i++) params[i] = Type.of(C.func_param_type(ptr, i));
            return new Signature(Type.of(C.func_return_type(ptr)), params);
        }
    }
}
