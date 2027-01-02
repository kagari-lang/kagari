package dev.kagari;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.util.IdentityHashMap;
import java.util.Objects;
import java.util.function.BiConsumer;
import java.util.function.BiFunction;
import java.util.function.Consumer;
import java.util.function.Function;
import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_INT;

/** Payloads must be movable across actor threads. Getters, preparation and
 * shared methods must not mutate the receiver. All adapters are non-reentrant. */
public final class Host {
    private Host() {}

    private static final IdentityHashMap<Object, Boolean> LOANS = new IdentityHashMap<>();

    static Userdata lend(Object value) {
        Objects.requireNonNull(value);
        synchronized (LOANS) {
            if (LOANS.put(value, true) != null) throw KagariException.state("Payload already lent");
        }
        return new Userdata(value, () -> { synchronized (LOANS) { LOANS.remove(value); } });
    }

    private static Object receiver(MemorySegment id) {
        Actor.current().healthy();
        return Userdata.get(id);
    }

    public enum Access { SHARED, UNIQUE }

    /** Prepare returns owned change state. Commit must not throw. Drop runs
     * exactly once after commit or abandonment, including cancellation. */
    public record Field(String name, Type type, Function<Object, Object> get,
                        BiFunction<Object, Object, Object> prepare, BiConsumer<Object, Object> commit,
                        Consumer<Object> drop) {
        public Field {
            Objects.requireNonNull(get);
            if ((prepare == null) != (commit == null) || (prepare == null && drop != null))
                throw KagariException.argument("Writable fields require prepare and commit");
        }

        public Field(String name, Type type, Function<Object, Object> get) { this(name, type, get, null, null, null); }

        void encode(Frame f, Arena arena, MemorySegment desc) {
            desc.copyFrom(f.slice(name));
            desc.set(JAVA_INT, 16, type.tag);
            desc.set(ADDRESS, 24, Abi.stub(arena, this, "read", C.KagariHostGetFn));
            if (prepare != null) {
                desc.set(ADDRESS, 32, Abi.stub(arena, this, "stage", C.KagariHostPrepareFn));
                desc.set(ADDRESS, 40, Abi.stub(arena, this, "apply", C.KagariHostCommitFn));
                desc.set(ADDRESS, 48, Userdata.DROP);
            }
        }

        private int read(MemorySegment id, MemorySegment out) {
            Values.write(out.reinterpret(24), get.apply(receiver(id)), null);
            return C.OK;
        }

        private int stage(MemorySegment id, MemorySegment value, MemorySegment out) {
            Object state = prepare.apply(receiver(id), Values.read(value, null));
            try (var change = new Userdata(state, () -> { if (drop != null) drop.accept(state); })) {
                out.reinterpret(ADDRESS.byteSize()).set(ADDRESS, 0, change.id);
                change.transfer();
            }
            return C.OK;
        }

        private void apply(MemorySegment id, MemorySegment change) {
            try { commit.accept(receiver(id), Userdata.get(change)); }
            catch (Throwable ex) {
                // A void commit has no failure channel. Never report success or
                // let this actor execute again after a potentially partial write.
                Actor.current().failCommit(ex);
            }
        }
    }

    public record Method(String name, Signature signature, Access access, BiFunction<Object, Object[], Object> invoke) {
        public Method {
            Objects.requireNonNull(access);
            Objects.requireNonNull(invoke);
        }

        void encode(Frame f, Arena arena, MemorySegment desc) {
            desc.asSlice(16).copyFrom(f.slice(name));
            desc.asSlice(32).copyFrom(signature.encode(f));
            desc.set(JAVA_INT, 56, access == Access.SHARED ? C.HOST_SHARED : C.HOST_UNIQUE);
            desc.set(ADDRESS, 64, Abi.stub(arena, this, "call", C.KagariHostMethodFn));
        }

        private int call(MemorySegment id, MemorySegment args, long count, MemorySegment out) {
            var result = invoke.apply(receiver(id), Values.snapshot(args, count, null));
            Values.write(out.reinterpret(24), result, null);
            return C.OK;
        }
    }
}
