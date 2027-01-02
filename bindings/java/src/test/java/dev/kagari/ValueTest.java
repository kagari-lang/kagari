package dev.kagari;

import java.util.Locale;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.Test;
import static java.lang.foreign.ValueLayout.*;
import static org.junit.jupiter.api.Assertions.*;
import static dev.kagari.KagariException.Kind.*;
import static dev.kagari.Program.Mode.*;
import static dev.kagari.Type.*;
import static dev.kagari.Values.*;

class ValueTest extends Suite {
    @Test void checkedBindingAndExactWidths() {
        var p = load("values");
        var a = own(p.actor());
        assertTrue(p.tryBind("missing", SYNC, null).isEmpty());
        rejected(BIND, () -> p.bind("missing"));
        rejected(BIND, () -> p.tryBind("echo_i32", ASYNC, null));
        rejected(BIND, () -> p.tryBind("echo_i32", SYNC, new Signature(I32, BOOL)));
        rejected(BIND, () -> p.bind("echo_i32", SYNC, new Signature(U32, I32)));
        Object[][] samples = {{UNIT, Unit.INSTANCE}, {BOOL, true}, {BOOL, false}, {CHAR, new Char(0x10ffff)},
                {I8, Byte.MIN_VALUE}, {I16, Short.MIN_VALUE}, {I32, Integer.MIN_VALUE}, {I64, Long.MIN_VALUE},
                {U8, new U8(255)}, {U16, new U16(65535)}, {U32, new U32(0xffffffffL)}, {U64, new U64(-1)},
                {F32, -13.25f}, {F64, Math.nextUp(1.0)}, {F32, -0.0f}, {F64, -0.0d}};
        for (var sample : samples) {
            Type t = (Type) sample[0];
            var sig = new Signature(t, t);
            var fn = own(p.tryBind("echo_" + t.name().toLowerCase(Locale.ROOT), SYNC, sig).orElseThrow());
            assertEquals(sig, fn.signature());
            assertEquals(sample[1], a.call(fn, sample[1]));
        }
        rejected(INVALID_ARGUMENT, () -> new Char(0xd800));
        rejected(INVALID_ARGUMENT, () -> new U8(256));
        rejected(INVALID_ARGUMENT, () -> new U32(-1));
        rejected(INVALID_ARGUMENT, () -> a.call(bind(p, "echo_i8"), (short) 128));
    }

    @Test void malformedWireValues() {
        var p = load("values");
        var actor = own(p.actor());
        corrupt(actor, bind(p, "echo_i32"), C.VAL_I32, 1, 1);
        corrupt(actor, bind(p, "echo_i32"), -1, 0, 1);
        corrupt(actor, bind(p, "echo_bool"), C.VAL_BOOL, 0, 2);
        corrupt(actor, bind(p, "echo_char"), C.VAL_CHAR, 0, 0xd800);
        corrupt(actor, bind(p, "echo_i8"), C.VAL_I8, 0, 128);
    }

    private void corrupt(Actor actor, Func fn, int tag, int reserved, long bits) {
        rejected(INVALID_ARGUMENT, () -> actor.enter(f -> {
            var v = f.arena.allocate(C.KagariVal);
            v.set(JAVA_INT, 0, tag);
            v.set(JAVA_INT, 4, reserved);
            v.set(JAVA_LONG, 8, bits);
            f.check(C.runtime_call(actor.rt, f.pin(fn), v, 1, f.token(null), f.out, f.err));
            return null;
        }));
    }

    @Test void rootsAndPublicFields() {
        var p = load("values");
        var a = own(p.actor());
        var b = own(p.actor());
        var make = bind(p, "player");
        var f = own(p.bind("f", SYNC, new Signature(I32, STRUCT, STRUCT)));
        var x = own((Root) a.call(make));
        var y = own((Root) b.call(make));
        rejected(INVALID_STATE, () -> b.call(f, x, x));
        rejected(INVALID_STATE, () -> a.copy(y));
        rejected(INVALID_ARGUMENT, x::string);
        assertEquals(41, a.call(f, x, x));
        var alias = own(x.copy());
        assertEquals(42, a.call(f, x, alias));
        x.close();
        x.close();
        own((Root) a.call(make));
        rejected(INVALID_STATE, () -> a.call(f, x, alias));
        assertEquals(43, a.call(f, alias, alias));
        rejected(INVALID_ARGUMENT, () -> a.call(f, alias, own((Root) a.call(bind(p, "team")))));
        var profile = own((Root) a.call(bind(p, "profile")));
        assertEquals(7, profile.field("rank"));
        assertEquals(Unit.INSTANCE, profile.field("empty"));
        var owner = own((Root) profile.field("owner"));
        var name = own((Root) profile.field("name"));
        rejected(INVALID_STATE, () -> b.field(profile, "rank"));
        rejected(BIND, () -> profile.field("private_id"));
        rejected(UNSUPPORTED, () -> profile.field("history"));
        profile.close();
        assertEquals("Kagari", name.string());
        assertEquals(40, owner.field("score"));
        b.close();
        rejected(INVALID_STATE, y::copy);
    }

