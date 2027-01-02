package kagari

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlin.reflect.KClass

class KagariException(
    val kind: Kind, message: String, val code: String = "", val location: String = "",
    val conversionStage: String = "", val backtrace: String = "", cause: Throwable? = null
) : RuntimeException(message, cause) {
    enum class Kind(val status: Int) {
        INVALID_ARGUMENT(1), INVALID_STATE(2), CONFIG(3), COMPILE(4), VERIFY(5), LINK(6), BIND(7),
        RELOAD_CONFLICT(8), RUNTIME_FAULT(9), CANCELLED(10), HOST_CALLBACK(11), UNSUPPORTED(12), PANIC(255)
    }
}

internal fun invalid(message: String): Nothing = throw KagariException(KagariException.Kind.INVALID_ARGUMENT, message)

internal fun state(message: String): Nothing = throw KagariException(KagariException.Kind.INVALID_STATE, message)

/** Unicode scalar, including supplementary characters which do not fit a Kotlin Char. */
data class KagariChar(val scalar: Int) {
    init {
        if (scalar !in 0..0x10ffff || scalar in 0xd800..0xdfff) invalid("Invalid Unicode scalar")
    }
}

enum class KagariType(val tag: Int, internal val carrier: KClass<*>) {
    Unit(0, kotlin.Unit::class), Bool(1, Boolean::class), I8(2, Byte::class), I16(3, Short::class),
    I32(4, Int::class), I64(5, Long::class), U8(6, UByte::class), U16(7, UShort::class),
    U32(8, UInt::class), U64(9, ULong::class), F32(10, Float::class), F64(11, Double::class),
    Char(12, KagariChar::class), Host(14, KagariHostRoot::class), Callback(15, KagariCallbackRoot::class),
    String(16, kotlin.String::class), Struct(17, KagariRoot::class), Array(18, KagariArrayRoot::class);

    companion object {
        fun of(type: KClass<*>) = entries.firstOrNull { it.carrier == type } ?: invalid("No exact carrier for $type")

        inline fun <reified T : Any> of() = of(T::class)
    }
}

enum class CallMode { Sync, Async, Scoped }

enum class KagariJitMode { Off, Eager, Tiered }

enum class HostAccess { Shared, Unique }

enum class Drive { Idle, Runnable, Waiting }

enum class Outcome { Accepted, AlreadyCompleted, Retired }

data class Entry(val value: Any, val scriptError: Boolean)

data class ModuleIdentity(val packageId: String, val segments: List<String> = emptyList())

data class Signature(val params: List<KagariType>, val ret: KagariType)

data class Limits(val stackBytes: Long, val heapBytes: Long) {
    init { if (stackBytes < 0 || heapBytes < 0) invalid("Negative runtime limit") }
}

object KagariStd {
    const val Collections = 1
    const val Math = 2
    const val Random = 4
    const val Json = 8
    const val Io = 16
    const val Debug = 32
    const val All = 63
}

class KagariCancel internal constructor(internal val token: Token) : AutoCloseable by token {
    constructor() : this(Platform.token())

    fun copy() = KagariCancel(token.copy())

    fun trigger() = token.trigger()
    val isCancelled: Boolean get() = token.cancelled()
}

class KagariEngine private constructor(private val engine: Engine) : AutoCloseable by engine {
    companion object {
        const val Source = 1
        const val Jit = 2
        const val Stdlib = 4
        const val Cancellation = 8
        val abiVersion: Int get() = Platform.version()
        val capabilities: Int get() = Platform.capabilities()

        fun has(mask: Int) = capabilities and mask == mask

        fun build(configure: EngineBuilder.() -> Unit = {}): KagariEngine {
            check(abiVersion == 1) { "Kagari C ABI 1 required" }
            return KagariEngine(Platform.build(EngineBuilder().apply(configure)))
        }
    }

    fun copy() = KagariEngine(engine.copy())

    fun exportDeclarations(directory: String) = engine.export(directory)

    fun compileSource(source: String, cancel: KagariCancel? = null) = KagariProgram(engine.compile(source, false, cancel?.token))

    fun compileFile(path: String, cancel: KagariCancel? = null) = KagariProgram(engine.compile(path, true, cancel?.token))

    fun loadBytes(bytes: ByteArray, cancel: KagariCancel? = null) = KagariProgram(engine.load(bytes, null, cancel?.token))

    fun loadPackage(root: ByteArray, companions: List<ByteArray>, cancel: KagariCancel? = null) =
        KagariProgram(engine.load(root, companions, cancel?.token))
}

class PreparedUpdate internal constructor(internal val handle: Handle) : AutoCloseable by handle

class KagariHostType internal constructor(internal val handle: Handle) : AutoCloseable by handle

class KagariRegisteredHost internal constructor(internal val handle: Handle) : AutoCloseable by handle

class KagariFunc internal constructor(internal val handle: FunctionHandle) : AutoCloseable by handle {
    val signature: Signature get() = handle.signature()
}

class KagariProgram internal constructor(private val program: Program) : AutoCloseable by program {
    fun copy() = KagariProgram(program.copy())

    fun patchPredecessor() = program.predecessor()

    fun preparePatch(patch: ByteArray, owners: List<ModuleIdentity>, cancel: KagariCancel? = null) =
        PreparedUpdate(program.prepare(patch, owners, cancel?.token))

    fun publish(draft: PreparedUpdate, cancel: KagariCancel? = null) = program.publish(draft.handle, cancel?.token)

    fun reloadSource(source: String, cancel: KagariCancel? = null) = program.reload(source, cancel?.token)

    fun bindHostType(path: String) = KagariHostType(program.host(path))

    fun bind(path: String, mode: CallMode = CallMode.Sync, expected: Signature? = null) =
        KagariFunc(checkNotNull(program.bind(path, mode, expected, false)))

    fun tryBind(path: String, mode: CallMode = CallMode.Sync, expected: Signature? = null): KagariFunc? =
        program.bind(path, mode, expected, true)?.let(::KagariFunc)

    fun bind(path: String, params: List<KagariType>, ret: KagariType, mode: CallMode = CallMode.Sync) =
        bind(path, mode, Signature(params, ret))

    fun tryBind(path: String, params: List<KagariType>, ret: KagariType, mode: CallMode = CallMode.Sync) =
        tryBind(path, mode, Signature(params, ret))

    fun bindAsync(path: String, params: List<KagariType>, ret: KagariType) = bind(path, params, ret, CallMode.Async)

    inline fun <reified R : Any> bindTyped(path: String, vararg params: KagariType, mode: CallMode = CallMode.Sync) =
        bind(path, params.toList(), KagariType.of<R>(), mode)

    inline fun <reified A : Any, reified R : Any> bindUnary(path: String, mode: CallMode = CallMode.Sync) =
        bindTyped<R>(path, KagariType.of<A>(), mode = mode)

    inline fun <reified A : Any, reified R : Any> tryBindUnary(path: String, mode: CallMode = CallMode.Sync) =
        tryBind(path, listOf(KagariType.of<A>()), KagariType.of<R>(), mode)

    fun createRuntime(
        dispatcher: CoroutineDispatcher = Dispatchers.Default, limits: Limits? = null,
        fixedRevision: Boolean = false, actorData: Any? = null
    ) = KagariRuntime(dispatcher.limitedParallelism(1), program.actor(limits, fixedRevision, actorData))
}
