package kagari

import kotlinx.atomicfu.locks.SynchronizedObject
import kotlinx.atomicfu.locks.synchronized
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.yield
import kotlin.reflect.KClass

/** Operations may migrate between threads. Only a NativeCtx can reenter a busy actor. */
class KagariRuntime internal constructor(private val lane: CoroutineDispatcher, private val actor: Actor) : AutoCloseable {
    internal val workers = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    // AutoCloseable.close is not suspendable. It shares the same gate as lane turns;
    // never block a dispatcher waiting for a coroutine dispatched to that dispatcher.
    private val gate = SynchronizedObject()
    private var closed = false
    private var poison: KagariException? = null
    private var wake: CompletableDeferred<Unit>? = null
    private var observers = 0

    internal fun failCommit(cause: Throwable) {
        poison = KagariException(KagariException.Kind.HOST_CALLBACK, "Infallible Host commit threw", cause = cause)
    }

    internal fun healthy() { poison?.let { throw it } }

    private fun <T> enter(block: Actor.() -> T): T = synchronized(gate) {
        if (closed || Platform.current === this) state("Actor closed or busy")
        healthy()
        val previous = Platform.current
        Platform.current = this
        try {
            actor.block().also { healthy() }
        } catch (failure: KagariException) {
            if (failure.kind == KagariException.Kind.PANIC) poison = failure
            throw failure
        } finally { Platform.current = previous }
    }

    override fun close() {
        synchronized(gate) {
            if (closed) return
            if (Platform.current === this) state("Actor busy")
            closed = true
            actor.close()
            wake?.complete(Unit)
        }
        workers.cancel()
    }

    internal fun release(block: Actor.() -> Unit) = synchronized(gate) {
        if (!closed && poison == null) enter(block)
    }

    // A prompt cancellation on the dispatch back to the caller must not strand
    // an owned result already produced by the ABI.
    private suspend fun <T> dispatched(block: suspend () -> T): T {
        if (Platform.current === this) state("Use the callback context for reentry")
        var result: Any? = null
        try {
            return withContext(lane) { block().also { result = it } }
        } catch (failure: Throwable) {
            abandon(result)
            throw failure
        }
    }

    private fun abandon(value: Any?) {
        when (value) {
            is KagariTask -> release { retire(value.observation) }
            is KagariRegisteredHost -> value.use { release { remove(it.handle) } }
            is Entry -> abandon(value.value)
            is AutoCloseable -> value.close()
        }
    }

    private fun Actor.retire(task: Observation) {
        try {
            task.cancel()
            while (!task.poll() && drive() == Drive.Runnable) Unit
        } finally {
            task.close()
            wake?.complete(Unit)
        }
    }

    internal suspend fun <T> turn(block: Actor.() -> T): T = dispatched { enter(block) }

    private suspend fun <T> interruptible(cancel: KagariCancel?, block: Actor.(Token) -> T): T = dispatched {
        (cancel?.copy() ?: KagariCancel()).use { token ->
            suspendCancellableCoroutine { continuation ->
                continuation.invokeOnCancellation { runCatching { token.trigger() } }
                if (continuation.isActive) {
                    runCatching { enter { block(token.token) } }.fold(
                        { result -> continuation.resume(result) { _, lost, _ -> abandon(lost) } },
                        { failure -> continuation.resumeWith(Result.failure(failure)) }
                    )
                }
            }
        }
    }

    internal fun root(lease: Lease) = KagariRoot(this, lease)

    private fun KagariRoot.live() = borrow(this@KagariRuntime, null)

    private fun <R> arguments(args: Array<out Any>, block: (List<Any>) -> R): R {
        val temps = mutableListOf<Lease>()
        try {
            return block(args.map {
                when (it) {
                    is String -> actor.string(it).also(temps::add)
                    is KagariRoot -> it.live()
                    else -> it
                }
            })
        } catch (failure: KagariException) {
            if (failure.kind == KagariException.Kind.PANIC) poison = failure
            throw failure
        } finally { if (poison == null) temps.forEach(actor::drop) }
    }

    internal fun result(value: Any, type: KClass<*>): Any {
        val converted = when {
            value !is Lease -> value
            type == String::class -> try { actor.copyString(value) } finally { actor.drop(value) }
            type == KagariCallbackRoot::class -> KagariCallbackRoot(this, value)
            type == KagariArrayRoot::class -> KagariArrayRoot(this, value)
            type == KagariHostRoot::class -> KagariHostRoot(this, value)
            else -> root(value)
        }
        if (!type.isInstance(converted)) {
            if (value is Lease && converted is KagariRoot) actor.drop(value)
            invalid("Expected $type, got ${converted::class}")
        }
        return converted
    }

    suspend fun setActorData(data: Any?) = turn { data(data) }

