package dev.kagari;

import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.JAVA_INT;

/** An independent retained worker reference. Last close without a reply cancels. */
public final class Completer extends Handle {
    public enum Outcome { ACCEPTED, ALREADY_COMPLETED, RETIRED }

    private final MemorySegment token;

    private Completer(MemorySegment ptr, MemorySegment token) {
        super(ptr, p -> {
            C.completer_release(p);
            C.cancel_free(token);
        });
        this.token = token;
    }

    static Completer acquire(MemorySegment ptr, MemorySegment token) {
        var retained = C.completer_retain(ptr);
        if (retained.address() == 0) throw KagariException.state("Cannot retain completer");
        var copy = C.cancel_clone(token);
        if (copy.address() == 0) {
            C.completer_release(retained);
            throw KagariException.state("Cannot clone producer token");
        }
        return new Completer(retained, copy);
    }

    public Completer retain() {
        try (var f = new Frame()) { return acquire(f.pin(this), token); }
    }

    public boolean isCancelled() {
        try (var f = new Frame()) {
            f.pin(this);
            return C.cancel_is_cancelled(token);
        }
    }

    public Outcome resolve(Object value) {
        try (var f = new Frame()) {
            if (value instanceof String text) {
                f.check(C.completer_resolve_bytes(f.pin(this), f.slice(text), f.out, f.err));
            } else {
                var scalar = f.arena.allocate(C.KagariVal);
                Values.write(scalar, value, null);
                f.check(C.completer_resolve_val(f.pin(this), scalar, f.out, f.err));
            }
            return outcome(f);
        }
    }

    public Outcome reject(String message) {
        try (var f = new Frame()) {
            f.check(C.completer_reject(f.pin(this), f.slice(message), f.out, f.err));
            return outcome(f);
        }
    }

    public Outcome cancel() {
        try (var f = new Frame()) {
            f.check(C.completer_cancel(f.pin(this), f.out, f.err));
            return outcome(f);
        }
    }

    private static Outcome outcome(Frame f) {
        return switch (f.out.get(JAVA_INT, 0)) {
            case C.COMPLETE_ACCEPTED -> Outcome.ACCEPTED;
            case C.COMPLETE_ALREADY_COMPLETED -> Outcome.ALREADY_COMPLETED;
            case C.COMPLETE_RETIRED -> Outcome.RETIRED;
            default -> throw new LinkageError("Unknown completion outcome");
        };
    }
}
