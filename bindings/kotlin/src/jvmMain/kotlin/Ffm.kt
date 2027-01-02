package kagari

import dev.kagari.Cancel
import dev.kagari.Completer
import dev.kagari.Engine as JavaEngine
import dev.kagari.Func
import dev.kagari.Host
import dev.kagari.KagariException as JavaError
import dev.kagari.ModuleBuilder as JavaModule
import dev.kagari.ModuleIdentity as Identity
import dev.kagari.Program as JavaProgram
import dev.kagari.Root
import dev.kagari.Signature as JavaSignature
import dev.kagari.Type
import dev.kagari.Values
import java.nio.file.Files
import java.nio.file.Path

internal inline fun <T> ffm(action: () -> T): T = try {
    action()
} catch (e: JavaError) {
    throw KagariException(KagariException.Kind.valueOf(e.kind.name), e.message.orEmpty(), e.code, e.location,
        e.conversionStage, e.backtrace, e)
}

private val types = KagariType.entries.associateWith { Type.valueOf(it.name.uppercase()) }

internal fun KagariType.javaType() = types.getValue(this)

private fun Type.kotlinType() = types.entries.first { it.value == this }.key

private fun Signature.encode() = JavaSignature(ret.javaType(), params.map { it.javaType() })

internal fun Token?.javaToken() = (this as JToken?)?.value

internal fun Limits.encode() = JavaEngine.Limits(stackBytes, heapBytes)

internal class JLease(val value: Root) : Lease

internal class JHandle<T : AutoCloseable>(val value: T) : Handle, AutoCloseable by value

internal inline fun <reified T> Handle.get() = (this as JHandle<*>).value as T

internal fun Any.encodeValue(): Any = when (this) {
    Unit -> Values.Unit.INSTANCE
    is UByte -> Values.U8(toInt())
    is UShort -> Values.U16(toInt())
    is UInt -> Values.U32(toLong())
    is ULong -> Values.U64(toLong())
    is KagariChar -> Values.Char(scalar)
    is JLease -> value
    else -> this
}

internal fun Any.decodeValue(): Any = when (this) {
    Values.Unit.INSTANCE -> Unit
    is Values.U8 -> value().toUByte()
    is Values.U16 -> value().toUShort()
    is Values.U32 -> value().toUInt()
    is Values.U64 -> bits().toULong()
    is Values.Char -> KagariChar(scalar())
    is Root -> JLease(this)
    else -> this
}

private fun ModuleBuilder.install(builder: JavaEngine.Builder) = JavaModule(path).use { module ->
    for (spec in functions) {
        if (spec.sync != null) {
            module.function(spec.name, spec.signature.encode(), { ctx, args ->
                spec.invoke(JContext(ctx), args.map { it.decodeValue() }).encodeValue()
            }, *spec.callbacks.map { it.encode() }.toTypedArray())
        } else {
            module.pending(spec.name, spec.signature.encode()) { args, endpoint ->
                spec.start(args.map { it.decodeValue() }, JEndpoint(endpoint.retain()))
            }
        }
    }
    for (host in hosts) {
        module.hostType(host.name, *host.fields.map { f ->
            Host.Field(f.name, f.type.javaType(), { f.get(it).encodeValue() },
                f.prepare?.let { prepare -> java.util.function.BiFunction { obj, value -> prepare(obj, value.decodeValue()) } },
                f.commit?.let { java.util.function.BiConsumer(it) }, f.drop?.let { java.util.function.Consumer(it) })
        }.toTypedArray())
        for (m in host.methods) {
            module.hostMethod(host.name, Host.Method(m.name, m.signature.encode(), Host.Access.valueOf(m.access.name.uppercase())) { p, args ->
                m.invoke(p, Arguments(args.map { it.decodeValue() })).encodeValue()
            })
        }
    }
    builder.module(module)
}

