import init, {BrowserSession} from "./kagari_web.js"

function expect(value, expected, label) {
    if (value !== expected) throw Error(label + " expected " + expected + ", got " + value)
}

function status(json, expected) {
    const message = JSON.parse(json)
    expect(message.status, expected, json)
    return message
}

function run(actor, value) {
    status(actor.start(), "runnable")
    expect(status(actor.drive(), "complete").result.value, String(value), "entry")
}

async function test() {
    const runtime = await init()
    const actor = new BrowserSession()
    if (location.search === "?spin") {
        status(actor.compile(await (await fetch("compact-loop.kgr")).text()), "ready")
        status(actor.start(), "runnable")
        postMessage("ok")
        actor.drive()
        throw Error("infinite loop returned")
    }
    const bytes = async name => new Uint8Array(await (await fetch(name)).arrayBuffer())
    const base = await bytes("reload.kbc")
    status(actor.load_artifact(base), "ready")
    if (location.search === "?fatal") {
        WebAssembly.Table.prototype.get = () => { throw new WebAssembly.RuntimeError("test fault") }
        try { run(actor, 22) } catch (error) {
            if (error.message === "test fault") return
            throw error
        }
        throw Error("fatal trap was retried")
    }
    run(actor, 22)
    const start = actor.wasm_stats()
    expect(start[0] > 0n, true, "compiled entry " + start)
    const view = new Uint8Array(runtime.memory.buffer)
    runtime.memory.grow(1)
    expect(view.byteLength, 0, "old JS view")
    run(actor, 22)
    expect(actor.wasm_stats()[0] > start[0], true, "warm entry")
    const fixed = actor.fork_actor(true)
    const live = actor.fork_actor(false)
    run(fixed, 22)
    run(live, 22)
    const v2 = await bytes("second.kgp")
    status(actor.patch(await bytes("invalid.kgp"), true), "error")
    run(actor, 22)
    status(live.start(), "runnable")
    status(actor.patch(v2, true), "ready")
    const before = actor.wasm_stats()
    run(actor, 26)
    expect(actor.wasm_stats()[0] - before[0] >= 4n, true, "retained closure and successor " + actor.wasm_stats())
    expect(actor.wasm_stats()[1], before[1], "all four v1 and v2 frames compiled")
    run(fixed, 22)
    // A fork of v2 must not inherit slots held solely by a lagging v1 actor.
    const pinnedV2 = actor.fork_actor(true)
    run(pinnedV2, 39)
    const pinnedSlots = pinnedV2.wasm_stats()[2]
    expect(pinnedSlots < before[2], true, "fork omits superseded slots")
    expect(status(live.drive(), "complete").result.value, "26", "queued v1 entry selects v2 callees")
    run(live, 26)
    status(actor.patch(v2, true), "error")
    run(actor, 26)
    fixed.free()
    run(actor, 26)
    expect(actor.wasm_stats()[2] < before[2], true, "retired slots")
    status(actor.patch(await bytes("fallback.kgp"), false), "ready")
    const vm = actor.wasm_stats()[1]
    run(actor, 30)
    expect(actor.wasm_stats()[1] > vm, true, "VM trampoline")
    run(live, 30)
    run(pinnedV2, 39)
    expect(pinnedV2.wasm_stats()[2], pinnedSlots, "fixed v2 directory")
    pinnedV2.free()
    live.free()
    status(actor.reset(), "idle")
    expect(actor.wasm_stats()[2], 0n, "reset")
    for (const [object, key, failure] of [
        [WebAssembly.Table.prototype, "grow", new RangeError()],
        [WebAssembly, "Module", new WebAssembly.CompileError("CSP")],
    ]) {
        const original = object[key]
        object[key] = function () { throw failure }
        try { status(actor.load_artifact(base), "ready") } finally { object[key] = original }
        run(actor, 22)
        expect(actor.wasm_stats()[0], 0n, "declined before entry")
    }
    status(actor.compile(await (await fetch("wasm-reload.kgr")).text()), "ready")
    run(actor, 22)
    expect(actor.wasm_stats()[0] > 0n, true, "source JIT")
    if (actor.set_cancel_signal) {
        const source = await (await fetch("compact-loop.kgr")).text()
        for (const compiled of [true, false]) {
            const grow = WebAssembly.Table.prototype.grow
            if (!compiled) WebAssembly.Table.prototype.grow = () => { throw new RangeError() }
            try { status(actor.compile(source), "ready") } finally { WebAssembly.Table.prototype.grow = grow }
            const signal = new SharedArrayBuffer(1)
            expect(actor.set_cancel_signal(signal), true, "install signal")
            status(actor.start(), "runnable")
            postMessage(signal)
            expect(status(actor.drive(), "error").error.code, "KG_RUNTIME_CANCELLED", "cooperative cancellation")
            expect(actor.wasm_stats()[0] > 0n, compiled, "loop tier")
        }
    }
    actor.free()
}

test().then(() => postMessage("ok"), e => postMessage(String(e) + " " + e.stack))
