'use strict'
const { n, signature, schema, wire, text, input, output, handle, handles, Resource, callbackArgs, api: { T } } = require('./types')

function message(e) {
  try { return String(e) } catch { return 'unprintable JS exception' }
}

let active
class Context {
  #check() { if (active?.context !== this) throw new Error('inactive callback context') }
  get data() { this.#check(); return active.data }
  checkCancel() { this.#check(); n.reenter([]) }
  callCallback(root, values = [], sig = root.signature) {
    this.#check()
    return output(n.reenter(callbackArgs(root, values, sig), handle(root)), sig.ret)
  }
}

class Completer extends Resource {
  #ret
  #controller = new AbortController()
  #subscription
  constructor(native, ret) {
    super(native)
    this.#ret = ret
    const controller = this.#controller
    this.#subscription = n.subscribe(native, () => controller.abort())
  }
  get signal() { return this.#controller.signal }
  get cancelled() { return n.cancelled(handle(this)) }
  #finish(outcome) { this.#subscription = undefined; return outcome }
  resolve(value) { return this.#finish(n.resolve(handle(this), input(this.#ret, value))) }
  reject(reason) { return this.#finish(n.reject(handle(this), message(reason))) }
  cancel() { return this.#finish(n.reject(handle(this))) }
  close() { if (handles.has(this)) this.cancel(); super.close() }
}

function dispatch(actor, request) {
  const previous = active
  active = undefined
  try {
    const { id, receiver, args, done } = request
    const { mode, sig, fn } = actor.providers[id]
    const values = args.map((v, i) => output(v, sig.params[i]))
    if (done) {
      const completion = new Completer(done, sig.ret)
      const reject = e => { if (handles.has(completion)) completion.reject(e) }
      try {
        if (mode === 'pending') {
          const result = fn(completion, ...values)
          if (result?.then) Promise.resolve(result).catch(reject)
        } else {
          Promise.resolve(fn(...values, completion.signal)).then(v => completion.resolve(v)).catch(reject)
        }
      } catch (e) { reject(e) }
      return { kind: 'unit' }
    }
    if (mode === 'context') {
      active = { context: new Context(), data: actor.data.get(receiver) }
      values.unshift(active.context)
    } else if (mode === 'method') values.unshift(actor.objects.get(receiver))
    const value = fn(...values)
    if (value?.then) {
      Promise.resolve(value).catch(() => {})
      throw new TypeError('synchronous provider returned a Promise')
    }
    return input(sig.ret, value)
  } catch (e) { return { kind: 'error', text: message(e) } }
  finally { active = previous }
}

// A field accessor and the SDK commit closure share a Rust cell. The Host
// object stays entirely in JS, including when the runtime moves to libuv.
const storage = new WeakMap()
function slots(obj, fields) {
  if (!storage.has(obj)) storage.set(obj, new Map())
  const map = storage.get(obj)
  return fields.map(({ name, type }) => {
    if (!map.has(name)) {
      const slot = n.slot(input(type, obj[name]))
      Object.defineProperty(obj, name, {
        enumerable: true, configurable: false,
        get: () => output(n.readSlot(slot), type),
        set: v => n.setSlot(slot, input(type, v)),
      })
      map.set(name, { type, slot })
    }
    const field = map.get(name)
    if (field.type !== type) throw new TypeError('incompatible Host field')
    return field.slot
  })
}

class ModuleBuilder extends Resource {
  #providers
  #hosts
  #path
  constructor(path, providers, hosts) {
    super(n.moduleBuilder(text(path)))
    this.#path = path
    this.#providers = providers
    this.#hosts = hosts
  }
  #save(mode, sig, fn) {
    if (typeof fn !== 'function') throw new TypeError('expected function')
    return this.#providers.push({ mode, sig, fn }) - 1
  }
  #add(mode, name, sig, fn) {
    sig = signature(sig)
    n.addFunction(handle(this), text(name), schema(sig), this.#save(mode, sig, fn), mode === 'async' || mode === 'pending')
    return this
  }
  addFn(name, sig, fn) { return this.#add('sync', name, sig, fn) }
  addContextFn(name, sig, fn) { return this.#add('context', name, sig, fn) }
  addAsyncFn(name, sig, fn) { return this.#add('async', name, sig, fn) }
  addPendingFn(name, sig, fn) { return this.#add('pending', name, sig, fn) }
  addHost(name, fields = {}) {
    const entries = Object.entries(fields).map(([key, f]) => ({ name: text(key), type: f.type, prepare: f.prepare, writable: f.writable }))
    n.addHost(handle(this), text(name), entries.map(f => ({
      name: f.name, ty: wire(f.type),
      prepare: f.writable ? this.#save('method', { params: [f.type], ret: T.unit }, f.prepare ?? (() => {})) : undefined,
    })))
    this.#hosts.set(`${this.#path}::${name}`, entries)
    return this
  }
  addMethod(owner, name, sig, fn, { unique = false } = {}) {
    sig = signature(sig)
    n.addMethod(handle(this), text(owner), text(name), schema(sig), this.#save('method', sig, fn), unique)
    return this
  }
}
module.exports = { ModuleBuilder, dispatch, slots, Completer, Context }
