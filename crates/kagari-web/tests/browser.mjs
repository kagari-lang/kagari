// Run after the native fixture generator and wasm-bindgen --target web.
// node crates/kagari-web/tests/browser.mjs target/wa03-browser
import {spawn} from "node:child_process"
import {createServer} from "node:http"
import {readFile, mkdtemp, rm} from "node:fs/promises"
import {resolve, join} from "node:path"
import {once} from "node:events"

const root = resolve(process.argv[2])
const tests = new URL(".", import.meta.url)
const profile = await mkdtemp("target/worker-profile-")
const chrome = process.env.CHROME || (process.platform === "darwin"
    ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" : "chromium")
const page = `<script>
async function run(mode) {
    const worker = new Worker("/worker.js?" + mode, {type: "module"})
    try {
        await new Promise((ok, fail) => {
            worker.onmessage = ({data}) => {
                if (typeof data === "string") return data === "ok" ? ok() : fail(data)
                setTimeout(() => Atomics.store(new Uint8Array(data), 0, 1), 20)
            }
            worker.onerror = event => fail(event.message)
        })
    } finally {
        worker.terminate()
    }
}
async function test() {
    for (const mode of ["spin", "fatal", "fresh"]) await run(mode)
    return "ok"
}
test().catch(String).then(body => fetch("/result", {method:"POST", body}))
</script>`
const done = Promise.withResolvers()
const server = createServer(async (req, res) => {
    try {
        const path = new URL(req.url, "http://localhost").pathname
        if (path === "/result") {
            let body = ""
            for await (const part of req) body += part
            res.end()
            done.resolve(body)
            return
        }
        res.setHeader("Cross-Origin-Embedder-Policy", "require-corp")
        res.setHeader("Cross-Origin-Opener-Policy", "same-origin")
        if (path === "/") return res.end(page)
        if (!/^\/[\w./-]+$/.test(path) || path.includes("..")) throw Error()
        const file = path === "/worker.js" ? new URL("worker.js", tests)
            : path.endsWith(".kgr") ? new URL("fixtures" + path, tests)
            : /\.(kbc|kgp)$/.test(path) ? join("target/fixtures", path) : join(root, path)
        res.setHeader("Content-Type", path.endsWith(".wasm") ? "application/wasm" : "text/javascript")
        res.end(await readFile(file))
    } catch {
        res.writeHead(404).end()
    }
}).listen(0, "127.0.0.1")
await once(server, "listening")
const child = spawn(chrome, ["--headless", "--no-first-run", "--disable-background-networking",
    "--user-data-dir=" + resolve(profile), "http://127.0.0.1:" + server.address().port], {stdio: "ignore"})
child.on("error", done.reject)
child.on("exit", () => done.reject(Error("Chrome exited")))
const timeout = setTimeout(() => done.reject(Error("Worker timeout")), 120000)
try {
    const result = await done.promise
    if (result !== "ok") throw Error(result)
    console.log("Chromium Worker checks passed")
} finally {
    clearTimeout(timeout)
    child.kill()
    server.close()
    if (child.exitCode == null && child.pid) await once(child, "exit")
    await rm(profile, {recursive: true, force: true, maxRetries: 3})
}