internal actual object Platform {
    init {
        if (System.getProperty("kagari.library") == null) {
            val name = System.mapLibraryName("kagari_capi")
            val os = System.getProperty("os.name").substringBefore(' ').lowercase()
            val arch = System.getProperty("os.arch")
            javaClass.getResourceAsStream("/kagari/$os-$arch/$name")?.use { stream ->
                val dir = Files.createTempDirectory("kagari-")
                val lib = dir.resolve(name)
                dir.toFile().deleteOnExit()
                lib.toFile().deleteOnExit()
                Files.copy(stream, lib)
                System.setProperty("kagari.library", lib.toString())
            }
        }
    }

    private val active = ThreadLocal<KagariRuntime>()
    actual var current: KagariRuntime?
        get() = active.get()
        set(value) = if (value == null) active.remove() else active.set(value)

    actual fun thread(): Any = Thread.currentThread()

    actual fun version() = JavaEngine.abiVersion()

    actual fun capabilities() = JavaEngine.capabilities()

    actual fun token(): Token = ffm { JToken(Cancel()) }

    actual fun build(config: EngineBuilder): Engine = ffm {
        JavaEngine.Builder().use { b ->
            b.jit(JavaEngine.Jit.valueOf(config.jit.name.uppercase())).std(config.std).requirePatchSupport(config.requirePatchSupport)
            config.limits?.let { b.limits(it.encode()) }
            config.modules.forEach { it.install(b) }
            JEngine(b.build())
        }
    }
}

internal class JToken(val value: Cancel) : Token, AutoCloseable by value {
    override fun copy() = ffm { JToken(value.copy()) }

    override fun trigger() = ffm { value.trigger() }

    override fun cancelled() = ffm { value.isCancelled }
}

private class JEndpoint(val endpoint: Completer) : Endpoint, AutoCloseable by endpoint {
    override fun retain() = ffm { JEndpoint(endpoint.retain()) }

    override fun cancelled() = ffm { endpoint.isCancelled }

    override fun cancel() = ffm { Outcome.entries[endpoint.cancel().ordinal] }

    override fun reject(message: String) = ffm { Outcome.entries[endpoint.reject(message).ordinal] }

    override fun resolve(value: Any) = ffm { Outcome.entries[endpoint.resolve(value.encodeValue()).ordinal] }
}

private class JEngine(val engine: JavaEngine) : Engine, AutoCloseable by engine {
    override fun copy() = ffm { JEngine(engine.copy()) }

    override fun export(path: String) = ffm { engine.exportDeclarations(Path.of(path)) }

    override fun compile(source: String, file: Boolean, cancel: Token?) = ffm {
        JProgram(if (file) engine.compileFile(Path.of(source), cancel.javaToken()) else engine.compileSource(source, cancel.javaToken()))
    }

    override fun load(bytes: ByteArray, companions: List<ByteArray>?, cancel: Token?) = ffm {
        JProgram(if (companions == null) engine.loadBytes(bytes, cancel.javaToken())
            else engine.loadPackage(bytes, cancel.javaToken(), *companions.toTypedArray()))
    }
}

internal class JFunction(val fn: Func) : FunctionHandle, AutoCloseable by fn {
    override fun signature() = ffm { fn.signature().let { s -> Signature(s.parameters().map { it.kotlinType() }, s.result().kotlinType()) } }
}

private class JProgram(val program: JavaProgram) : Program, AutoCloseable by program {
    override fun copy() = ffm { JProgram(program.copy()) }

    override fun predecessor(): ByteArray? = ffm { program.patchPredecessor().orElse(null) }

    override fun prepare(bytes: ByteArray, owners: List<ModuleIdentity>, cancel: Token?) = ffm {
        JHandle(program.preparePatch(bytes, cancel.javaToken(), *owners.map { Identity(it.packageId, it.segments) }.toTypedArray()))
    }

    override fun publish(draft: Handle, cancel: Token?) = ffm { program.publish(draft.get(), cancel.javaToken()) }

    override fun reload(source: String, cancel: Token?) = ffm { program.reloadSource(source, cancel.javaToken()) }

    override fun bind(path: String, mode: CallMode, expected: Signature?, optional: Boolean) = ffm {
        val kind = JavaProgram.Mode.valueOf(mode.name.uppercase())
        if (optional) program.tryBind(path, kind, expected?.encode()).orElse(null)?.let(::JFunction)
        else JFunction(program.bind(path, kind, expected?.encode()))
    }

    override fun host(path: String) = ffm { JHandle(program.bindHostType(path)) }

    override fun actor(limits: Limits?, fixed: Boolean, data: Any?) = ffm { JActor(program.actor(limits?.encode(), fixed, data)) }
}
