package kagari

import kotlin.reflect.KClass

open class KagariRoot internal constructor(
    internal val actor: KagariRuntime, private val lease: Lease, private val context: KagariContext? = null
) : AutoCloseable {
    private var closed = false

    internal fun borrow(owner: KagariRuntime, frame: KagariContext?): Lease {
        if (owner !== actor || frame !== context || closed) state("Expired or foreign root")
        return lease
    }

    suspend fun copy() = actor.copy(this)

    suspend fun string() = actor.copyString(this)

    override fun close() {
        if (context != null) state("Borrowed callback root")
        actor.release {
            if (!closed) {
                drop(lease)
                closed = true
            }
        }
    }
}

class KagariCallbackRoot internal constructor(actor: KagariRuntime, lease: Lease) : KagariRoot(actor, lease)

class KagariHostRoot internal constructor(actor: KagariRuntime, lease: Lease) : KagariRoot(actor, lease)

class KagariArrayRoot internal constructor(actor: KagariRuntime, lease: Lease) : KagariRoot(actor, lease)

/** Discarding an observation is not cancellation. Cancel and drive to retire a wait. */
class KagariTask internal constructor(private val actor: KagariRuntime, internal val observation: Observation) : AutoCloseable {
    suspend fun poll() = actor.turn { observation.poll() }

    suspend fun cancel() = actor.turn { observation.cancel() }

    suspend inline fun <reified R : Any> takeResult() = take(R::class) as R

    @PublishedApi
    internal suspend fun take(type: KClass<*>) = actor.turn { actor.result(observation.take(), type) }

    override fun close() = actor.release { observation.close() }
}

class NumericSlice<T : Any> internal constructor(private val slice: Slice, private val type: KagariType, val writable: Boolean) {
    private val thread = Platform.thread()
    private var active = true

    internal fun invalidate() { active = false }
    val size: Int get() {
        if (thread != Platform.thread() || !active) state("Expired or foreign numeric loan")
        return slice.size
    }

    @Suppress("UNCHECKED_CAST")
    operator fun get(index: Int): T {
        if (index !in 0 until size) throw IndexOutOfBoundsException()
        return slice.read(index) as T
    }

    operator fun set(index: Int, value: T) {
        if (index !in 0 until size) throw IndexOutOfBoundsException()
        if (!writable) state("Read-only slice")
        if (value::class != type.carrier) invalid("Wrong numeric type")
        slice.write(index, value)
    }
}
