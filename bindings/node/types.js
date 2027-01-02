'use strict'
const raw = require('./native').load()

class KagariError extends Error {
  constructor(message) { super(message); this.name = new.target.name }
}
class Trap extends KagariError {}
class Cancelled extends Trap {}
class BindError extends KagariError {}
class UpdateConflict extends KagariError {}
class BusyError extends KagariError {}
class Unsupported extends KagariError {}

function failure(e) {
  if (e instanceof KagariError) return e
  const message = e.message ?? String(e)
  const match = /^Trap:([^:]+):([^:]+):/.exec(message)
  if (match) {
    const [, kind, code] = match
    const Type = kind === 'Cancelled' ? Cancelled : Trap
    return Object.assign(new Type(message), { kind, code })
  }
  if (message.startsWith('Cancelled:')) return Object.assign(new Cancelled(message), { kind: 'Cancelled', code: e.code })
  const Type = { Bind: BindError, Busy: BusyError, Unsupported, UpdateConflict }[message.split(':', 1)[0]]
  return new (Type ?? KagariError)(message)
}

const n = Object.create(null)
for (const [name, fn] of Object.entries(raw)) {
  n[name] = (...args) => {
    try { return fn(...args) } catch (e) { throw failure(e) }
  }
}

// Native externals are finalizable. Dropping the last JS reference also
// releases roots when a consumer forgets to dispose a wrapper explicitly.
const handles = new WeakMap()
function handle(obj) {
  if (!handles.has(obj)) throw new TypeError('invalid or closed handle')
  return handles.get(obj)
}
class Resource {
  constructor(native) { handles.set(this, native) }
  close() { handles.delete(this) }
  [Symbol.dispose]() { this.close() }
}
class Root extends Resource {
  close() {
    if (handles.has(this)) n.releaseRoot(handle(this))
    super.close()
  }
}
class Struct extends Root {}
class HostObject extends Root {}
class CallbackRoot extends Root {
  constructor(native, sig) { super(native); this.signature = sig; Object.freeze(this) }
}
class Cancel extends Resource {
  constructor() { super(n.token()) }
  cancel() { n.cancel(handle(this)) }
  get cancelled() { return n.isCancelled(handle(this)) }
}

function token({ cancel, signal } = {}) {
  const t = cancel ? handle(cancel) : n.token()
  if (signal?.aborted) n.cancel(t)
  return t
}

const arrays = Object.freeze({ i8: Int8Array, i16: Int16Array, i32: Int32Array, i64: BigInt64Array,
  u8: Uint8Array, u16: Uint16Array, u32: Uint32Array, u64: BigUint64Array, f32: Float32Array, f64: Float64Array })
const descriptors = new WeakSet()
function descriptor(kind, extra = {}) {
  const d = Object.freeze({ kind, ...extra })
  descriptors.add(d)
  return d
}
function spec(d) {
  if (!descriptors.has(d)) throw new TypeError('expected explicit T descriptor')
  return d
}
function signature({ params, ret }) {
  return Object.freeze({ params: Object.freeze(Array.from(params, spec)), ret: spec(ret) })
}
function wire(d) {
  const { kind, path, signature: sig } = spec(d)
  return { kind, path, params: sig?.params.map(t => t.kind), ret: sig?.ret.kind }
}
function schema(sig) { return { params: sig.params.map(wire), ret: wire(sig.ret) } }
const T = {}
for (const k of [...Object.keys(arrays), 'bool', 'string', 'bytes', 'char', 'unit', 'root', 'struct', 'hostObj', 'callback']) {
  T[k] = descriptor(k)
}
T.structOf = path => descriptor('struct', { path: text(path) })
T.hostType = path => descriptor('hostObj', { path: text(path) })
T.callbackOf = sig => descriptor('callback', { signature: signature(sig) })
Object.freeze(T)

function text(value) {
  if (typeof value !== 'string' || /[\ud800-\udfff]/u.test(value)) throw new TypeError('expected well-formed Unicode string')
  return value
}
function bytes(value) {
  if (!(value instanceof Uint8Array)) throw new TypeError('expected Uint8Array')
  return new Uint8Array(value)
}
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
const encoder = new TextEncoder()
function input(type, v) {
  const { kind } = spec(type)
  switch (kind) {
    case 'unit': if (v === undefined) return { kind }; break
    case 'bool': if (typeof v === 'boolean') return { kind, flag: v }; break
    case 'char': if ([...text(v)].length === 1) return { kind, text: v }; break
    case 'string': return { kind, text: text(v) }
    case 'bytes': return { kind, text: decoder.decode(bytes(v)) }
    case 'i64': case 'u64':
      if (typeof v === 'bigint') {
        const cast = kind === 'i64' ? BigInt.asIntN : BigInt.asUintN
        if (cast(64, v) !== v) throw new RangeError(`${kind} overflow`)
        return { kind, big: v }
      }
      break
    case 'struct': case 'root': case 'hostObj': case 'callback': {
      const expected = { struct: Struct, root: Root, hostObj: HostObject, callback: CallbackRoot }[kind]
      if (v instanceof expected) return { kind, root: n.cloneRoot(handle(v)) }
      break
    }
    default:
      if (typeof v === 'number') return { kind, number: v }
  }
  throw new TypeError(`expected ${kind}`)
}
function args(types, values) {
  if (!Array.isArray(values) || values.length !== types.length) throw new TypeError(`expected ${types.length} arguments`)
  return types.map((t, i) => input(t, values[i]))
}
function output({ kind, value }, type) {
  if (type && spec(type).kind !== kind && !(type === T.root && kind === 'struct')) {
    if (type === T.bytes && kind === 'string') return encoder.encode(value)
    throw new TypeError(`expected ${type.kind}, got ${kind}`)
  }
  switch (kind) {
    case 'unit': return undefined
    case 'callback': return new CallbackRoot(value, type?.signature)
    case 'struct': return new Struct(value)
    case 'hostObj': return new HostObject(value)
    case 'root': return new Root(value)
    default: return value
  }
}
function callbackArgs(root, values, sig = root.signature) {
  if (!(root instanceof CallbackRoot) || !sig) throw new TypeError('callback signature required')
  return args(sig.params, values)
}

module.exports = { n, failure, Resource, handle, handles, token, spec, signature, wire, schema, text, bytes, args, input, output, arrays, callbackArgs,
  api: { KagariError, Trap, Cancelled, BindError, UpdateConflict, BusyError, Unsupported, Root, Struct, HostObject, CallbackRoot, Cancel, T } }
