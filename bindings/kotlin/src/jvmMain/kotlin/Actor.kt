package kagari

import dev.kagari.Actor as JavaActor
import dev.kagari.Context as JavaContext
import dev.kagari.Task

private fun Lease.javaRoot() = (this as JLease).value

private fun List<Any>.encode() = Array(size) { get(it).encodeValue() }

internal class JContext(private val ctx: JavaContext) : Context {
    override fun data(): Any? = ffm { ctx.actorData() }

    override fun cancelled() = ffm { ctx.isCancelled }

    override fun error(message: String) = ffm { ctx.setError(message) }

    override fun string(text: String) = ffm { JLease(ctx.newString(text)) }

    override fun copyString(root: Lease): String = ffm { ctx.copyString(root.javaRoot()) }

    override fun retain(root: Lease) = ffm { JLease(ctx.retain(root.javaRoot())) }

    override fun call(root: Lease, args: List<Any>) = ffm { ctx.callCallback(root.javaRoot(), *args.encode()).decodeValue() }
}

internal class JActor(private val actor: JavaActor) : Actor, AutoCloseable by actor {
    override fun data(data: Any?) = ffm { actor.setActorData(data) }

    override fun entry(cancel: Token) = ffm { actor.runEntry(cancel.javaToken()).let { Entry(it.value().decodeValue(), it.scriptError()) } }

    override fun call(fn: FunctionHandle, args: List<Any>, cancel: Token) = ffm {
        actor.call(cancel.javaToken(), (fn as JFunction).fn, *args.encode()).decodeValue()
    }

    override fun callback(root: Lease, args: List<Any>, cancel: Token) = ffm {
        actor.callCallback(cancel.javaToken(), root.javaRoot(), *args.encode()).decodeValue()
    }

    override fun scoped(fn: FunctionHandle, type: Handle, payload: Any, args: List<Any>, cancel: Token) = ffm {
        actor.callScoped(cancel.javaToken(), (fn as JFunction).fn, type.get(), payload, *args.encode()).decodeValue()
    }

    override fun register(type: Handle, payload: Any) = ffm { JHandle(actor.registerHost(type.get(), payload)) }

    override fun remove(registration: Handle) = ffm { actor.removeHost(registration.get()) }

    override fun proxy(registration: Handle) = ffm { JLease(actor.rootHost(registration.get())) }

    override fun string(text: String) = ffm { JLease(actor.newString(text)) }

    override fun copyString(root: Lease): String = ffm { actor.copyString(root.javaRoot()) }

    override fun clone(root: Lease) = ffm { JLease(actor.copy(root.javaRoot())) }

    override fun drop(root: Lease) = ffm { root.javaRoot().close() }

    override fun field(root: Lease, name: String) = ffm { actor.field(root.javaRoot(), name).decodeValue() }

    override fun visit(root: Lease, type: KagariType, writable: Boolean, block: (Slice) -> Unit) = ffm {
        actor.withSlice(root.javaRoot(), type.javaType(), writable) { loan ->
            block(object : Slice {
                override val size = Math.toIntExact(loan.length())

                override fun read(index: Int) = loan.get(index.toLong()).decodeValue()

                override fun write(index: Int, value: Any) = loan.set(index.toLong(), value.encodeValue())
            })
        }
    }

    override fun submit(fn: FunctionHandle, args: List<Any>, cancel: Token): Observation = ffm {
        JTask(actor.submit(cancel.javaToken(), (fn as JFunction).fn, *args.encode()))
    }

    override fun drive() = ffm { Drive.entries[actor.driveReady().ordinal] }

    override fun arm(wake: () -> Unit) = ffm { actor.setWaker(wake) }
}

private class JTask(val task: Task) : Observation, AutoCloseable by task {
    override fun poll() = ffm { task.poll() }

    override fun cancel() = ffm { task.cancel() }

    override fun take() = ffm { task.takeResult().decodeValue() }
}
