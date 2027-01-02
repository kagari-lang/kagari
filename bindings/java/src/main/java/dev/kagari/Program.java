package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.util.List;
import java.util.Optional;
import static java.lang.foreign.MemorySegment.NULL;
import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

public final class Program extends Handle {
    public enum Mode {
        SYNC(C.CALL_SYNC), SCOPED(C.CALL_SCOPED), ASYNC(C.CALL_ASYNC);
        final int code;
        Mode(int code) { this.code = code; }
    }

    public static final class PreparedUpdate extends Handle {
        private PreparedUpdate(MemorySegment ptr, Adapters adapters) { super(ptr, C::prepared_update_free, adapters); }
    }

    public static final class HostType extends Handle {
        private HostType(MemorySegment ptr, Adapters adapters) { super(ptr, C::host_type_id_free, adapters); }
    }

    Program(MemorySegment ptr, Adapters adapters) { super(ptr, C::program_free, adapters); }

    public Program copy() {
        try (var f = new Frame()) { return new Program(C.program_clone(f.pin(this)), adapters); }
    }

    public Optional<byte[]> patchPredecessor() {
        try (var f = new Frame()) {
            f.check(C.program_patch_predecessor(f.pin(this), f.out, f.err));
            return f.pointer().address() == 0 ? Optional.empty() : Optional.of(f.bytes());
        }
    }

    public PreparedUpdate preparePatch(byte[] patch, Cancel cancel, ModuleIdentity... owners) {
        try (var f = new Frame()) {
            var ids = f.array(C.KagariModuleIdentity, owners.length);
            for (int i = 0; i < owners.length; i++) {
                var id = ids.asSlice(i * C.KagariModuleIdentity.byteSize(), C.KagariModuleIdentity);
                id.copyFrom(f.slice(owners[i].packageId()));
                List<String> segments = owners[i].segments();
                var parts = f.array(C.KagariSlice, segments.size());
                for (int j = 0; j < segments.size(); j++) parts.asSlice(j * 16L, C.KagariSlice).copyFrom(f.slice(segments.get(j)));
                id.set(ADDRESS, 16, parts);
                id.set(JAVA_LONG, 24, segments.size());
            }
            f.check(C.program_prepare_patch(f.pin(this), f.slice(patch), ids, owners.length, f.token(cancel), f.out, f.err));
            return new PreparedUpdate(f.pointer(), adapters);
        }
    }

    public void publish(PreparedUpdate draft, Cancel cancel) {
        try (var f = new Frame()) {
            var token = f.token(cancel);
            f.check(C.program_publish(f.pin(this), draft.consume(f), token, f.err));
        }
    }

    public void reloadSource(String source, Cancel cancel) {
        try (var f = new Frame()) {
            f.check(C.program_reload_source(f.pin(this), f.slice(source), f.token(cancel), f.err));
        }
    }

    public Func bind(String path) { return bind(path, Mode.SYNC, null); }

    /** A null expected signature requests dynamic binding. */
    public Func bind(String path, Mode kind, Signature expected) {
        try (var f = new Frame()) {
            f.check(C.program_bind_func(f.pin(this), f.slice(path), kind.code,
                    expected == null ? NULL : expected.encode(f), f.out, f.err));
            return new Func(f.pointer(), adapters);
        }
    }

    public Optional<Func> tryBind(String path, Mode kind, Signature expected) {
        try (var f = new Frame()) {
            f.check(C.program_try_bind_func(f.pin(this), f.slice(path), kind.code,
                    expected == null ? NULL : expected.encode(f), f.out, f.err));
            return f.pointer().address() == 0 ? Optional.empty() : Optional.of(new Func(f.pointer(), adapters));
        }
    }

    public HostType bindHostType(String path) {
        try (var f = new Frame()) {
            f.check(C.program_bind_host_type(f.pin(this), f.slice(path), f.out, f.err));
            return new HostType(f.pointer(), adapters);
        }
    }

    public Actor actor() { return actor(null, false, null); }

    public Actor actor(Engine.Limits limits, boolean fixedRevision, Object actorData) {
        try (var f = new Frame(); var data = new Userdata(actorData)) {
            var rt = C.program_create_runtime(f.pin(this), limits == null ? NULL : limits.encode(f), fixedRevision,
                    data.id, Userdata.DROP);
            if (rt.address() == 0) throw KagariException.state("Runtime creation failed");
            data.transfer();
            return new Actor(rt, adapters);
        }
    }
}
