package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.util.Objects;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.function.Consumer;
import java.util.function.Function;
import static java.lang.foreign.ValueLayout.JAVA_BOOLEAN;
import static java.lang.foreign.ValueLayout.JAVA_INT;

/** A serialized, thread-migratable runtime. Nested entry is legal only via Context. */
public final class Actor implements AutoCloseable {
    public record Entry(Object value, boolean scriptError) {}

    public enum Drive { IDLE, RUNNABLE, WAITING }

    public static final class Registration extends Handle {
        Registration(MemorySegment ptr) { super(ptr, C::registered_host_free); }
    }

    private static final ThreadLocal<Actor> CURRENT = new ThreadLocal<>();
    private final Handle.Adapters adapters;
    final MemorySegment rt;
    private boolean busy, closed;
    private KagariException poison;
    private Driver driver;

    Actor(MemorySegment rt, Handle.Adapters adapters) {
        this.rt = rt;
        this.adapters = adapters;
        adapters.retain();
    }

    static Actor current() { return Objects.requireNonNull(CURRENT.get()); }

    void failCommit(Throwable cause) {
        poison = new KagariException(KagariException.Kind.HOST_CALLBACK, "Infallible Host commit threw");
        poison.initCause(cause);
    }

    void healthy() { if (poison != null) throw poison; }

    synchronized <T> T enter(Function<Frame, T> action) {
        if (closed || busy) throw KagariException.state("Actor closed or busy");
        healthy();
        var previous = CURRENT.get();
        CURRENT.set(this);
        busy = true;
        try (var f = new Frame()) {
            var result = action.apply(f);
            healthy();
            return result;
        } catch (KagariException ex) {
            if (ex.kind == KagariException.Kind.PANIC) poison = ex;
            throw ex;
        } finally {
            busy = false;
            if (previous == null) CURRENT.remove(); else CURRENT.set(previous);
        }
    }

    @Override public void close() {
        Driver stopped;
        synchronized (this) {
            if (closed) return;
            if (busy) throw KagariException.state("Actor busy");
            closed = true;
            stopped = driver;
            driver = null;
            try { C.runtime_free(rt); }
            finally { adapters.release(); }
        }
        if (stopped != null) stopped.stop();
    }

    public void setActorData(Object data) {
        enter(f -> {
            try (var box = new Userdata(data)) {
                f.check(C.runtime_set_actor_data(rt, box.id, Userdata.DROP, f.err));
                box.transfer();
                return null;
            }
        });
    }

    public Entry runEntry(Cancel cancel) {
        return enter(f -> {
            var failed = f.arena.allocate(JAVA_BOOLEAN);
            f.check(C.runtime_run_entry(rt, f.token(cancel), f.out, failed, f.err));
            return new Entry(Values.read(f.out, this), failed.get(JAVA_BOOLEAN, 0));
        });
    }

    public Object call(Func fn, Object... args) { return call(null, fn, args); }

    public Object call(Cancel cancel, Func fn, Object... args) {
        return enter(f -> {
            f.check(C.runtime_call(rt, f.pin(fn), Values.arguments(f, this, args), args.length, f.token(cancel), f.out, f.err));
            return Values.read(f.out, this);
        });
    }

    public Object callCallback(Cancel cancel, Root callback, Object... args) {
        return enter(f -> {
            f.check(C.runtime_call_callback(rt, callback.encode(f, this), Values.arguments(f, this, args),
                    args.length, f.token(cancel), f.out, f.err));
            return Values.read(f.out, this);
        });
    }

    public Root newString(String text) {
        return enter(f -> {
            f.check(C.string_new(rt, f.slice(text), f.out, f.err));
            return new Root(this, C.VAL_ROOT, f.out);
        });
    }

    public String copyString(Root root) {
        return enter(f -> {
            f.check(C.string_copy(rt, root.encode(f, this), f.out, f.err));
            return f.string();
        });
    }

    public Root copy(Root root) {
        return enter(f -> {
            f.check(C.root_clone(rt, root.encode(f, this), f.out, f.err));
            return new Root(this, root.tag, f.out);
        });
    }

