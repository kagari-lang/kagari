package kagari

import kotlinx.atomicfu.locks.SynchronizedObject
import kotlinx.atomicfu.locks.synchronized

// All supported ABIs are little-endian LP64 or LLP64. Only pointers, size_t and
// fixed-width integers cross this boundary. No platform C long is assumed.
internal fun Long.size(): Int = if (this in 0..Int.MAX_VALUE.toLong()) toInt() else invalid("Length out of range")

internal fun Long.required(): Long = if (this != 0L) this else state("Null ABI handle")

internal fun Long.word() = C.get(this, 8)

internal fun Long.int() = C.get(this, 4).toInt()

internal fun Long.word(value: Long) = C.put(this, 8, value)

internal fun Long.int(value: Int) = C.put(this, 4, value.toLong())

internal fun Long.bytes(): ByteArray {
    val bytes = ByteArray((this + 8).word().size())
    if (bytes.isNotEmpty()) C.copyOut(word().required(), bytes)
    return bytes
}

internal fun Long.text() = bytes().decodeToString(throwOnInvalidSequence = true)

/** Refuse new borrows immediately, defer destruction until the last frame leaves. */
internal open class Owned(pointer: Long, private val free: (Long) -> Unit) : Handle {
    private val lock = SynchronizedObject()
    private val address = pointer.required()
    private var closed = false
    private var pins = 0

    internal fun pin(): Long = synchronized(lock) {
        if (closed) state("Closed handle")
        pins++
        address
    }

    internal fun consume(): Long = synchronized(lock) {
        if (closed || pins != 0) state("Closed or busy handle")
        closed = true
        address
    }

    internal fun release() {
        if (synchronized(lock) { --pins == 0 && closed }) free(address)
    }

    override fun close() {
        if (synchronized(lock) { if (closed) return; closed = true; pins == 0 }) free(address)
    }
}

internal class Frame : AutoCloseable {
    private val memory = mutableListOf<Long>()
    private val pins = mutableListOf<Owned>()
    val out = alloc(32)
    val err = out + 24

    fun alloc(size: Long): Long {
        if (size == 0L) return 0
        if (size !in 1..Int.MAX_VALUE.toLong()) invalid("Allocation too large")
        return C.alloc(size).required().also(memory::add)
    }

    fun pin(handle: Handle?): Long {
        if (handle == null) return 0
        val owned = handle as Owned
        return owned.pin().also { pins.add(owned) }
    }

    fun slice(bytes: ByteArray, dest: Long = alloc(16)): Long {
        val address = alloc(bytes.size.toLong())
        if (address != 0L) C.copyIn(address, bytes)
        dest.word(address)
        (dest + 8).word(bytes.size.toLong())
        return dest
    }

    fun slice(text: String, dest: Long = alloc(16)): Long {
        val encoded = try { text.encodeToByteArray(throwOnInvalidSequence = true) }
        catch (_: Exception) { invalid("Invalid Unicode string") }
        return slice(encoded, dest)
    }

    fun check(status: Int) {
        val error = err.word()
        if (status == 0 && error == 0L) return
        val actual = if (error != 0L) C.error_kind(error) else status
        try {
            val kind = KagariException.Kind.entries.first { it.status == actual }
            if (error == 0L) throw KagariException(kind, kind.name)
            val buffer = alloc(16)

            fun read(get: (Long, Long) -> Unit): String {
                get(buffer, error)
                return buffer.text()
            }
            throw KagariException(kind, read(C::error_message), read(C::error_code), read(C::error_location),
                read(C::error_conversion_stage), read(C::error_backtrace))
        } finally {
            if (error != 0L) C.error_free(error)
        }
    }

    fun bytes(): ByteArray {
        val owned = out.word().required()
        return try { C.bytes_slice(out, owned); out.bytes() } finally { C.bytes_free(owned) }
    }

    fun limits(limits: Limits?) = if (limits == null) 0L else alloc(16).also {
        it.word(limits.stackBytes)
        (it + 8).word(limits.heapBytes)
    }

    fun signature(sig: Signature, target: Long = alloc(24)): Long {
        val params = alloc(sig.params.size * 4L)
        sig.params.forEachIndexed { i, type -> (params + i * 4L).int(type.tag) }
        target.word(params)
        (target + 8).word(sig.params.size.toLong())
        (target + 16).int(sig.ret.tag)
        return target
    }

    fun root(lease: Lease) = alloc(16).also { (lease as RawRoot).write(it) }

    fun arguments(args: List<Any>) = alloc(args.size * 24L).also { dest ->
        args.forEachIndexed { i, value -> write(dest + i * 24L, value) }
    }

    override fun close() {
        memory.forEach { C.free(it) }
        pins.forEach { it.release() }
    }
}

internal inline fun <T> frame(block: Frame.() -> T) = Frame().use(block)

internal class RawRoot(val tag: Int, address: Long) : Lease {
    private val actor = address.word()
    private val slotGeneration = (address + 8).word()

    fun write(dest: Long) {
        dest.word(actor)
        (dest + 8).word(slotGeneration)
    }
}

internal fun bits(value: Any): Long = when (value) {
    Unit -> 0
    is Boolean -> if (value) 1 else 0
    is Byte -> value.toLong()
    is Short -> value.toLong()
    is Int -> value.toLong()
    is Long -> value
    is UByte -> value.toLong()
    is UShort -> value.toLong()
    is UInt -> value.toLong()
    is ULong -> value.toLong()
    is Float -> value.toRawBits().toLong()
    is Double -> value.toRawBits()
    is KagariChar -> value.scalar.toLong()
    else -> invalid("Expected an exact scalar")
}

internal fun scalar(tag: Int, bits: Long): Any = when (tag) {
    0 -> Unit
    1 -> bits != 0L
    2 -> bits.toByte()
    3 -> bits.toShort()
    4 -> bits.toInt()
    5 -> bits
    6 -> bits.toUByte()
    7 -> bits.toUShort()
    8 -> bits.toUInt()
    9 -> bits.toULong()
    10 -> Float.fromBits(bits.toInt())
    11 -> Double.fromBits(bits)
    12 -> KagariChar(bits.toInt())
    else -> invalid("Unknown scalar tag $tag")
}

internal fun write(address: Long, value: Any) {
    address.word(0)
    (address + 16).word(0)
    if (value is RawRoot) {
        address.int(value.tag)
        value.write(address + 8)
    } else {
        address.int(KagariType.of(value::class).tag)
        (address + 8).word(bits(value))
    }
}

internal fun read(address: Long): Any = when (val tag = address.int()) {
    13, 14, 15 -> RawRoot(tag, address + 8)
    19 -> (address + 8).text()
    10 -> Float.fromBits((address + 8).int())
    else -> scalar(tag, (address + 8).word())
}
