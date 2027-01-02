package dev.kagari;

import java.lang.foreign.MemoryLayout;
import java.lang.invoke.MethodHandle;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.*;
import static dev.kagari.KagariException.Kind.*;
import static dev.kagari.Program.Mode.*;
import static dev.kagari.Type.*;

class EngineTest extends Suite {
    @Test void abi() {
        assertEquals(1, Engine.abiVersion());
        assertEquals(89, Arrays.stream(C.class.getDeclaredFields()).filter(f -> f.getType() == MethodHandle.class).count());
        assertEquals(61, Arrays.stream(C.class.getDeclaredFields()).filter(f -> f.getType() == int.class).count());
        MemoryLayout[] layouts = { C.KagariRoot, C.KagariSlice, C.KagariPayload, C.KagariVal, C.KagariRuntimeLimits,
                C.KagariSignatureDesc, C.KagariFnDesc, C.KagariHostMethodDesc, C.KagariFieldDesc,
                C.KagariHostTypeDesc, C.KagariModuleIdentity };
        assertArrayEquals(new long[]{16,16,16,24,16,24,64,72,56,32,32}, Arrays.stream(layouts).mapToLong(MemoryLayout::byteSize).toArray());
        for (var layout : layouts) assertEquals(8, layout.byteAlignment());
        assertEquals(48, C.KagariFnDesc.byteOffset(MemoryLayout.PathElement.groupElement("callbacks")));
        assertEquals(64, C.KagariHostMethodDesc.byteOffset(MemoryLayout.PathElement.groupElement("invoke")));
        assertEquals("full".equals(System.getProperty("kagari.profile")), Engine.has(Engine.SOURCE));
        if (!Engine.has(Engine.SOURCE)) assertEquals(0, Engine.capabilities());
    }

    @Test void configurationAndCompanions() {
        var builder = own(new Engine.Builder());
        rejected(INVALID_ARGUMENT, () -> builder.std(-1));
        for (var mode : new Engine.Jit[]{Engine.Jit.TIERED, Engine.Jit.EAGER}) {
            if (Engine.has(Engine.JIT)) builder.jit(mode);
            else rejected(UNSUPPORTED, () -> builder.jit(mode));
        }
        if (Engine.has(Engine.STDLIB)) builder.std(Engine.MATH | Engine.COLLECTIONS).std(Engine.STD_ALL);
        else rejected(UNSUPPORTED, () -> builder.std(Engine.STD_ALL));
        var first = own(builder.jit(Engine.Jit.OFF).std(0).build());
        rejected(INVALID_STATE, builder::build);
        var e = own(first.copy());
        first.close();
        rejected(VERIFY, () -> e.loadBytes(new byte[0], null));
        var app = own(e.loadBytes(artifact("graph.kapp"), null));
        var base = artifact("graph-0.kbc");
        rejected(VERIFY, () -> e.loadPackage(base, null));
        var p = own(e.loadPackage(base, null, artifact("graph-3.kbc"), artifact("graph-2.kbc"), artifact("graph-1.kbc")));
        var a = own(app.actor());
        var b = own(p.actor(LIMITS, true, null));
        for (Actor actor : new Actor[]{a, b}) assertEquals(new Actor.Entry(42, false), actor.runEntry(null));
        var score = own(p.bind("score", SYNC, new Signature(I32)));
        rejected(INVALID_STATE, () -> a.call(score));
        assertEquals(42, b.call(score));
    }

    @Test void entryErrorVersusTrap() {
        var actor = own(load("entry").actor());
        assertEquals(new Actor.Entry(42, false), actor.runEntry(null));
        var result = actor.runEntry(null);
        assertTrue(result.scriptError());
        var trap = rejected(RUNTIME_FAULT, () -> actor.runEntry(null));
        assertEquals("", trap.backtrace);
        try (var msg = (Root) result.value()) { assertEquals("rejected", msg.string()); }
        assertEquals(new Actor.Entry(1, false), actor.runEntry(null));
    }

