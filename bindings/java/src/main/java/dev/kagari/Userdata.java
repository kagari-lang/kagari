package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicLong;

/** Opaque non-dereferenced IDs. Native ownership starts only on success. */
final class Userdata implements AutoCloseable {
    private static final ConcurrentHashMap<Long, Userdata> LIVE = new ConcurrentHashMap<>();
    private static final AtomicLong IDS = new AtomicLong();
    private static final class Dispatcher {
        void drop(MemorySegment id) {
            var entry = LIVE.remove(id.address());
            if (entry != null) entry.cleanup.run();
        }

        void wake(MemorySegment id) { ((Runnable) get(id)).run(); }
    }

    private static final Dispatcher DISPATCHER = new Dispatcher();
    static final MemorySegment DROP = Abi.stub(Abi.LIBRARY, DISPATCHER, "drop", C.KagariDropFn);
    static final MemorySegment WAKE = Abi.stub(Abi.LIBRARY, DISPATCHER, "wake", C.KagariWakeFn);
    private final Object value;
    private final Runnable cleanup;
    final MemorySegment id;
    private boolean transferred;

    Userdata(Object value) { this(value, () -> {}); }

    Userdata(Object value, Runnable cleanup) {
        this.value = value;
        this.cleanup = cleanup;
        id = MemorySegment.ofAddress(IDS.updateAndGet(Math::incrementExact));
        LIVE.put(id.address(), this);
    }

    static Object get(MemorySegment id) { return id.address() == 0 ? null : LIVE.get(id.address()).value; }

    static int liveCount() { return LIVE.size(); }

    void transfer() { transferred = true; }

    @Override public void close() { if (!transferred) DISPATCHER.drop(id); }
}
