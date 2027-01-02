package kagari

import kagari.KagariException.Kind.*
import kagari.KagariType.*
import kotlin.test.*

class ProvidersTest {
    @Test fun actorDataAndProviderLifetime() = contract {
        var kept: KagariRoot? = null
        var expired: KagariContext? = null
        var calls = 0
        val e = own(KagariEngine.build {
            module("game") {
                fn("decorate", listOf(KagariType.String), KagariType.String) { ctx, args ->
                    expired = ctx
                    val text = ctx.copyString(args.root(0))
                    assertFalse(ctx.isCancelled)
                    when (++calls) {
                        1 -> {
                            kept = ctx.retain(args.root(0))
                            throw AssertionError("decoration failed")
                        }
                        2 -> ctx.setError("explicit error")
                        3 -> rejected(RUNTIME_FAULT) { ctx.newString("x".repeat(16384)) }
                    }
                    ctx.newString(text + ctx.actorData)
                }
            }
        })
        val p = own(e.loadBytes(fixture("provider.kbc")))
        val fn = p.fn("greet")
        val actor = own(p.createRuntime(limits = Limits(8L shl 20, 12L shl 10), actorData = "?"))
        e.close()
        p.close()
        assertContains(rejected(HOST_CALLBACK) { actor.call<String>(fn) }.message!!, "decoration failed")
        assertEquals("hello", kept!!.use { it.string() })
        rejected(INVALID_STATE) { expired!!.actorData }
        actor.setActorData("!")
        assertContains(rejected(HOST_CALLBACK) { actor.call<String>(fn) }.message!!, "explicit error")
        rejected(RUNTIME_FAULT) { actor.call<String>(fn) }
        assertEquals("hello!", actor.call<String>(fn))
    }

    @Test fun retainedCallbackAndStickyFault() = contract {
        if (!hasSource) return@contract
        var kept: KagariCallbackRoot? = null
        var borrowed: KagariRoot? = null
        var failure: KagariException? = null
        val e = own(KagariEngine.build {
            module("game") {
                fn("visit", listOf(Callback, I32), I32, listOf(integer)) { ctx, args ->
                    val cb = args.root(0)
                    borrowed = cb
                    if (kept == null) kept = ctx.retainCallback(cb)
                    try { ctx.callCallback(cb, args.i32(1)) }
                    catch (ex: KagariException) { failure = ex; 99 }
                }
            }
        })
        val src = source("callback")
        val p = own(e.compileSource(src))
        val a = own(p.createRuntime(limits = Limits(65536, 65536)))
        val b = p.actor()
        val run = p.fn("run")
        assertEquals(13, a.call<Int>(run, 2))
        val held = own(kept!!)
        rejected(INVALID_STATE) { a.callCallback<Int>(borrowed!!, 2) }
        rejected(INVALID_STATE) { b.callCallback<Int>(held, 2) }
        assertEquals(13, a.callCallback<Int>(own(held.copy()), 2))
        p.reloadSource(src.replace("    1", "    2").replace("10 + version()", "30 + version()"))
        assertEquals(14, a.callCallback<Int>(held, 2))
        assertEquals(34, a.call<Int>(run, 2))
        rejected(RUNTIME_FAULT) { a.call<Int>(run, 1_000_000) }
        assertEquals(RUNTIME_FAULT, failure?.kind)
        held.close()
        rejected(INVALID_STATE) { a.callCallback<Int>(held, 2) }
    }

    private class Player(var hp: Int = 0, var fail: String = "") {
        fun check(step: String) { if (fail == step) throw AssertionError(step) }
    }

