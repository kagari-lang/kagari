package dev.kagari;

import java.lang.foreign.MemorySegment;

public final class Cancel extends Handle {
    public Cancel() { this(C.cancel_new()); }

    Cancel(MemorySegment ptr) { super(ptr, C::cancel_free); }

    public Cancel copy() {
        try (var f = new Frame()) { return new Cancel(C.cancel_clone(f.pin(this))); }
    }

    public void trigger() {
        try (var f = new Frame()) { C.cancel_trigger(f.pin(this)); }
    }

    public boolean isCancelled() {
        try (var f = new Frame()) { return C.cancel_is_cancelled(f.pin(this)); }
    }
}
