package kagari

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

internal object Threads {
    private val active = ThreadLocal<KagariRuntime>()
    var actor: KagariRuntime?
        get() = active.get()
        set(value) = if (value == null) active.remove() else active.set(value)
    val id: Any get() = Thread.currentThread()
}

// Never keep a local JNI reference after return. The C side sees non-dereferenced IDs.
internal object References {
    private val ids = AtomicLong()
    private val live = ConcurrentHashMap<Long, Box>()

    fun create(box: Box): Long {
        val id = ids.incrementAndGet()
        check(id > 0 && live.putIfAbsent(id, box) == null)
        return id
    }

    fun get(id: Long) = checkNotNull(live[id])

    fun dispose(id: Long) = checkNotNull(live.remove(id))

    fun count() = live.size
}
