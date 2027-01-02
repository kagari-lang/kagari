@file:OptIn(kotlinx.cinterop.ExperimentalForeignApi::class)
package kagari

import cnames.structs.KagariCancel as CCancel
import cnames.structs.KagariCompleter as CCompleter
import cnames.structs.KagariError as CError
import cnames.structs.KagariNativeCtx as CContext
import kagari.capi.KagariVal as CVal
import kotlinx.atomicfu.atomic
import kotlinx.cinterop.ByteVar
import kotlinx.cinterop.COpaquePointer
import kotlinx.cinterop.COpaquePointerVar
import kotlinx.cinterop.CPointer
import kotlinx.cinterop.CPointerVar
import kotlinx.cinterop.CValue
import kotlinx.cinterop.IntVar
import kotlinx.cinterop.LongVar
import kotlinx.cinterop.ShortVar
import kotlinx.cinterop.StableRef
import kotlinx.cinterop.addressOf
import kotlinx.cinterop.asStableRef
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.pointed
import kotlinx.cinterop.toCPointer
import kotlinx.cinterop.toLong
import kotlinx.cinterop.usePinned
import kotlinx.cinterop.value
import kotlin.native.concurrent.ThreadLocal
import platform.posix.calloc
import platform.posix.free
import platform.posix.memcpy

@ThreadLocal
internal object Threads {
    var actor: KagariRuntime? = null
    val id = Any()
}

internal val COpaquePointer?.address: Long get() = toLong()

internal fun opaque(address: Long): COpaquePointer? = address.toCPointer<ByteVar>()

internal object References {
    private val live = atomic(0)

    fun count() = live.value

    fun create(box: Box): Long {
        val id = StableRef.create(box).asCPointer().address
        live.incrementAndGet()
        return id
    }

    fun get(id: Long) = opaque(id)!!.asStableRef<Box>().get()

    fun dispose(id: Long): Box {
        val ref = opaque(id)!!.asStableRef<Box>()
        val value = ref.get()
        ref.dispose()
        live.decrementAndGet()
        return value
    }
}

internal fun C.alloc(size: Long) = calloc(1uL, size.toULong()).address

internal fun C.free(address: Long) = free(opaque(address))

internal fun C.get(address: Long, width: Int): Long = when (width) {
    1 -> address.toCPointer<ByteVar>()!!.pointed.value.toLong()
    2 -> address.toCPointer<ShortVar>()!!.pointed.value.toLong()
    4 -> address.toCPointer<IntVar>()!!.pointed.value.toLong()
    8 -> address.toCPointer<LongVar>()!!.pointed.value
    else -> invalid("Invalid read width")
}

internal fun C.put(address: Long, width: Int, bits: Long) {
    when (width) {
        1 -> address.toCPointer<ByteVar>()!!.pointed.value = bits.toByte()
        2 -> address.toCPointer<ShortVar>()!!.pointed.value = bits.toShort()
        4 -> address.toCPointer<IntVar>()!!.pointed.value = bits.toInt()
        8 -> address.toCPointer<LongVar>()!!.pointed.value = bits
        else -> invalid("Invalid write width")
    }
}

internal fun C.copyIn(address: Long, bytes: ByteArray) {
    bytes.usePinned { memcpy(opaque(address), it.addressOf(0), bytes.size.toULong()) }
}

internal fun C.copyOut(address: Long, bytes: ByteArray) {
    bytes.usePinned { memcpy(it.addressOf(0), opaque(address), bytes.size.toULong()) }
}

internal fun dropCallback(p: COpaquePointer?) { dispatch(0, 0, p.address) }

internal fun wakeCallback(p: COpaquePointer?) { dispatch(1, 0, p.address) }

internal fun commitCallback(p: COpaquePointer?, change: COpaquePointer?) { dispatch(8, 0, p.address, change.address) }

internal fun visitCallback(p: COpaquePointer?, read: COpaquePointer?, write: COpaquePointer?, n: ULong) =
    dispatch(4, 0, p.address, (write ?: read).address, n.toLong()).toUInt()

internal fun invokeCallback(
    p: COpaquePointer?, ctx: CPointer<CContext>?, args: CPointer<CVal>?, n: ULong,
    out: CPointer<CVal>?, err: CPointer<CPointerVar<CError>>?
) = dispatch(2, 0, p.address, ctx.address, args.address, n.toLong(), out.address).toUInt()

internal fun pendingCallback(
    p: COpaquePointer?, args: CPointer<CVal>?, n: ULong, token: CPointer<CCancel>?,
    done: CPointer<CCompleter>?, err: CPointer<CPointerVar<CError>>?
) = dispatch(3, 0, p.address, args.address, n.toLong(), token.address, done.address).toUInt()

internal fun prepareCallback(slot: Int, p: COpaquePointer?, value: CValue<CVal>, out: CPointer<COpaquePointerVar>?): UInt =
    try { memScoped { dispatch(6, slot, p.address, value.getPointer(this).address, out.address).toUInt() } }
    catch (_: Throwable) { 11u }
