// Private tables live outside Rust's own indirect function namespace.
const actors = new Map()
let next = 0

export function createActor(memory, runtime) {
    const table = new WebAssembly.Table({ element: "anyfunc", initial: 0 })
    if (next === 0xffffffff) throw new RangeError("actor identity exhausted")
    const id = ++next
    actors.set(id, { memory, runtime, table, images: new Map(), free: [] })
    return id
}

export function releaseActor(id) {
    actors.delete(id)
}

export function compileModule(bytes) {
    return new WebAssembly.Module(bytes)
}

export function linkImage(id, image, module, wires) {
    const { memory, runtime, table, images, free } = actors.get(id)
    const fallback = runtime.kagari_interpret
    const entries = module == null ? {} : new WebAssembly.Instance(module, {
        kagari: {
            memory,
            dispatch: table,
            kagari_transfer: runtime.kagari_transfer,
            kagari_f32_rem: runtime.kagari_f32_rem,
            kagari_f64_rem: runtime.kagari_f64_rem,
            kagari_hash_scalar: runtime.kagari_hash_scalar,
        },
    }).exports
    // Copy before allocating. Never retain a TypedArray across Runtime calls.
    const keys = Array.from(wires)
    const slots = new Map()
    if (free.length < keys.length) {
        const count = keys.length - free.length
        const first = table.grow(count)
        for (let i = 0; i < count; ++i) free.push(first + i)
    }
    try {
        for (const wire of keys) {
            const index = free.pop()
            slots.set(wire, index)
            table.set(index, entries["entry_" + wire] ?? fallback)
        }
    } catch (error) {
        for (const index of slots.values()) {
            table.set(index, null)
            free.push(index)
        }
        throw error
    }
    images.set(image, slots)
}

export function retire(id, image, wire) {
    const { images, table, free } = actors.get(id)
    const slots = images.get(image)
    const index = slots.get(wire)
    slots.delete(wire)
    if (!slots.size) images.delete(image)
    table.set(index, null)
    free.push(index)
}

export function selectSlot(id, image, wire) {
    const actor = actors.get(id)
    const slot = actor.images.get(image)?.get(wire)
    return slot === undefined ? 0 : slot + 1
}

export function invokeSlot(id, slot, ctx, windowBase, out) {
    const actor = actors.get(id)
    try {
        // No host view survives this call. Nested calls may grow memory.
        return actor.table.get(slot - 1)(ctx, windowBase, out)
    } catch (error) {
        actors.delete(id)
        throw error // terminal Worker fault, never retry
    }
}

export function setSignal(id, buffer) {
    if (typeof SharedArrayBuffer === "undefined" ||
        !(buffer instanceof SharedArrayBuffer) || !buffer.byteLength) return false
    actors.get(id).signal = new Uint8Array(buffer, 0, 1)
    return true
}

export function sample(id) {
    const signal = actors.get(id).signal
    return signal !== undefined && Atomics.load(signal, 0) !== 0
}
