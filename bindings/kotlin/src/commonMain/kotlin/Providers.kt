package kagari

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

class EngineBuilder internal constructor() {
    var jit = KagariJitMode.Off
    var std = 0
    var limits: Limits? = null
    var requirePatchSupport = false
    internal val modules = mutableListOf<ModuleBuilder>()

    fun module(path: String, configure: ModuleBuilder.() -> Unit) {
        modules += ModuleBuilder(path).apply(configure)
    }
}

class Arguments internal constructor(private val values: List<Any>) : List<Any> by values {
    fun i32(i: Int) = get(i) as Int

    fun u32(i: Int) = get(i) as UInt

    fun u64(i: Int) = get(i) as ULong

    fun root(i: Int) = get(i) as KagariRoot

    fun string(i: Int) = get(i) as String
}

typealias Provider = (KagariContext, Arguments) -> Any
typealias PendingProvider = suspend CoroutineScope.(Arguments, ProducerCancel, KagariCompleter) -> Unit

internal class FunctionSpec(
    val name: String, val signature: Signature, val callbacks: List<Signature> = emptyList(),
    val sync: Provider? = null, val pending: PendingProvider? = null
) {
    fun invoke(context: Context, args: List<Any>): Any {
        val ctx = KagariContext(context, checkNotNull(Platform.current))
        return try {
            val result = sync!!(ctx, Arguments(args.map { ctx.wrap(it) }))
            ctx.unwrap(if (result is String) ctx.newString(result) else result)
        } finally { ctx.active = false }
    }

    // Ownership of a retained endpoint transfers here before the upcall returns.
    fun start(args: List<Any>, endpoint: Endpoint) {
        val worker = KagariCompleter(endpoint)
        try {
            val job = checkNotNull(Platform.current).workers.launch {
                try {
                    coroutineScope { pending!!(Arguments(args), ProducerCancel(worker), worker) }
                } catch (failure: Throwable) {
                    worker.fail(failure)
                }
            }
            job.invokeOnCompletion { runCatching { worker.close() } }
        } catch (failure: Throwable) {
            worker.use { it.fail(failure) }
        }
    }
}

class ProducerCancel internal constructor(private val worker: KagariCompleter) {
    val isCancelled: Boolean get() = worker.isCancelled
}

/** Retain an independent reference before handing the endpoint to another worker. */
class KagariCompleter internal constructor(private val endpoint: Endpoint) : AutoCloseable by endpoint {
    fun retain() = KagariCompleter(endpoint.retain())
    val isCancelled: Boolean get() = endpoint.cancelled()

    fun resolve(value: Any) = endpoint.resolve(value)

    fun reject(message: String) = endpoint.reject(message)

    fun cancel() = endpoint.cancel()

    suspend fun completeWith(block: suspend () -> Any): Outcome = try {
        resolve(block())
    } catch (failure: Throwable) {
        if (failure is CancellationException) cancel() else reject(failure.toString())
    }

    internal fun fail(failure: Throwable) {
        runCatching { if (failure is CancellationException) cancel() else reject(failure.toString()) }
    }
}

class ModuleBuilder internal constructor(internal val path: String) {
    internal val functions = mutableListOf<FunctionSpec>()
    internal val hosts = mutableListOf<HostBuilder<*>>()

    fun fn(name: String, params: List<KagariType>, ret: KagariType, callbacks: List<Signature> = emptyList(), invoke: Provider) {
        functions += FunctionSpec(name, Signature(params.toList(), ret), callbacks.toList(), sync = invoke)
    }

    fun pendingFn(name: String, params: List<KagariType>, ret: KagariType, invoke: PendingProvider) {
        functions += FunctionSpec(name, Signature(params.toList(), ret), pending = invoke)
    }

    fun <T : Any> hostType(name: String, configure: HostBuilder<T>.() -> Unit) {
        hosts += HostBuilder<T>(name).apply(configure)
    }
}

internal class FieldSpec(
    val name: String, val type: KagariType, val get: (Any) -> Any,
    val prepare: ((Any, Any) -> Any)?, val commit: ((Any, Any) -> Unit)?, val drop: ((Any) -> Unit)?
)

internal class MethodSpec(
    val name: String, val signature: Signature, val access: HostAccess, val invoke: (Any, Arguments) -> Any
)

/**
 * Getters, preparation and shared methods must not mutate. Commit must be infallible.
 * Native and Android have 256 static field and 256 method trampolines per receiver type:
 * the ABI passes the receiver, but no member-specific userdata.
 */
@Suppress("UNCHECKED_CAST")
class HostBuilder<T : Any> internal constructor(internal val name: String) {
    internal val fields = mutableListOf<FieldSpec>()
    internal val methods = mutableListOf<MethodSpec>()

    fun <V : Any> field(name: String, type: KagariType, get: (T) -> V, set: ((T, V) -> Unit)? = null) {
        if (set == null) fields += FieldSpec(name, type, { get(it as T) }, null, null, null)
        else preparedField(name, type, get, { _, v -> v }, set)
    }

    fun <V : Any, S : Any> preparedField(
        name: String, type: KagariType, get: (T) -> V, prepare: (T, V) -> S,
        commit: (T, S) -> Unit, drop: (S) -> Unit = {}
    ) {
        fields += FieldSpec(name, type, { get(it as T) }, { p, v -> prepare(p as T, v as V) },
            { p, s -> commit(p as T, s as S) }, { drop(it as S) })
    }

    fun method(name: String, access: HostAccess, params: List<KagariType>, ret: KagariType, invoke: (T, Arguments) -> Any) {
        methods += MethodSpec(name, Signature(params.toList(), ret), access) { p, args -> invoke(p as T, args) }
    }
}

class KagariContext internal constructor(private val ctx: Context, private val actor: KagariRuntime) {
    private val thread = Platform.thread()
    internal var active = true

    private fun live(): Context {
        if (thread != Platform.thread() || !active || Platform.current !== actor) state("Expired or foreign context")
        return ctx
    }

    internal fun wrap(value: Any): Any = if (value is Lease) KagariRoot(actor, value, this) else value

    internal fun unwrap(value: Any): Any = if (value is KagariRoot) value.borrow(actor, this) else value
    val actorData: Any? get() = live().data()
    val isCancelled: Boolean get() = live().cancelled()

    fun setError(message: String) = live().error(message)

    fun newString(text: String) = KagariRoot(actor, live().string(text), this)

    fun copyString(root: KagariRoot) = live().copyString(root.borrow(actor, this))

    fun retain(root: KagariRoot) = actor.root(live().retain(root.borrow(actor, this)))

    fun retainCallback(root: KagariRoot) = KagariCallbackRoot(actor, live().retain(root.borrow(actor, this)))

    fun callCallback(root: KagariRoot, vararg args: Any) = wrap(live().call(root.borrow(actor, this), args.map(::unwrap)))
}