    synchronized void drop(Root root) {
        if (closed || root.closed || poison != null) return;
        enter(f -> {
            f.check(C.root_drop(rt, root.encode(f, this)));
            root.closed = true;
            return null;
        });
    }

    public Object field(Root root, String name) {
        return enter(f -> {
            f.check(C.struct_get_field(rt, root.encode(f, this), f.slice(name), f.out, f.err));
            return Values.read(f.out, this);
        });
    }

    public void withSlice(Root root, Type kind, boolean writable, Consumer<NumericSlice> visit) {
        enter(f -> {
            var visitor = new NumericSlice(kind, writable, visit);
            var stub = Abi.stub(f.arena, visitor, "visit", C.KagariArrayVisitor);
            f.check(C.array_with_slice(rt, root.encode(f, this), kind.tag, writable, stub, MemorySegment.NULL, f.err));
            return null;
        });
    }

    /** Exclusive ownership transfers until removeHost or actor shutdown. Closing
     * the token only releases the right to revoke; it does not remove the object. */
    public Registration registerHost(Program.HostType type, Object payload) {
        return enter(f -> {
            try (var data = Host.lend(payload)) {
                f.check(C.runtime_register_host(rt, f.pin(type), data.id, Userdata.DROP, f.out, f.err));
                data.transfer();
                return new Registration(f.pointer());
            }
        });
    }

    public void removeHost(Registration token) {
        enter(f -> {
            f.check(C.runtime_remove_host(rt, f.pin(token), f.err));
            return null;
        });
    }

    public Root rootHost(Registration token) {
        return enter(f -> {
            f.check(C.runtime_root_host(rt, f.pin(token), f.out, f.err));
            return new Root(this, C.VAL_HOST_OBJ, f.out);
        });
    }

    public Object callScoped(Cancel cancel, Func fn, Program.HostType type, Object payload, Object... args) {
        return enter(f -> {
            try (var data = Host.lend(payload)) {
                f.check(C.runtime_call_scoped(rt, f.pin(fn), f.pin(type), data.id, Values.arguments(f, this, args),
                        args.length, f.token(cancel), f.out, f.err));
                return Values.read(f.out, this);
            }
        });
    }

    public Task submit(Cancel admission, Func fn, Object... args) {
        return enter(f -> {
            f.check(C.runtime_submit(rt, f.pin(fn), Values.arguments(f, this, args), args.length,
                    f.token(admission), f.out, f.err));
            return new Task(this, f.pointer());
        });
    }

    public Drive driveReady() {
        return enter(f -> {
            f.check(C.runtime_drive_ready(rt, f.out, f.err));
            return switch (f.out.get(JAVA_INT, 0)) {
                case C.DRIVE_IDLE -> Drive.IDLE;
                case C.DRIVE_RUNNABLE -> Drive.RUNNABLE;
                case C.DRIVE_WAITING -> Drive.WAITING;
                default -> throw new LinkageError("Unknown drive state");
            };
        });
    }

    /** One-shot; may fire immediately. Only schedule a drive, never drive inline. */
    public synchronized void setWaker(Runnable wake) {
        if (driver != null) throw KagariException.state("Future driver owns the waker");
        arm(wake);
    }

    void arm(Runnable wake) {
        enter(f -> {
            try (var data = new Userdata(Objects.requireNonNull(wake))) {
                f.check(C.runtime_set_waker(rt, Userdata.WAKE, data.id, Userdata.DROP, f.err));
                data.transfer();
                return null;
            }
        });
    }

    /** Admit now; one executor owns driving all outstanding futures on this actor. */
    public synchronized CompletableFuture<Object> callAsync(Executor executor, Cancel admission, Func fn, Object... args) {
        Objects.requireNonNull(executor);
        if (driver != null && driver.executor != executor) throw KagariException.state("Different actor executor");
        Task task = submit(admission, fn, args);
        if (driver == null) driver = new Driver(this, executor);
        return driver.observe(task);
    }

    void detach(Driver d) { if (driver == d) driver = null; }

    boolean disposed() { return closed || poison != null; }
}
