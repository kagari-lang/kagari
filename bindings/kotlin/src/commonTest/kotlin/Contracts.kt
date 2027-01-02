package kagari

import kagari.KagariException.Kind.*
import kagari.KagariType.*
import kotlinx.coroutines.*
import kotlin.test.*

internal expect val testRoot: String

internal expect fun liveReferences(): Int

internal fun source(name: String) = fixture("$name.kgr").decodeToString()
internal val hasSource get() = KagariEngine.has(KagariEngine.Source)
internal val limits = Limits(8L shl 20, 64L shl 20)
internal val integer = Signature(listOf(I32), I32)

internal inline fun rejected(kind: KagariException.Kind, block: () -> Any?): KagariException {
    val failure = assertFailsWith<KagariException> { block() }
    assertEquals(kind, failure.kind, failure.toString())
    assertFalse(failure.message.isNullOrBlank())
    return failure
}

internal class Resources : AutoCloseable {
    private val resources = ArrayDeque<AutoCloseable>()

    fun <T : AutoCloseable> own(value: T): T = value.also(resources::addFirst)

    fun engine() = own(KagariEngine.build { limits = kagari.limits; requirePatchSupport = true })

    fun load(name: String) = own(engine().loadBytes(fixture("$name.kbc")))

    fun KagariProgram.fn(name: String) = own(bind(name))

    fun KagariProgram.actor() = own(createRuntime())

    fun stopped() = own(KagariCancel()).apply { trigger() }

    override fun close() { resources.forEach { it.close() } }
}

internal fun contract(block: suspend Resources.() -> Unit) = runBlocking {
    Resources().use { resources -> withTimeout(30_000) { resources.block() } }
    withTimeout(5_000) { while (liveReferences() != 0) delay(1) }
    assertEquals(0, liveReferences())
}

class EngineTest {
    @Test fun capabilitiesAndPackage() = contract {
        assertEquals(1, KagariEngine.abiVersion)
        assertEquals(0, KagariEngine.capabilities and 15.inv())
        rejected(INVALID_ARGUMENT) { KagariEngine.build { std = -1 } }
        for (mode in listOf(KagariJitMode.Eager, KagariJitMode.Tiered)) {
            if (KagariEngine.has(KagariEngine.Jit)) KagariEngine.build { jit = mode }.close()
            else rejected(UNSUPPORTED) { KagariEngine.build { jit = mode } }
        }
        if (KagariEngine.has(KagariEngine.Stdlib)) KagariEngine.build { std = KagariStd.All }.close()
        else rejected(UNSUPPORTED) { KagariEngine.build { std = KagariStd.All } }
        val e = own(engine().use { it.copy() })
        rejected(VERIFY) { e.loadBytes(byteArrayOf()) }
        val app = own(e.loadBytes(fixture("graph.kapp"))).actor()
        val root = fixture("graph-0.kbc")
        rejected(VERIFY) { e.loadPackage(root, emptyList()) }
        val p = own(e.loadPackage(root, (3 downTo 1).map { fixture("graph-$it.kbc") }))
        val actor = own(p.createRuntime(limits = limits, fixedRevision = true))
        assertEquals(Entry(42, false), app.runEntry())
        assertEquals(Entry(42, false), actor.runEntry())
        val score = own(p.bindTyped<Int>("score"))
        rejected(INVALID_STATE) { app.call<Int>(score) }
        assertEquals(42, actor.call<Int>(score))
    }

    @Test fun entryErrorAndTrap() = contract {
        val actor = load("entry").actor()
        assertEquals(Entry(42, false), actor.runEntry())
        val err = actor.runEntry()
        assertTrue(err.scriptError)
        assertEquals("", rejected(RUNTIME_FAULT) { actor.runEntry() }.backtrace)
        assertEquals("rejected", (err.value as KagariRoot).use { it.string() })
        assertEquals(Entry(1, false), actor.runEntry())
    }

    @Test fun sourceAndDeclarations() = contract {
        val e = engine()
        val path = "$fixtureDir/v1.kgr"
        if (hasSource) {
            e.exportDeclarations("$scratch/declarations")
            val p = own(e.compileFile(path))
            assertEquals(1, p.actor().call<Int>(p.fn("version")))
            rejected(COMPILE) { e.compileSource("pub fn (") }
        } else {
            rejected(UNSUPPORTED) { e.exportDeclarations("$scratch/declarations") }
            rejected(UNSUPPORTED) { e.compileFile(path) }
            rejected(UNSUPPORTED) { e.compileSource(source("v1")) }
            rejected(UNSUPPORTED) { load("v2").reloadSource(source("v1")) }
        }
    }

