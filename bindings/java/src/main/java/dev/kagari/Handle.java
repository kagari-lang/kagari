package dev.kagari;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.util.ArrayList;
import java.util.function.Consumer;

/** Close rejects new borrows immediately; destruction waits for in-flight calls,
 * including callbacks closing their own Func or triggering a shared Cancel. */
abstract class Handle implements AutoCloseable {
    private final Consumer<MemorySegment> free;
    private MemorySegment ptr;
    private int pins;
    private boolean closed;
    final Adapters adapters;

    Handle(MemorySegment ptr, Consumer<MemorySegment> free) { this(ptr, free, null); }

    Handle(MemorySegment ptr, Consumer<MemorySegment> free, Adapters adapters) {
        if (ptr.address() == 0) throw KagariException.state("Native handle creation failed");
        this.ptr = ptr;
        this.free = free;
        this.adapters = adapters;
        if (adapters != null) adapters.retain();
    }

    final synchronized MemorySegment pin() {
        if (closed) throw KagariException.state("Closed " + getClass().getSimpleName());
        pins++;
        return ptr;
    }

    final synchronized void release() {
        if (--pins == 0 && closed) dispose();
    }

    // Native build, publish and add_module consume even on failure. The frame
    // still pins Java adapter ownership until the successor has acquired it.
    final synchronized MemorySegment consume(Frame frame) {
        if (pins != 0) throw KagariException.state("Handle in use");
        var result = frame.pin(this);
        closed = true;
        ptr = MemorySegment.NULL;
        return result;
    }

    @Override public final synchronized void close() {
        if (closed) return;
        closed = true;
        if (pins == 0) dispose();
    }

    private void dispose() {
        try {
            if (ptr.address() != 0) free.accept(ptr);
        } finally {
            if (adapters != null) adapters.release();
        }
    }

    // Host field/method descriptors have no userdata destructor. Their arenas
    // follow the installation's owners rather than an individual engine handle.
    static final class Adapters {
        final Arena arena = Arena.ofShared();
        private final ArrayList<Adapters> modules = new ArrayList<>();
        private int refs;

        synchronized void add(Adapters module) {
            modules.add(module);
            module.retain();
        }

        synchronized void retain() { refs++; }

        synchronized void release() {
            if (--refs == 0) {
                arena.close();
                modules.forEach(Adapters::release);
            }
        }
    }
}