    @Test void utf8AndHeapLimit() {
        var p = load("values");
        var a = own(p.actor());
        var echo = own(p.bind("echo_string", SYNC, TEXT));
        rejected(INVALID_ARGUMENT, () -> a.newString("\ud800"));
        for (var s : new String[]{"", "a\0猫🎉"}) {
            var input = own(a.newString(s));
            var output = own((Root) a.call(echo, input));
            input.close();
            assertEquals(s, output.string());
        }
        var tight = own(p.actor(new Engine.Limits(8 << 20, 12 << 10), false, null));
        var large = "x".repeat(8192);
        var live = own(tight.newString(large));
        rejected(RUNTIME_FAULT, () -> tight.newString(large));
        assertEquals(large, live.string());
    }

    @Test void cooperativeCancelAndMigratoryExecutor() throws Exception {
        var p = load("values");
        var a = own(p.actor());
        var spin = bind(p, "spin");
        var started = bind(p, "started");
        rejected(CANCELLED, () -> a.call(stopped(), spin, 3));
        assertEquals(false, a.call(started));
        if (Engine.has(Engine.CANCELLATION)) {
            var token = own(new Cancel());
            var copy = own(token.copy());
            var thread = Thread.ofPlatform().start(() -> {
                java.util.concurrent.locks.LockSupport.parkNanos(50_000_000);
                copy.trigger();
            });
            rejected(CANCELLED, () -> a.call(token, spin, 100_000_000));
            thread.join(2000);
            assertTrue(token.isCancelled());
            assertEquals(true, a.call(started));
        }
        try (var pool = Executors.newVirtualThreadPerTaskExecutor()) {
            var jobs = new java.util.ArrayList<Future<Object>>();
            for (int i = 0; i < 50; i++) jobs.add(pool.submit(() -> a.call(spin, 3)));
            for (var job : jobs) assertEquals(3, job.get(5, TimeUnit.SECONDS));
        }
    }

    @Test void numericLoans() {
        sourceOnly();
        var p = own(engine().compileSource(source("array"), null));
        var a = own(p.actor());
        var b = own(p.actor());
        Object[][] samples = {{"signed8", I8, (byte)-1}, {"signed16", I16, (short)-1}, {"signed32", I32, -1},
                {"signed64", I64, -1L}, {"unsigned8", U8, new U8(1)}, {"unsigned16", U16, new U16(1)},
                {"unsigned32", U32, new U32(1)}, {"unsigned64", U64, new U64(1)},
                {"float32", F32, 1.5f}, {"float64", F64, 1.5d}};
        for (var sample : samples) {
            var root = own((Root) a.call(own(p.bind((String) sample[0], SYNC, new Signature(ARRAY)))));
            Type t = (Type) sample[1];
            var expired = new AtomicReference<NumericSlice>();
            a.withSlice(root, t, true, s -> {
                assertEquals(2, s.length());
                assertEquals(sample[2], s.get(0));
                s.set(1, s.get(0));
                expired.set(s);
            });
            rejected(INVALID_STATE, () -> expired.get().get(0));
            a.withSlice(root, t, false, s -> assertEquals(sample[2], s.get(1)));
            rejected(HOST_CALLBACK, () -> a.withSlice(root, t, false, s -> s.set(1, sample[2])));
        }
        var entry = own((Root) a.runEntry(null).value());
        var empty = bind(p, "empty_array");
        for (var root : new Root[]{entry, own((Root) a.call(empty))}) {
            var alias = own(root.copy());
            rejected(INVALID_ARGUMENT, () -> a.withSlice(root, F32, true, s -> fail()));
            rejected(INVALID_STATE, () -> b.withSlice(root, I32, true, s -> fail()));
            a.withSlice(root, I32, false, s -> {
                rejected(INVALID_STATE, () -> a.withSlice(alias, I32, true, ignored -> fail()));
                rejected(INVALID_STATE, alias::close);
                rejected(INVALID_STATE, () -> a.call(empty));
                rejected(INVALID_STATE, a::close);
                assertEquals(root == entry ? 2 : 0, s.length());
            });
            rejected(HOST_CALLBACK, () -> a.withSlice(root, I32, true, s -> {
                if (s.length() != 0) s.set(1, 41);
                throw new AssertionError("visitor failed");
            }));
            if (root == entry) assertEquals(42, a.call(bind(p, "update"), root, alias));
        }
    }
}
