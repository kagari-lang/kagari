package dev.kagari;

import java.lang.foreign.MemorySegment;
import java.nio.file.Path;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

public final class Engine extends Handle {
    public static final int SOURCE = C.CAP_SOURCE, JIT = C.CAP_JIT, STDLIB = C.CAP_STDLIB,
            CANCELLATION = C.CAP_CANCELLATION;
    public static final int STD_ALL = C.STD_ALL, COLLECTIONS = C.STD_COLLECTIONS, MATH = C.STD_MATH,
            RANDOM = C.STD_RANDOM, JSON = C.STD_JSON, IO = C.STD_IO, DEBUG = C.STD_DEBUG;

    public enum Jit {
        OFF(C.JIT_OFF), EAGER(C.JIT_EAGER), TIERED(C.JIT_TIERED);
        final int mode;
        Jit(int mode) { this.mode = mode; }
    }

    public record Limits(long stackBytes, long heapBytes) {
        public Limits {
            if (stackBytes < 0 || heapBytes < 0) throw KagariException.argument("Negative limit");
        }

        MemorySegment encode(Frame f) {
            var limits = f.arena.allocate(C.KagariRuntimeLimits);
            limits.set(JAVA_LONG, 0, stackBytes);
            limits.set(JAVA_LONG, 8, heapBytes);
            return limits;
        }
    }

    public static int abiVersion() { return C.abi_version(); }

    public static int capabilities() { return C.capabilities(); }

    public static boolean has(int mask) { return (capabilities() & mask) == mask; }

    public static final class Builder extends Handle {
        public Builder() { super(C.engine_builder_new(), C::engine_builder_free, new Adapters()); }

        public synchronized Builder jit(Jit jit) {
            try (var f = new Frame()) {
                f.check(C.engine_builder_set_jit(f.pin(this), jit.mode, f.err));
                return this;
            }
        }

        public synchronized Builder std(int groups) {
            try (var f = new Frame()) {
                f.check(C.engine_builder_enable_std(f.pin(this), groups, f.err));
                return this;
            }
        }

        public synchronized Builder limits(Limits limits) {
            try (var f = new Frame()) {
                f.check(C.engine_builder_set_limits(f.pin(this), limits.encode(f), f.err));
                return this;
            }
        }

        public synchronized Builder requirePatchSupport(boolean required) {
            try (var f = new Frame()) {
                f.check(C.engine_builder_require_patch_support(f.pin(this), required, f.err));
                return this;
            }
        }

        public synchronized Builder module(ModuleBuilder module) {
            try (var f = new Frame()) {
                f.check(C.engine_builder_add_module(f.pin(this), module.consume(f), f.err));
                adapters.add(module.adapters);
                return this;
            }
        }

        public synchronized Engine build() {
            try (var f = new Frame()) {
                f.check(C.engine_build(consume(f), f.out, f.err));
                return new Engine(f.pointer(), adapters);
            }
        }
    }

    private Engine(MemorySegment ptr, Adapters adapters) { super(ptr, C::engine_free, adapters); }

    public Engine copy() {
        try (var f = new Frame()) { return new Engine(C.engine_clone(f.pin(this)), adapters); }
    }

    public void exportDeclarations(Path directory) {
        try (var f = new Frame()) {
            f.check(C.engine_export_declarations(f.pin(this), f.slice(directory.toString()), f.err));
        }
    }

    public Program compileSource(String source, Cancel cancel) {
        try (var f = new Frame()) {
            f.check(C.engine_compile_source(f.pin(this), f.slice(source), f.token(cancel), f.out, f.err));
            return new Program(f.pointer(), adapters);
        }
    }

    public Program compileFile(Path file, Cancel cancel) {
        try (var f = new Frame()) {
            f.check(C.engine_compile_file(f.pin(this), f.slice(file.toString()), f.token(cancel), f.out, f.err));
            return new Program(f.pointer(), adapters);
        }
    }

    public Program loadBytes(byte[] artifact, Cancel cancel) {
        try (var f = new Frame()) {
            f.check(C.engine_load_bytes(f.pin(this), f.slice(artifact), f.token(cancel), f.out, f.err));
            return new Program(f.pointer(), adapters);
        }
    }

    public Program loadPackage(byte[] root, Cancel cancel, byte[]... companions) {
        try (var f = new Frame()) {
            var parts = f.array(C.KagariSlice, companions.length);
            for (int i = 0; i < companions.length; i++)
                parts.asSlice(i * 16L, C.KagariSlice).copyFrom(f.slice(companions[i]));
            f.check(C.engine_load_package(f.pin(this), f.slice(root), parts, companions.length, f.token(cancel), f.out, f.err));
            return new Program(f.pointer(), adapters);
        }
    }
}
