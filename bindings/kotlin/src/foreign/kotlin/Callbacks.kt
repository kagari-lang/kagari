package kagari

import kotlinx.atomicfu.locks.SynchronizedObject
import kotlinx.atomicfu.locks.synchronized

internal class Box(val value: Any, val cleanup: () -> Unit = {})

internal inline fun <T> transfer(value: Any?, noinline cleanup: () -> Unit = {}, block: (Long) -> T): T {
    if (value == null) return block(0)
    val ref = References.create(Box(value, cleanup))
    return try { block(ref) } catch (failure: Throwable) {
        dispatch(0, 0, ref)
        throw failure
    }
}

internal inline fun <T> borrowed(value: Any, block: (Long) -> T): T {
    val ref = References.create(Box(value))
    return try { block(ref) } finally { References.dispose(ref) }
}

internal class Receiver(val type: HostBuilder<*>, val payload: Any)

private class Change(val field: FieldSpec, val state: Any)

internal object Loans {
    private val lock = SynchronizedObject()
    private val active = mutableListOf<Any>()

    fun lend(type: Handle, payload: Any): Receiver = synchronized(lock) {
        if (active.any { it === payload }) state("Payload already lent")
        active.add(payload)
        Receiver((type as TypeId).host, payload)
    }

    fun release(payload: Any) = synchronized(lock) { active.removeAt(active.indexOfFirst { it === payload }); Unit }
}

internal class Visitor(val type: KagariType, val visit: (Slice) -> Unit) {
    fun invoke(data: Long, count: Long) {
        val width = 1 shl when (type.tag) {
            2, 6 -> 0
            3, 7 -> 1
            4, 8, 10 -> 2
            else -> 3
        }
        visit(object : Slice {
            override val size = count.size()

            override fun read(index: Int) = scalar(type.tag, C.get(data + index.toLong() * width, width))

            override fun write(index: Int, value: Any) = C.put(data + index.toLong() * width, width, bits(value))
        })
    }
}

private fun snapshot(data: Long, count: Long) = List(count.size()) { read(data + it * 24L) }

// Outermost barrier includes conversion, diagnostics, wake and destructor paths.
// Operations correspond to the nine callback typedefs of kagari.h.
@Suppress("UNCHECKED_CAST")
internal fun dispatch(op: Int, slot: Int, a: Long, b: Long = 0, c: Long = 0, d: Long = 0, e: Long = 0): Int = try {
    if (op == 0) {
        if (a != 0L) References.dispose(a).cleanup()
    } else {
        val value = References.get(a).value
        when (op) {
            1 -> (value as () -> Unit)()
            2 -> write(e, (value as FunctionSpec).invoke(NativeContext(b), snapshot(c, d)))
            3 -> (value as FunctionSpec).start(snapshot(b, c), NativeEndpoint.retain(e, d))
            4 -> (value as Visitor).invoke(b, c)
            else -> {
                Platform.current!!.healthy()
                val receiver = value as Receiver
                val obj = receiver.payload
                when (op) {
                    5 -> write(b, receiver.type.fields[slot].get(obj))
                    6 -> {
                        val field = receiver.type.fields[slot]
                        val change = field.prepare!!(obj, read(b))
                        transfer(Change(field, change), { field.drop?.invoke(change) }) { c.word(it) }
                    }
                    7 -> write(d, receiver.type.methods[slot].invoke(obj, Arguments(snapshot(b, c))))
                    8 -> {
                        val change = References.get(b).value as Change
                        change.field.commit!!(obj, change.state)
                    }
                    else -> state("Unknown callback")
                }
            }
        }
    }
    0
} catch (failure: Throwable) {
    runCatching {
        when (op) {
            2 -> NativeContext(b).error(failure.toString())
            8 -> Platform.current?.failCommit(failure)
        }
    }
    11
}

private class NativeContext(val ctx: Long) : Context {
    override fun data() = C.ctx_actor_data(ctx).takeIf { it != 0L }?.let { References.get(it).value }

    override fun cancelled() = C.ctx_is_cancelled(ctx)

    override fun error(message: String) = frame { check(C.ctx_set_error(ctx, slice(message))) }

    override fun string(text: String) = frame { check(C.ctx_string_new(ctx, slice(text), out, err)); RawRoot(13, out) }

    override fun copyString(root: Lease) = frame { check(C.ctx_string_copy(ctx, root(root), out, err)); bytes().decodeToString() }

    override fun retain(root: Lease) = frame {
        check(C.ctx_root_retain(ctx, root(root), out, err))
        RawRoot((root as RawRoot).tag, out)
    }

    override fun call(root: Lease, args: List<Any>) = frame {
        check(C.ctx_call_callback(ctx, root(root), arguments(args), args.size.toLong(), out, err))
        read(out)
    }
}

private class NativeEndpoint private constructor(ptr: Long, val token: Long) : Owned(ptr, {
    C.completer_release(it)
    C.cancel_free(token)
}), Endpoint {
    companion object {
        fun retain(ptr: Long, token: Long): NativeEndpoint {
            val retained = C.completer_retain(ptr).required()
            try { return NativeEndpoint(retained, C.cancel_clone(token).required()) }
            catch (failure: Throwable) { C.completer_release(retained); throw failure }
        }
    }

    override fun retain() = frame { retain(pin(this@NativeEndpoint), token) }

    override fun cancelled() = frame { pin(this@NativeEndpoint); C.cancel_is_cancelled(token) }

    override fun reject(message: String) = frame {
        check(C.completer_reject(pin(this@NativeEndpoint), slice(message), out, err))
        Outcome.entries[out.int()]
    }

    override fun cancel() = frame {
        check(C.completer_cancel(pin(this@NativeEndpoint), out, err))
        Outcome.entries[out.int()]
    }

    override fun resolve(value: Any) = frame {
        val ptr = pin(this@NativeEndpoint)
        if (value is String) check(C.completer_resolve_bytes(ptr, slice(value), out, err))
        else {
            val item = alloc(24)
            write(item, value)
            check(C.completer_resolve_val(ptr, item, out, err))
        }
        Outcome.entries[out.int()]
    }
}
