package dev.kagari;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.GroupLayout;
import java.lang.foreign.Linker;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.nio.file.Path;
import java.util.ArrayList;

final class Abi {
    // Process-wide library and non-capturing dispatcher stubs. Provider stubs
    // have separate lifetimes and must never close their own executing arena.
    static final Arena LIBRARY = Arena.ofShared();
    private static final Linker LINKER = Linker.nativeLinker();
    private static final SymbolLookup SYMBOLS = SymbolLookup.libraryLookup(
            Path.of(System.getProperty("kagari.library", System.mapLibraryName("kagari_capi"))).toAbsolutePath(), LIBRARY);

    static void version(int version, int expected) {
        if (version != expected || ValueLayout.ADDRESS.byteSize() != 8)
            throw new LinkageError("Requires 64-bit Kagari C ABI " + expected + "; got " + version);
    }

    static GroupLayout struct(MemoryLayout... fields) {
        var members = new ArrayList<MemoryLayout>();
        long offset = 0, alignment = 1;
        for (MemoryLayout field : fields) {
            alignment = Math.max(alignment, field.byteAlignment());
            long pad = Math.floorMod(-offset, field.byteAlignment());
            if (pad != 0) members.add(MemoryLayout.paddingLayout(pad));
            members.add(field);
            offset += pad + field.byteSize();
        }
        long tail = Math.floorMod(-offset, alignment);
        if (tail != 0) members.add(MemoryLayout.paddingLayout(tail));
        return MemoryLayout.structLayout(members.toArray(MemoryLayout[]::new));
    }

    static GroupLayout union(MemoryLayout... fields) {
        return MemoryLayout.unionLayout(fields);
    }

    static MethodHandle link(String name, FunctionDescriptor descriptor) {
        return LINKER.downcallHandle(SYMBOLS.find(name).orElseThrow(() -> new UnsatisfiedLinkError(name)), descriptor);
    }

    static MemorySegment stub(Arena arena, Object receiver, String name, FunctionDescriptor descriptor) {
        try {
            Class<?> owner = receiver.getClass();
            var target = MethodHandles.privateLookupIn(owner, MethodHandles.lookup())
                    .findVirtual(owner, name, descriptor.toMethodType()).bindTo(receiver);
            // The outermost barrier also protects diagnostics, cleanup and void
            // callbacks. An exception escaping any FFM upcall terminates the JVM.
            var fallback = target.type().returnType() == void.class
                    ? MethodHandles.empty(MethodType.methodType(void.class))
                    : MethodHandles.constant(int.class, C.ERR_HOST_CALLBACK);
            var safe = MethodHandles.catchException(target, Throwable.class,
                    MethodHandles.dropArguments(fallback, 0, Throwable.class));
            return LINKER.upcallStub(safe, descriptor, arena);
        } catch (ReflectiveOperationException ex) {
            throw new LinkageError(name, ex);
        }
    }

    static RuntimeException failure(Throwable t) {
        if (t instanceof RuntimeException r) return r;
        if (t instanceof Error e) throw e;
        return new IllegalStateException(t);
    }
}
