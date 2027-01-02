package kagari

// Handles stay opaque even on the JVM: only the owning transport can unpack one.
internal interface Handle : AutoCloseable

internal interface Token : Handle {
    fun copy(): Token

    fun trigger()

    fun cancelled(): Boolean
}

internal interface Endpoint : Handle {
    fun retain(): Endpoint

    fun cancelled(): Boolean

    fun resolve(value: Any): Outcome

    fun reject(message: String): Outcome

    fun cancel(): Outcome
}

internal interface Engine : Handle {
    fun copy(): Engine

    fun export(path: String)

    fun compile(source: String, file: Boolean, cancel: Token?): Program

    fun load(bytes: ByteArray, companions: List<ByteArray>?, cancel: Token?): Program
}

internal interface Program : Handle {
    fun copy(): Program

    fun predecessor(): ByteArray?

    fun prepare(bytes: ByteArray, owners: List<ModuleIdentity>, cancel: Token?): Handle

    fun publish(draft: Handle, cancel: Token?)

    fun reload(source: String, cancel: Token?)

    fun bind(path: String, mode: CallMode, expected: Signature?, optional: Boolean): FunctionHandle?

    fun host(path: String): Handle

    fun actor(limits: Limits?, fixed: Boolean, data: Any?): Actor
}

internal interface FunctionHandle : Handle {
    fun signature(): Signature
}

internal interface Lease

internal interface Context {
    fun data(): Any?

    fun cancelled(): Boolean

    fun error(message: String)

    fun string(text: String): Lease

    fun copyString(root: Lease): String

    fun retain(root: Lease): Lease

    fun call(root: Lease, args: List<Any>): Any
}

internal interface Actor : Handle {
    fun data(data: Any?)

    fun entry(cancel: Token): Entry

    fun call(fn: FunctionHandle, args: List<Any>, cancel: Token): Any

    fun callback(root: Lease, args: List<Any>, cancel: Token): Any

    fun scoped(fn: FunctionHandle, type: Handle, payload: Any, args: List<Any>, cancel: Token): Any

    fun register(type: Handle, payload: Any): Handle

    fun remove(registration: Handle)

    fun proxy(registration: Handle): Lease

    fun string(text: String): Lease

    fun copyString(root: Lease): String

    fun clone(root: Lease): Lease

    fun drop(root: Lease)

    fun field(root: Lease, name: String): Any

    fun visit(root: Lease, type: KagariType, writable: Boolean, block: (Slice) -> Unit)

    fun submit(fn: FunctionHandle, args: List<Any>, cancel: Token): Observation

    fun drive(): Drive

    fun arm(wake: () -> Unit)
}

internal interface Observation : Handle {
    fun poll(): Boolean

    fun cancel()

    fun take(): Any
}

internal interface Slice {
    val size: Int

    fun read(index: Int): Any

    fun write(index: Int, value: Any)
}

internal expect object Platform {
    fun version(): Int

    fun capabilities(): Int

    fun token(): Token

    fun build(config: EngineBuilder): Engine
    var current: KagariRuntime?

    fun thread(): Any
}
