package dev.kagari;

import java.util.concurrent.atomic.*;
import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.*;
import static dev.kagari.KagariException.Kind.*;
import static dev.kagari.Program.Mode.*;
import static dev.kagari.Type.*;

class ProviderTest extends Suite {
    @Test void installedAfterEngineAndProgramClose() {
        var m = own(new ModuleBuilder("game"));
        var visits = new AtomicInteger();
        var token = own(new Cancel());
        var active = new AtomicReference<Actor>();
        var function = new AtomicReference<Func>();
        var retained = new AtomicReference<Root>();
        var saved = new AtomicReference<Context>();
        ModuleBuilder.Sync decorate = (ctx, args) -> {
            saved.set(ctx);
            var root = (Root) args[0];
            var input = ctx.copyString(root);
            assertFalse(ctx.isCancelled());
            rejected(INVALID_STATE, () -> active.get().newString("busy"));
            switch (visits.incrementAndGet()) {
                case 1 -> {
                    retained.set(ctx.retain(root));
                    throw new AssertionError("decoration failed");
                }
                case 2 -> ctx.setError("explicit error");
                case 3 -> { token.trigger(); assertTrue(ctx.isCancelled()); }
                case 4 -> rejected(RUNTIME_FAULT, () -> ctx.newString("x".repeat(16384)));
                case 5 -> function.get().close();
            }
            return ctx.newString(input + ctx.actorData());
        };
        m.function("decorate", TEXT, decorate);
        rejected(CONFIG, () -> m.function("decorate", TEXT, decorate));
        var engine = install(m);
        var p = own(engine.loadBytes(artifact("provider.kbc"), null));
        engine.close();
        var greet = bind(p, "greet");
        function.set(greet);
        var a = own(p.actor(new Engine.Limits(8 << 20, 12 << 10), false, "?"));
        active.set(a);
        p.close();
        System.gc();
        assertTrue(rejected(HOST_CALLBACK, () -> a.call(greet)).getMessage().contains("decoration failed"));
        assertEquals("hello", own(retained.get()).string());
        rejected(INVALID_STATE, () -> saved.get().actorData());
        a.setActorData("!");
        assertTrue(rejected(HOST_CALLBACK, () -> a.call(greet)).getMessage().contains("explicit error"));
        rejected(CANCELLED, () -> a.call(token, greet));
        rejected(RUNTIME_FAULT, () -> a.call(greet));
        assertEquals("hello!", own((Root) a.call(greet)).string());
        rejected(INVALID_STATE, () -> a.call(greet));
        a.close();
        assertEquals(0, Userdata.liveCount());
    }

    @Test void retainedCallbackAndStickyTerminal() {
        sourceOnly();
        var m = own(new ModuleBuilder("game"));
        var retained = new AtomicReference<Root>();
        var borrowed = new AtomicReference<Root>();
        var terminal = new AtomicReference<KagariException>();
        ModuleBuilder.Sync visit = (ctx, args) -> {
            var fn = (Root) args[0];
            borrowed.set(fn);
            if (retained.get() == null) retained.set(ctx.retain(fn));
            ((AtomicInteger) ctx.actorData()).incrementAndGet();
            System.gc();
            try { return ctx.callCallback(fn, args[1]); }
            catch (KagariException ex) { terminal.set(ex); return 99; }
        };
        var sig = new Signature(I32, CALLBACK, I32);
        rejected(INVALID_ARGUMENT, () -> m.function("visit", sig, visit));
        m.function("visit", sig, visit, INT);
        String src = source("callback");
        var p = own(install(m).compileSource(src, null));
        var count = new AtomicInteger();
        var a = own(p.actor(new Engine.Limits(65536, 65536), false, count));
        var other = own(p.actor());
        var run = bind(p, "run");
        var live = own(a.newString("preserved"));
        var alias = own(live.copy());
        assertEquals(13, a.call(run, 2));
        var held = own(retained.get());
        rejected(INVALID_STATE, () -> a.callCallback(null, borrowed.get(), 2));
        rejected(INVALID_STATE, () -> other.callCallback(null, held, 2));
        assertEquals(13, a.callCallback(null, own(held.copy()), 2));
        p.reloadSource(src.replace("    1", "    2").replace("10 + version()", "30 + version()"), null);
        assertEquals(14, a.callCallback(null, held, 2));
        assertEquals(34, a.call(run, 2));
        rejected(RUNTIME_FAULT, () -> a.call(run, 1_000_000));
        assertEquals(RUNTIME_FAULT, terminal.get().kind);
        assertEquals(3, count.get());
        assertEquals("preserved", alias.string());
        held.close();
        rejected(INVALID_STATE, () -> a.callCallback(null, held, 2));
    }

    static class Player {
        int hp, commits;
        String fail = "";

        void check(String step) { if (step.equals(fail)) throw new AssertionError(step); }
    }