    suspend fun runEntry(cancel: KagariCancel? = null) = interruptible(cancel) {
        val entry = entry(it)
        entry.copy(value = result(entry.value, Any::class))
    }

    suspend fun newString(text: String) = turn { root(string(text)) }

    suspend fun copyString(root: KagariRoot) = turn { copyString(root.live()) }

    suspend fun copy(root: KagariRoot) = turn { root(clone(root.live())) }

    suspend fun registerHost(type: KagariHostType, payload: Any) = turn { KagariRegisteredHost(register(type.handle, payload)) }

    suspend fun removeHost(registration: KagariRegisteredHost) = turn { remove(registration.handle) }

    suspend fun rootHost(registration: KagariRegisteredHost) = turn { KagariHostRoot(this@KagariRuntime, proxy(registration.handle)) }

    @PublishedApi
    internal suspend fun field(root: KagariRoot, name: String, type: KClass<*>) = turn { result(field(root.live(), name), type) }

    suspend inline fun <reified R : Any> getStructField(root: KagariRoot, name: String) = field(root, name, R::class) as R

    @PublishedApi
    internal suspend fun invoke(
        fn: KagariFunc?, callback: KagariRoot?, host: KagariHostType?, payload: Any?, args: Array<out Any>,
        type: KClass<*>, cancel: KagariCancel?
    ): Any = interruptible(cancel) { token ->
        arguments(args) { values ->
            result(when {
                callback != null -> callback(callback.live(), values, token)
                host != null -> scoped(fn!!.handle, host.handle, payload!!, values, token)
                else -> call(fn!!.handle, values, token)
            }, type)
        }
    }

    suspend inline fun <reified R : Any> call(fn: KagariFunc, vararg args: Any, cancel: KagariCancel? = null) =
        invoke(fn, null, null, null, args, R::class, cancel) as R

    suspend inline fun <reified R : Any> callCallback(callback: KagariRoot, vararg args: Any, cancel: KagariCancel? = null) =
        invoke(null, callback, null, null, args, R::class, cancel) as R

    suspend inline fun <reified R : Any> callScoped(
        fn: KagariFunc, host: KagariHostType, payload: Any, vararg args: Any, cancel: KagariCancel? = null
    ) = invoke(fn, null, host, payload, args, R::class, cancel) as R

    suspend fun <T : Any> withSlice(root: KagariRoot, kind: KagariType, writable: Boolean = false, visit: (NumericSlice<T>) -> Unit) {
        if (kind.tag !in 2..11) invalid("Expected a numeric kind")
        turn {
            visit(root.live(), kind, writable) {
                val slice = NumericSlice<T>(it, kind, writable)
                try { visit(slice) } finally { slice.invalidate() }
            }
        }
    }

    suspend fun withFloatSlice(root: KagariRoot, writable: Boolean = false, visit: (NumericSlice<Float>) -> Unit) =
        withSlice(root, KagariType.F32, writable, visit)

    suspend fun submit(fn: KagariFunc, vararg args: Any, cancel: KagariCancel? = null) = interruptible(cancel) { token ->
        KagariTask(this@KagariRuntime, arguments(args) { submit(fn.handle, it, token) })
    }

    suspend fun driveReady() = turn { drive().also { wake?.complete(Unit) } }

    suspend fun setWaker(callback: () -> Unit) = turn {
        if (observers != 0) state("Suspend calls own the waker")
        arm { runCatching(callback) }
    }

    suspend inline fun <reified R : Any> callAsync(fn: KagariFunc, vararg args: Any, cancel: KagariCancel? = null) =
        await(fn, args, R::class, cancel) as R

    @PublishedApi
    internal suspend fun await(fn: KagariFunc, args: Array<out Any>, type: KClass<*>, cancel: KagariCancel?): Any = dispatched {
        val task = submit(fn, *args, cancel = cancel)
        var taken = false
        synchronized(gate) { observers++ }
        try {
            var answer: Any? = null
            while (answer == null) {
                currentCoroutineContext().ensureActive()
                val signal = enter {
                    val status = drive()
                    if (task.observation.poll()) {
                        taken = true
                        answer = result(task.observation.take(), type)
                        null
                    } else if (status == Drive.Waiting) {
                        // All parked observers share a single one-shot registration.
                        wake?.takeUnless { it.isCompleted } ?: CompletableDeferred<Unit>().also { next ->
                            arm { next.complete(Unit) }
                            wake = next
                        }
                    } else null
                }
                if (answer == null) {
                    if (signal != null) signal.await() else yield()
                }
            }
            answer
        } finally {
            synchronized(gate) {
                observers--
                if (!taken) abandon(task)
                wake?.complete(Unit)
            }
        }
    }
}
