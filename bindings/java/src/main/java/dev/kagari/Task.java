package dev.kagari;

import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.JAVA_BOOLEAN;

/** Actor-local observation handle. Closing discards observation, not execution. */
public final class Task implements AutoCloseable {
    private final Actor actor;
    private MemorySegment ptr;

    Task(Actor actor, MemorySegment ptr) { this.actor = actor; this.ptr = ptr; }

    private MemorySegment live() {
        if (ptr == null) throw KagariException.state("Task discarded or taken");
        return ptr;
    }

    public boolean poll() {
        return actor.enter(f -> {
            f.check(C.task_poll(actor.rt, live(), f.out, f.err));
            return f.out.get(JAVA_BOOLEAN, 0);
        });
    }

    public void cancel() {
        actor.enter(f -> {
            f.check(C.task_cancel(actor.rt, live(), f.err));
            return null;
        });
    }

    public Object takeResult() {
        return actor.enter(f -> {
            int status = C.task_take_result(actor.rt, live(), f.out, f.err);
            if (status != C.ERR_INVALID_STATE) ptr = null;
            f.check(status);
            return Values.read(f.out, actor);
        });
    }

    @Override public void close() {
        synchronized (actor) {
            if (ptr == null || actor.disposed()) return;
            actor.enter(f -> {
                C.task_free(actor.rt, ptr);
                ptr = null;
                return null;
            });
        }
    }
}