    @Test void hostLoansCommitAndRevocation() {
        sourceOnly();
        var drops = new AtomicInteger();
        var cancelPrepare = new AtomicReference<Cancel>();
        Host.Field hp = new Host.Field("hp", I32,
                v -> { var obj = (Player) v; obj.check("get"); return obj.hp; },
                (v, value) -> {
                    if (cancelPrepare.get() != null) cancelPrepare.get().trigger();
                    ((Player) v).check("prepare");
                    if ((int) value < 0) throw new IllegalArgumentException();
                    return value;
                }, (v, value) -> {
                    var obj = (Player) v;
                    obj.check("commit");
                    obj.hp = (int) value;
                    obj.commits++;
                }, change -> { drops.incrementAndGet(); throw new AssertionError("drop is isolated"); });
        var m = own(new ModuleBuilder("game")).hostType("Actor", hp);
        rejected(CONFIG, () -> m.hostType("Actor", hp));
        m.hostType("Meter", new Host.Field("hp", I32, hp.get()))
                .hostMethod("Actor", new Host.Method("add", new Signature(UNIT, I32), Host.Access.UNIQUE, (v, args) -> {
                    var obj = (Player) v;
                    obj.check("method");
                    obj.hp += (int) args[0];
                    return Values.Unit.INSTANCE;
                }))
                .hostMethod("Actor", new Host.Method("read", new Signature(I32), Host.Access.SHARED, (v, args) -> hp.get().apply(v)))
                .hostMethod("Meter", new Host.Method("read", new Signature(I32), Host.Access.SHARED, (v, args) -> ((Player) v).hp + 100));
        var e = install(m);
        var p = own(e.compileSource(source("host"), null));
        var foreign = own(own(e.compileSource(source("host"), null)).actor());
        e.close();
        var a = own(p.actor());
        var b = own(p.actor());
        rejected(BIND, () -> p.bindHostType("game::Missing"));
        var id = own(p.bindHostType("game::Actor"));
        var meter = own(p.bindHostType("game::Meter"));
        var read = bind(p, "read");
        var echo = bind(p, "echo");
        var other = bind(p, "other");
        var update = own(p.bind("update", SYNC, new Signature(I32, HOST, I32)));
        var scoped = own(p.bind("update", SCOPED, null));
        var escape = own(p.bind("echo", SCOPED, null));
        p.close();
        var obj = new Player();
        rejected(INVALID_STATE, () -> foreign.registerHost(id, obj));
        var reg = own(a.registerHost(id, obj));
        rejected(INVALID_STATE, () -> b.rootHost(reg));
        rejected(INVALID_STATE, () -> b.removeHost(reg));
        a.rootHost(reg).close();
        var proxy = own(a.rootHost(reg));
        rejected(INVALID_ARGUMENT, () -> a.call(other, proxy));
        assertEquals(20, a.call(update, proxy, 18));
        var alias = own((Root) a.call(echo, proxy));
        rejected(HOST_CALLBACK, () -> a.call(update, proxy, -1));
        assertEquals(20, a.call(read, alias));
        assertEquals(1, drops.get());
        var temp = new Player();
        rejected(INVALID_STATE, () -> a.callScoped(null, scoped, id, obj, 1));
        rejected(INVALID_ARGUMENT, () -> a.callScoped(null, scoped, meter, temp, 1));
        rejected(BIND, () -> a.callScoped(null, update, id, temp, 1));
        rejected(HOST_CALLBACK, () -> a.callScoped(null, escape, id, temp));
        assertEquals(14, a.callScoped(null, scoped, id, temp, 12));
        assertEquals(2, drops.get());
        if (Engine.has(Engine.CANCELLATION)) {
            var token = own(new Cancel());
            cancelPrepare.set(token);
            rejected(CANCELLED, () -> a.callScoped(token, scoped, id, temp, 99));
            cancelPrepare.set(null);
            assertEquals(14, temp.hp);
            assertEquals(1, temp.commits);
            assertEquals(3, drops.get());
        }
        a.removeHost(reg);
        assertEquals(20, obj.hp);
        assertEquals(1, obj.commits);
        rejected(INVALID_STATE, () -> a.removeHost(reg));
        rejected(INVALID_STATE, () -> a.rootHost(reg));
        for (var root : new Root[]{proxy, alias}) rejected(INVALID_STATE, () -> a.call(read, root));
        var replacement = own(a.registerHost(meter, new Player()));
        var meterRoot = own(a.rootHost(replacement));
        replacement.close();
        assertEquals(100, a.call(other, meterRoot));
        for (String fail : new String[]{"get", "prepare", "method", "commit"}) {
            temp.fail = fail;
            rejected(HOST_CALLBACK, () -> a.callScoped(null, scoped, id, temp, 8));
        }
        rejected(HOST_CALLBACK, () -> a.call(other, meterRoot));
    }
}
