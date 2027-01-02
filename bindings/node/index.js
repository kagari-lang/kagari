'use strict'
const { n, failure, Resource, handle, handles, token, signature, schema, spec, text, bytes, args, input, output, arrays, callbackArgs, api } = require('./types')
const { ModuleBuilder, dispatch, slots, Completer, Context } = require('./providers')
const { T, BusyError, Unsupported } = api
const jobs = n.jobs()
const capabilities = () => new Set(n.capabilities())
function source() { if (!n.compile) throw new Unsupported('source disabled') }

class EngineBuilder {
  #config
  #modules = []
  #registry = { providers: [], hosts: new Map() }
  constructor(options = {}) {
    this.#config = { jit: 'off', std: 'none', requirePatchSupport: false, overflowChecks: true, ...options }
  }
  addModule(path, configure) {
    const { providers, hosts } = this.#registry
    const builder = new ModuleBuilder(path, providers, hosts)
    try {
      configure(builder)
      this.#modules.push(handle(builder))
    } finally { builder.close() }
    return this
  }
  build(options) {
    const registry = this.#registry
    if (!registry) throw new Error('builder consumed')
    this.#registry = undefined
    return new Engine(n.build(this.#config, this.#modules.splice(0), token(options)), registry)
  }
}

class Engine extends Resource {
  #registry
  constructor(native, registry) { super(native); this.#registry = registry }
  close() { super.close(); this.#registry = undefined }
  loadBytes(data, options) { return this.loadPackage(data, [], options) }
  loadPackage(data, companions, options) {
    return new Program(n.load(handle(this), bytes(data), Array.from(companions, bytes), token(options)), this.#registry)
  }
  compileSource(value, options) { return this.#compile(value, false, options) }
  compileFile(path, options) { return this.#compile(path, true, options) }
  #compile(value, file, options) {
    source()
    return new Program(n.compile(handle(this), text(value), file, token(options)), this.#registry)
  }
  exportDeclarations(dir) { source(); n.exportDeclarations(handle(this), text(dir)) }
  exportBytes(value, options) { source(); return n.exportBytes(handle(this), text(value), token(options)) }
}

class ModuleIdentity {
  constructor(packageId, segments = []) {
    this.packageId = text(packageId)
    this.segments = Object.freeze(Array.from(segments, text))
    Object.freeze(this)
  }
}
class PreparedUpdate extends Resource {}
class HostType extends Resource {
  constructor(native, fields) { super(native); this.fields = fields }
}
class Func extends Resource {
  constructor(binding, sig, isAsync) {
    super(binding.func)
    this.params = sig?.params ?? Object.freeze(binding.params.map(k => T[k]))
    this.ret = sig?.ret ?? T[binding.ret]
    this.isAsync = isAsync
    Object.freeze(this)
  }
}
class Program extends Resource {
  #registry
  constructor(native, registry) { super(native); this.#registry = registry }
  close() { super.close(); this.#registry = undefined }
  get patchPredecessor() { return n.predecessor(handle(this)) ?? null }
  preparePatch(data, owners, options) {
    const list = Array.from(owners, o => new ModuleIdentity(o.packageId, o.segments))
    return new PreparedUpdate(n.prepare(handle(this), bytes(data), list, token(options)))
  }
  publish(draft, options) { n.publish(handle(this), handle(draft), token(options)) }
  reloadSource(value, options) { source(); n.reload(handle(this), text(value), token(options)) }
  #bind(path, sig, async, optional) {
    if (sig !== undefined) sig = signature(sig)
    const found = n.lookup(handle(this), text(path), async, optional, sig && schema(sig))
    return found ? new Func(found, sig, async) : null
  }
  bind(path, sig) { return this.#bind(path, sig, false, false) }
  tryBind(path, sig) { return this.#bind(path, sig, false, true) }
  bindAsync(path, sig) { return this.#bind(path, sig, true, false) }
  tryBindAsync(path, sig) { return this.#bind(path, sig, true, true) }
  createRuntime({ fixed = false, data } = {}) {
    return new Runtime(n.actor(handle(this), fixed), this.#registry.providers, data)
  }
  hostType(path) { return new HostType(n.hostType(handle(this), text(path)), this.#registry.hosts.get(path)) }
}

const DriveStatus = Object.freeze({ Idle: 'Idle', Runnable: 'Runnable', Waiting: 'Waiting' })
class Task extends Resource {
  #actor
  #ret
  #detach
  constructor(native, actor, ret, signal) {
    super(native)
    this.#actor = actor
    this.#ret = ret
    if (signal) {
      const abort = () => n.cancelTask(native)
      signal.addEventListener('abort', abort, { once: true })
      if (signal.aborted) abort()
      this.#detach = () => signal.removeEventListener('abort', abort)
    }
  }
  poll() { return n.poll(handle(this)) }
  cancel() { n.cancelTask(handle(this)) }
  takeResult() {
    if (!this.poll()) throw new Error('task pending')
    try { return output(n.take(handle(this.#actor), handle(this)), this.#ret) }
    finally { this.#detach?.() }
  }
  close() { this.#detach?.(); this.#detach = this.#actor = undefined; super.close() }
}
class Registration extends Resource {
  constructor(native, id) { super(native); this.id = id; Object.freeze(this) }
}

class Runtime extends Resource {
  #state
  #next = 0
  #pending = new Map()
  #scheduled = false
  #worker = false
  #wake = 0
  #manualWake = {}
  #dispatch = request => dispatch(this.#state, request)
  constructor(native, providers, data) {
    super(native)
    this.#state = { providers, data: new Map([[0, data]]), objects: new Map() }
  }
  #open() {
    if (this.#worker) throw new BusyError('actor executing off-thread')
    return handle(this)
  }
  close() {
    if (!handles.has(this)) return
    n.close(this.#open())
    ++this.#wake
    this.#manualWake.callback = undefined
    this.#reject(new Error('actor closed'))
    this.#state = undefined
    super.close()
  }
  get data() { const id = n.data(this.#open()); return this.#state.data.get(id) }
  set data(value) {
    const id = n.data(this.#open(), this.#id())
    this.#state.data = new Map([[id, value]])
  }
  #id() {
    if (this.#next === 0xffffffff) throw new RangeError('receiver id exhausted')
    return ++this.#next
  }
  collect() { n.collect(this.#open()) }
  call(func, values = [], options) {
    return output(n.call(this.#open(), handle(func), args(func.params, values), token(options), this.#dispatch), func.ret)
  }
  async callOffThread(func, values = [], options = {}) {
    const actor = this.#open()
    if (this.#pending.size) throw new BusyError('actor driving tasks')
    const { signal } = options
    const cancel = token(options)
    const abort = () => n.cancel(cancel)
    const connection = n.connection()
    signal?.addEventListener('abort', abort, { once: true })
    this.#worker = true
    try {
      const value = await new Promise((resolve, reject) => {
        n.offThread(jobs, connection, actor, handle(func), args(func.params, values), cancel, () => {
          try {
            const result = n.serve(connection, this.#dispatch)
            if (result) resolve(result)
          } catch (e) { reject(e) }
        })
      })
      return output(value, func.ret)
    } catch (e) { throw failure(e) }
    finally {
      this.#worker = false
      signal?.removeEventListener('abort', abort)
    }
  }
  runEntry(options) {
    const { value, isErr } = n.entry(this.#open(), token(options), this.#dispatch)
    return { value: output(value), isErr }
  }
  getField(root, name, type, options) { return output(n.field(this.#open(), handle(root), text(name), token(options)), type) }
  setField(root, name, type, value, options) { n.setField(this.#open(), handle(root), text(name), input(type, value), token(options)) }
  arrayCopy(root, type) {
    const data = n.array(this.#open(), handle(root), spec(type).kind)
    return new arrays[type.kind](data.buffer, data.byteOffset, data.byteLength / arrays[type.kind].BYTES_PER_ELEMENT)
  }
  arrayWrite(root, type, view) {
    const Ctor = arrays[spec(type).kind]
    if (!Ctor || !(view instanceof Ctor)) throw new TypeError('wrong TypedArray element type')
    n.array(this.#open(), handle(root), type.kind, bytes(new Uint8Array(view.buffer, view.byteOffset, view.byteLength)))
  }
  registerHost(type, obj) {
    const id = this.#id()
    const reg = n.register(this.#open(), handle(type), { id, slots: slots(obj, type.fields) })
    this.#state.objects.set(id, obj)
    return new Registration(reg, id)
  }
  rootHost(reg) { return output(n.rootHost(this.#open(), handle(reg))) }
  removeHost(reg) {
    n.remove(this.#open(), handle(reg))
    this.#state.objects.delete(reg.id)
  }
  callScoped(func, type, obj, values = [], options) {
    const id = this.#id()
    const actor = this.#open()
    this.#state.objects.set(id, obj)
    try {
      return output(n.scoped(actor, handle(func), handle(type), { id, slots: slots(obj, type.fields) },
        args(func.params.slice(1), values), token(options), this.#dispatch), func.ret)
    } finally { this.#state.objects.delete(id) }
  }
  callCallback(root, values = [], options = {}) {
    const sig = options.signature ?? root.signature
    return output(n.callback(this.#open(), handle(root), callbackArgs(root, values, sig), token(options), this.#dispatch), sig.ret)
  }
  submit(func, values = [], options) {
    const task = n.submit(this.#open(), handle(func), args(func.params, values), token(options), this.#dispatch)
    return new Task(task, this, func.ret, options?.signal)
  }
  driveReady() { return n.drive(this.#open(), this.#dispatch) }
  setWaker(wake) {
    if (this.#pending.size) throw new BusyError('automatic driver owns waker')
    if (typeof wake !== 'function') throw new TypeError('expected wake callback')
    // A queued edge may be the only owner of a suspended Promise chain.
    const edge = { callback: wake }
    n.arm(this.#open(), () => {
      const notify = edge.callback
      edge.callback = undefined
      try { notify?.() } catch (e) { process.emitWarning(e instanceof Error ? e : 'wake callback failed') }
    }, false)
    this.#manualWake.callback = undefined
    this.#manualWake = edge
    ++this.#wake
  }
  async callAsync(func, values = [], options) {
    const task = this.submit(func, values, options)
    return new Promise((resolve, reject) => {
      this.#pending.set(task, { resolve, reject })
      this.#schedule()
    })
  }
  #reject(e) {
    for (const [task, { reject }] of this.#pending) { task.cancel(); task.close(); reject(e) }
    this.#pending.clear()
  }
  #schedule() {
    if (this.#scheduled || !this.#pending.size) return
    this.#scheduled = true
    setImmediate(() => {
      this.#scheduled = false
      if (!this.#pending.size) return
      try {
        const state = this.driveReady()
        for (const [task, { resolve, reject }] of this.#pending) {
          if (!task.poll()) continue
          this.#pending.delete(task)
          try { resolve(task.takeResult()) } catch (e) { reject(e) }
          finally { task.close() }
        }
        if (!this.#pending.size) return
        if (state === DriveStatus.Waiting) {
          this.#manualWake.callback = undefined
          const generation = ++this.#wake
          n.arm(this.#open(), () => { if (this.#wake === generation) this.#schedule() }, true)
        } else if (state === DriveStatus.Runnable) this.#schedule()
        else throw new Error('idle actor has pending tasks')
      } catch (e) { this.#reject(e) }
    })
  }
}

module.exports = { ...api, capabilities, EngineBuilder, ModuleBuilder, Engine, Program, ModuleIdentity, PreparedUpdate, Func,
  Runtime, HostType, Registration, Context, Completer, Task, DriveStatus }
