package dev.kagari;

import java.lang.foreign.MemorySegment;

/** Borrowed synchronous callback context; usable only on the invoking thread. */
public final class Context {
    private final Thread thread = Thread.currentThread();
    private final Actor actor = Actor.current();
    private final MemorySegment ptr;
    private boolean expired;

    Context(MemorySegment ptr) { this.ptr = ptr; }

    void invalidate() { expired = true; }

    private MemorySegment live() {
        if (thread != Thread.currentThread() || expired || actor != Actor.current())
            throw KagariException.state("Expired or foreign context");
        return ptr;
    }

    public Object actorData() { return Userdata.get(C.ctx_actor_data(live())); }

    public boolean isCancelled() { return C.ctx_is_cancelled(live()); }

    public void setError(String message) {
        try (var f = new Frame()) { f.check(C.ctx_set_error(live(), f.slice(message))); }
    }

    public Root newString(String text) {
        try (var f = new Frame()) {
            f.check(C.ctx_string_new(live(), f.slice(text), f.out, f.err));
            return new Root(this, C.VAL_ROOT, f.out);
        }
    }

    public String copyString(Root root) {
        try (var f = new Frame()) {
            f.check(C.ctx_string_copy(live(), root.encode(f, this), f.out, f.err));
            return f.string();
        }
    }

    public Root retain(Root root) {
        try (var f = new Frame()) {
            f.check(C.ctx_root_retain(live(), root.encode(f, this), f.out, f.err));
            return new Root(actor, root.tag, f.out);
        }
    }

    public Object callCallback(Root callback, Object... args) {
        try (var f = new Frame()) {
            f.check(C.ctx_call_callback(live(), callback.encode(f, this), Values.arguments(f, this, args),
                    args.length, f.out, f.err));
            return Values.read(f.out, this);
        }
    }
}