    @Test void sourceAndDeclarations(@TempDir Path dir) throws Exception {
        var e = engine();
        var file = FIXTURES.resolve("v1.kgr");
        var declarations = dir.resolve("declarations");
        if (!Engine.has(Engine.SOURCE)) {
            rejected(UNSUPPORTED, () -> e.exportDeclarations(declarations));
            rejected(UNSUPPORTED, () -> e.compileSource(source("v1"), null));
            rejected(UNSUPPORTED, () -> e.compileFile(file, null));
            var loaded = load("v2");
            rejected(UNSUPPORTED, () -> loaded.reloadSource(source("v1"), null));
            return;
        }
        e.exportDeclarations(declarations);
        assertTrue(Files.size(dir.resolve("std-profile.toml")) > 0);
        var p = own(e.compileFile(file, null));
        assertEquals(1, own(p.actor()).call(bind(p, "version")));
        rejected(COMPILE, () -> e.compileSource("pub fn (", null));
    }

    @Test void loadedPatch() { patch("loaded", 2); }

    @Test void sourceReloadThenPatch() { sourceOnly(); patch("reloaded", 1); }

    void patch(String name, int initial) {
        var e = engine();
        var p = own(initial == 1 ? e.compileSource(source("v1"), null) : e.loadBytes(artifact("v2.kbc"), null));
        var alias = own(p.copy());
        var foreign = load("v2");
        var actor = own(p.actor());
        var fixed = own(p.actor(null, true, null));
        var version = bind(p, "version");
        var saved = bind(p, "saved");
        assertEquals(initial, actor.call(version));
        assertEquals(11 * initial, actor.call(saved));
        if (initial == 1) {
            rejected(COMPILE, () -> alias.reloadSource("pub fn (", null));
            assertEquals(1, actor.call(version));
            alias.reloadSource(source("v2"), null);
            assertEquals(12, actor.call(saved));
        }
        var digest = artifact(name + ".predecessor");
        assertArrayEquals(digest, p.patchPredecessor().orElseThrow());
        var patch = artifact(name + ".patch");
        var owner = new ModuleIdentity(new String(artifact("owner"), UTF_8));
        rejected(RELOAD_CONFLICT, () -> p.preparePatch(patch, null));
        rejected(RELOAD_CONFLICT, () -> p.preparePatch(patch, null, new ModuleIdentity("unauthorized")));
        rejected(RELOAD_CONFLICT, () -> p.preparePatch(patch, null, new ModuleIdentity(owner.packageId(), "wrong")));
        rejected(RELOAD_CONFLICT, () -> p.preparePatch(artifact("v2.kbc"), null, owner));
        rejected(CANCELLED, () -> p.preparePatch(patch, stopped(), owner));
        p.preparePatch(patch, null, owner).close();
        rejected(RELOAD_CONFLICT, () -> foreign.publish(own(p.preparePatch(patch, null, owner)), null));
        var cancelled = own(p.preparePatch(patch, null, owner));
        rejected(CANCELLED, () -> p.publish(cancelled, stopped()));
        rejected(INVALID_STATE, () -> p.publish(cancelled, null));
        assertEquals(2, actor.call(version));
        var stale = own(p.preparePatch(patch, null, owner));
        var winner = own(p.preparePatch(patch, null, owner));
        Arrays.fill(patch, (byte) 0);
        alias.publish(winner, null);
        rejected(RELOAD_CONFLICT, () -> p.publish(stale, null));
        assertFalse(Arrays.equals(digest, p.patchPredecessor().orElseThrow()));
        assertEquals(3, actor.call(version));
        assertEquals(initial * 10 + 3, actor.call(saved));
        assertEquals(initial, fixed.call(version));
        rejected(Engine.has(Engine.SOURCE) ? INVALID_STATE : UNSUPPORTED, () -> p.reloadSource(source("v2"), null));
    }
}
