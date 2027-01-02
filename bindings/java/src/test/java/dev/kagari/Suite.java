package dev.kagari;

import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayDeque;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.function.Executable;
import static org.junit.jupiter.api.Assertions.*;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

@Timeout(30)
abstract class Suite {
    static final Path FIXTURES = Path.of("../../crates/kagari-capi/tests/fixtures");
    static final Engine.Limits LIMITS = new Engine.Limits(8 << 20, 64 << 20);
    static final Signature INT = new Signature(Type.I32, Type.I32);
    static final Signature TEXT = new Signature(Type.STRING, Type.STRING);
    private final ArrayDeque<AutoCloseable> resources = new ArrayDeque<>();

    <T extends AutoCloseable> T own(T item) { resources.push(item); return item; }

    @AfterEach void release() throws Exception {
        while (!resources.isEmpty()) resources.pop().close();
        assertEquals(0, Userdata.liveCount(), "userdata retained");
    }

    static KagariException rejected(KagariException.Kind kind, Executable action) {
        var error = assertThrows(KagariException.class, action);
        assertEquals(kind, error.kind, error::toString);
        assertFalse(error.getMessage().isEmpty());
        return error;
    }

    static byte[] artifact(String name) {
        try { return Files.readAllBytes(Path.of("../../target/ffi01", name)); }
        catch (IOException e) { throw new UncheckedIOException(e); }
    }

    static String source(String name) {
        try { return Files.readString(FIXTURES.resolve(name + ".kgr")); }
        catch (IOException e) { throw new UncheckedIOException(e); }
    }

    static void sourceOnly() { assumeTrue(Engine.has(Engine.SOURCE), "requires source"); }

    Engine engine() {
        return own(own(new Engine.Builder()).limits(LIMITS).jit(Engine.Jit.OFF).requirePatchSupport(true).build());
    }

    Engine install(ModuleBuilder module) { return own(own(new Engine.Builder()).module(module).build()); }

    Program load(String name) { return own(engine().loadBytes(artifact(name + ".kbc"), null)); }

    Func bind(Program p, String name) { return own(p.bind(name)); }

    Cancel stopped() {
        var token = own(new Cancel());
        token.trigger();
        return token;
    }
}