    @Test fun hostLoansCommitAndRevoke() = contract {
        if (!hasSource) return@contract
        var drops = 0
        var stop: KagariCancel? = null
        val e = own(KagariEngine.build {
            module("game") {
                hostType<Player>("Actor") {
                    preparedField("hp", I32, get = { it.check("get"); it.hp }, prepare = { p, n ->
                        p.check("prepare")
                        require(n >= 0)
                        stop?.trigger()
                        n
                    }, commit = { p, n -> p.check("commit"); p.hp = n }, drop = { drops++; error("isolated") })
                    method("add", HostAccess.Unique, listOf(I32), KagariType.Unit) { p, args ->
                        p.check("method")
                        p.hp += args.i32(0)
                        kotlin.Unit
                    }
                    method("read", HostAccess.Shared, emptyList(), I32) { p, _ -> p.check("get"); p.hp }
                }
                hostType<Player>("Meter") {
                    field("hp", I32, get = { it.hp })
                    method("read", HostAccess.Shared, emptyList(), I32) { p, _ -> p.hp + 100 }
                }
            }
        })
        val p = own(e.compileSource(source("host")))
        val a = p.actor()
        val b = p.actor()
        val id = own(p.bindHostType("game::Actor"))
        val meter = own(p.bindHostType("game::Meter"))
        val update = own(p.bind("update", listOf(Host, I32), I32))
        val read = p.fn("read")
        val echo = p.fn("echo")
        val other = p.fn("other")
        val scoped = own(p.bind("update", CallMode.Scoped))
        val escape = own(p.bind("echo", CallMode.Scoped))
        e.close()
        p.close()
        val player = Player()
        val reg = own(a.registerHost(id, player))
        rejected(INVALID_STATE) { b.rootHost(reg) }
        rejected(INVALID_STATE) { b.registerHost(id, player) }
        val proxy = own(a.rootHost(reg))
        rejected(INVALID_ARGUMENT) { a.call<Int>(other, proxy) }
        assertEquals(20, a.call<Int>(update, proxy, 18))
        val alias = own(a.call<KagariRoot>(echo, proxy))
        rejected(HOST_CALLBACK) { a.call<Int>(update, proxy, -1) }
        assertEquals(20, a.call<Int>(read, alias))
        assertEquals(1, drops)
        rejected(INVALID_STATE) { a.callScoped<Int>(scoped, id, player, 1) }
        val temp = Player()
        rejected(INVALID_ARGUMENT) { a.callScoped<Int>(scoped, meter, temp, 1) }
        rejected(HOST_CALLBACK) { a.callScoped<Any>(escape, id, temp) }
        assertEquals(14, a.callScoped<Int>(scoped, id, temp, 12))
        assertEquals(2, drops)
        if (KagariEngine.has(KagariEngine.Cancellation)) {
            stop = own(KagariCancel())
            rejected(CANCELLED) { a.callScoped<Int>(scoped, id, temp, 99, cancel = stop) }
            stop = null
            assertEquals(14, temp.hp)
            assertEquals(3, drops)
        }
        a.removeHost(reg)
        assertEquals(20, player.hp)
        rejected(INVALID_STATE) { a.removeHost(reg) }
        rejected(INVALID_STATE) { a.rootHost(reg) }
        rejected(INVALID_STATE) { a.call<Int>(read, alias) }
        val replacement = own(a.registerHost(meter, Player()))
        val meterRoot = own(a.rootHost(replacement))
        replacement.close()
        assertEquals(100, a.call<Int>(other, meterRoot))
        for (step in listOf("get", "prepare", "method", "commit")) {
            temp.fail = step
            rejected(HOST_CALLBACK) { a.callScoped<Int>(scoped, id, temp, 8) }
        }
        rejected(HOST_CALLBACK) { a.call<Int>(other, meterRoot) }
    }

    @Test fun numericLoans() = contract {
        if (!hasSource) return@contract
        val p = own(engine().compileSource(source("array")))
        val a = p.actor()
        val samples = listOf("signed8" to (-1).toByte(), "signed16" to (-1).toShort(), "signed32" to -1,
            "signed64" to -1L, "unsigned8" to 1.toUByte(), "unsigned16" to 1.toUShort(), "unsigned32" to 1u,
            "unsigned64" to 1uL, "float32" to 1.5f, "float64" to 1.5)
        for ((name, expected) in samples) {
            val root = own(a.call<KagariArrayRoot>(p.fn(name)))
            val kind = KagariType.of(expected::class)
            var expired: NumericSlice<Any>? = null
            a.withSlice<Any>(root, kind, true) {
                assertEquals(2, it.size)
                assertEquals(expected, it[0])
                it[1] = it[0]
                expired = it
            }
            rejected(INVALID_STATE) { expired!![0] }
            a.withSlice<Any>(root, kind) { assertEquals(expected, it[1]) }
            rejected(HOST_CALLBACK) { a.withSlice<Any>(root, kind) { it[1] = expected } }
        }
        val entry = own(a.runEntry().value as KagariRoot)
        val alias = own(entry.copy())
        val empty = own(a.call<KagariRoot>(p.fn("empty_array")))
        rejected(INVALID_ARGUMENT) { a.withFloatSlice(empty) { fail() } }
        a.withSlice<Int>(empty, I32) {
            assertEquals(0, it.size)
            rejected(INVALID_STATE) { alias.close() }
            rejected(INVALID_STATE) { a.close() }
        }
        rejected(HOST_CALLBACK) { a.withSlice<Int>(entry, I32, true) { it[1] = 41; error("partial write") } }
        assertEquals(42, a.call<Int>(p.fn("update"), entry, alias))
    }
}