    @Test fun patchesAndReload() = contract {
        for (initial in (if (hasSource) 1 else 2)..2) {
            val name = if (initial == 1) "reloaded" else "loaded"
            val p = if (initial == 1) own(engine().compileSource(source("v1"))) else load("v2")
            val actor = p.actor()
            val fixed = own(p.createRuntime(fixedRevision = true))
            val version = p.fn("version")
            val saved = p.fn("saved")
            val alias = own(p.copy())
            assertEquals(11 * initial, actor.call<Int>(saved))
            if (initial == 1) {
                rejected(COMPILE) { alias.reloadSource("pub fn (") }
                assertEquals(1, actor.call<Int>(version))
                alias.reloadSource(source("v2"))
                assertEquals(12, actor.call<Int>(saved))
            }
            val patch = fixture("$name.patch")
            val owners = listOf(ModuleIdentity(fixture("owner").decodeToString()))
            assertContentEquals(fixture("$name.predecessor"), p.patchPredecessor())
            rejected(RELOAD_CONFLICT) { p.preparePatch(patch, emptyList()) }
            rejected(RELOAD_CONFLICT) { p.preparePatch(patch, listOf(owners.single().copy(segments = listOf("wrong")))) }
            rejected(CANCELLED) { p.preparePatch(patch, owners, stopped()) }
            val draft = own(p.preparePatch(patch, owners))
            rejected(CANCELLED) { p.publish(draft, stopped()) }
            rejected(INVALID_STATE) { p.publish(draft) }
            val stale = own(p.preparePatch(patch, owners))
            val winner = own(p.preparePatch(patch, owners))
            patch.fill(0)
            alias.publish(winner)
            rejected(RELOAD_CONFLICT) { p.publish(stale) }
            assertEquals(3, actor.call<Int>(version))
            assertEquals(initial * 10 + 3, actor.call<Int>(saved))
            assertEquals(initial, fixed.call<Int>(version))
        }
    }
}

class ValueTest {
    @Test fun widthsAndSignatures() = contract {
        val p = load("values")
        val actor = p.actor()
        assertNull(p.tryBindUnary<UInt, UInt>("missing"))
        assertEquals(Signature(listOf(U64), U64), own(p.bindUnary<ULong, ULong>("echo_u64")).signature)
        rejected(BIND) { p.tryBindUnary<Int, UInt>("echo_i32") }
        rejected(BIND) { p.tryBind("echo_i32", CallMode.Async) }
        rejected(BIND) { p.bind("missing") }
        rejected(INVALID_ARGUMENT) { KagariChar(0xd800) }
        rejected(INVALID_ARGUMENT) { actor.call<Byte>(p.fn("echo_i8"), 1.toShort()) }
        for (value in listOf(kotlin.Unit, true, false, KagariChar(0x10ffff), Byte.MIN_VALUE, Short.MIN_VALUE,
            Int.MIN_VALUE, Long.MIN_VALUE, UByte.MAX_VALUE, UShort.MAX_VALUE, UInt.MAX_VALUE, ULong.MAX_VALUE,
            -13.25f, -0.0, 1.0000000000000002)) {
            val t = KagariType.of(value::class)
            val fn = own(assertNotNull(p.tryBind("echo_${t.name.lowercase()}", listOf(t), t)))
            assertEquals(Signature(listOf(t), t), fn.signature)
            assertEquals(value, actor.call<Any>(fn, value))
        }
        val echo = own(p.bindUnary<String, String>("echo_string"))
        for (text in listOf("", "a\u0000猫🎉")) {
            assertEquals(text, actor.call<String>(echo, text))
            val root = actor.newString(text).use { actor.call<KagariRoot>(echo, it) }
            assertEquals(text, root.use { it.string() })
        }
        rejected(INVALID_ARGUMENT) { actor.newString("\ud800") }
    }

    @Test fun repeatedRootsAndPublicFields() = contract {
        val p = load("values")
        val a = p.actor()
        val b = p.actor()
        val root = own(a.call<KagariRoot>(p.fn("player")))
        val f = own(p.bind("f", listOf(Struct, Struct), I32))
        rejected(INVALID_STATE) { b.call<Int>(f, root, root) }
        assertEquals(41, a.call<Int>(f, root, root))
        val alias = own(root.copy())
        assertEquals(42, a.call<Int>(f, root, alias))
        root.close()
        rejected(INVALID_STATE) { a.call<Int>(f, root, alias) }
        assertEquals(43, a.call<Int>(f, alias, alias))
        val team = own(a.call<KagariRoot>(p.fn("team")))
        rejected(INVALID_ARGUMENT) { a.call<Int>(f, alias, team) }
        val profile = own(a.call<KagariRoot>(p.fn("profile")))
        assertEquals(7, a.getStructField<Int>(profile, "rank"))
        assertEquals("Kagari", a.getStructField<String>(profile, "name"))
        assertEquals(kotlin.Unit, a.getStructField<kotlin.Unit>(profile, "empty"))
        val owner = own(a.getStructField<KagariRoot>(profile, "owner"))
        rejected(BIND) { a.getStructField<Int>(profile, "private_id") }
        rejected(UNSUPPORTED) { a.getStructField<Any>(profile, "history") }
        rejected(INVALID_STATE) { b.getStructField<Int>(profile, "rank") }
        profile.close()
        assertEquals(40, a.getStructField<Int>(owner, "score"))
    }

    @Test fun syncTimeoutAndSerialization() = contract {
        val p = load("values")
        val a = p.actor()
        val spin = p.fn("spin")
        val started = p.fn("started")
        rejected(CANCELLED) { a.call<Int>(spin, 1, cancel = stopped()) }
        assertFalse(a.call<Boolean>(started))
        if (KagariEngine.has(KagariEngine.Cancellation)) {
            assertNull(withTimeoutOrNull(100) { a.call<Int>(spin, 100_000_000) })
            assertTrue(a.call<Boolean>(started))
        }
        coroutineScope {
            val jobs = List(32) { async(Dispatchers.Default) { a.call<Int>(spin, it) } }
            assertEquals((0..31).toList(), jobs.awaitAll())
        }
    }
}
