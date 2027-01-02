package dev.kagari;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.util.Objects;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletionStage;
import java.util.function.Function;
import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/** Installed callbacks must be safe for concurrent invocation on different actors. */
public final class ModuleBuilder extends Handle {
    @FunctionalInterface public interface Sync {
        Object invoke(Context context, Object[] arguments) throws Exception;
    }

    @FunctionalInterface public interface Pending {
        /** Retain a separate completer per worker before returning. */
        void start(Object[] snapshot, Completer completion) throws Exception;
    }

    public ModuleBuilder(String path) { super(create(path), C::module_builder_free, new Adapters()); }

    private static MemorySegment create(String path) {
        try (var f = new Frame()) { return C.module_builder_new(f.slice(path)); }
    }

    public ModuleBuilder function(String name, Signature signature, Sync fn, Signature... callbacks) {
        return add(name, signature, new Provider(Objects.requireNonNull(fn), null), callbacks);
    }

    public ModuleBuilder pending(String name, Signature signature, Pending fn) {
        return add(name, signature, new Provider(null, Objects.requireNonNull(fn)), new Signature[0]);
    }

    /** Adapt a nonblocking CompletionStage factory. A worker never touches actor memory. */
    public ModuleBuilder async(String name, Signature signature, Function<Object[], ? extends CompletionStage<?>> start) {
        return pending(name, signature, (args, done) -> {
            var stage = start.apply(args);
            var worker = done.retain();
            try {
                stage.whenComplete((value, error) -> {
                    try (worker) {
                        if (error instanceof CancellationException) worker.cancel();
                        else if (error != null) worker.reject(error.toString());
                        else {
                            try { worker.resolve(value); }
                            catch (KagariException ex) {
                                // Invalid replies leave the endpoint unclaimed. A completed
                                // stage cannot retry, so report the conversion failure.
                                if (ex.kind != KagariException.Kind.INVALID_ARGUMENT) throw ex;
                                worker.reject(ex.getMessage());
                            }
                        }
                    }
                });
            } catch (Throwable failure) {
                worker.close();
                throw failure;
            }
        });
    }

    private synchronized ModuleBuilder add(String name, Signature signature, Provider provider, Signature[] callbacks) {
        var arena = Arena.ofShared();
        try (var data = new Userdata(provider, arena::close); var f = new Frame()) {
            var desc = f.arena.allocate(C.KagariFnDesc);
            desc.copyFrom(f.slice(name));
            desc.asSlice(16).copyFrom(signature.encode(f));
            desc.set(JAVA_INT, 40, C.EFFECT_CONTEXT);
            var signatures = f.array(C.KagariSignatureDesc, callbacks.length);
            for (int i = 0; i < callbacks.length; i++)
                signatures.asSlice(i * C.KagariSignatureDesc.byteSize()).copyFrom(callbacks[i].encode(f));
            desc.set(ADDRESS, 48, signatures);
            desc.set(JAVA_LONG, 56, callbacks.length);
            if (provider.sync != null) {
                var cb = Abi.stub(arena, provider, "invoke", C.KagariHostFn);
                f.check(C.module_add_fn(f.pin(this), desc, cb, data.id, Userdata.DROP, f.err));
            } else {
                var cb = Abi.stub(arena, provider, "start", C.KagariAsyncHostFn);
                f.check(C.module_add_pending_fn(f.pin(this), desc, cb, data.id, Userdata.DROP, f.err));
            }
            data.transfer();
            return this;
        }
    }

    public synchronized ModuleBuilder hostType(String name, Host.Field... fields) {
        try (var f = new Frame()) {
            var ptr = f.pin(this);
            var desc = f.arena.allocate(C.KagariHostTypeDesc);
            desc.copyFrom(f.slice(name));
            var array = f.array(C.KagariFieldDesc, fields.length);
            for (int i = 0; i < fields.length; i++)
                fields[i].encode(f, adapters.arena, array.asSlice(i * C.KagariFieldDesc.byteSize(), C.KagariFieldDesc));
            desc.set(ADDRESS, 16, array);
            desc.set(JAVA_LONG, 24, fields.length);
            f.check(C.module_add_host_type(ptr, desc, f.err));
            return this;
        }
    }

    public synchronized ModuleBuilder hostMethod(String receiver, Host.Method method) {
        try (var f = new Frame()) {
            var ptr = f.pin(this);
            var desc = f.arena.allocate(C.KagariHostMethodDesc);
            desc.copyFrom(f.slice(receiver));
            method.encode(f, adapters.arena, desc);
            f.check(C.module_add_host_method(ptr, desc, f.err));
            return this;
        }
    }

    private record Provider(Sync sync, Pending pending) {
        int invoke(MemorySegment id, MemorySegment ptr, MemorySegment args, long count,
                   MemorySegment out, MemorySegment err) {
            var ctx = new Context(ptr);
            try {
                Object result = sync.invoke(ctx, Values.snapshot(args, count, ctx));
                Values.write(out.reinterpret(24), result, ctx);
                return C.OK;
            } catch (Throwable failure) {
                ctx.setError(failure.toString());
                return C.ERR_HOST_CALLBACK;
            } finally { ctx.invalidate(); }
        }

        int start(MemorySegment id, MemorySegment args, long count, MemorySegment cancel,
                  MemorySegment completion, MemorySegment err) throws Exception {
            try (var done = Completer.acquire(completion, cancel)) {
                pending.start(Values.snapshot(args, count, null), done);
                return C.OK;
            }
        }
    }
}
