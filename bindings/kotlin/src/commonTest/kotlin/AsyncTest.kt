package kagari

import kagari.KagariException.Kind.*
import kagari.Outcome.*
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import kotlin.test.*

private suspend fun KagariRuntime.drain(): Drive {
    var status: Drive
    do { status = driveReady() } while (status == Drive.Runnable)
    return status
}

private class Rpc(resources: Resources) {
    val requests = Channel<Pair<Int, KagariCompleter>>(Channel.UNLIMITED)
    val engine = resources.own(KagariEngine.build {
        module("game") {
            pendingFn("request", integer.params, integer.ret) { args, _, done ->
                when (val id = args.i32(0)) {
                    -1 -> throw AssertionError("startup failed")
                    -2 -> launch { throw AssertionError("child failed") }
                    -3 -> kotlin.Unit
                    -4 -> done.completeWith { "wrong type" }
                    in 100..199 -> done.completeWith { delay(1); id }
                    else -> requests.send(id to done.retain())
                }
            }
            pendingFn("translate", listOf(KagariType.String), KagariType.String) { args, cancel, done ->
                launch {
                    done.completeWith {
                        delay(1)
                        check(!cancel.isCancelled)
                        args.string(0) + "!"
                    }
                }
            }
        }
    })
    val program = resources.own(engine.compileSource(source("async")))
    val actor = resources.own(program.createRuntime())
    val fetch = resources.own(program.bindAsync("fetch", integer.params, integer.ret))
    val reply = resources.own(program.bindUnary<String, String>("reply", CallMode.Async))

    suspend fun endpoint(id: Int): KagariCompleter {
        val (actual, worker) = requests.receive()
        assertEquals(id, actual)
        return worker
    }
}

class AsyncTest {
    @Test fun partialReadinessAndOneShotWake() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        val a = rpc.actor
        assertEquals(Drive.Idle, a.drain())
        rejected(CANCELLED) { a.submit(rpc.fetch, 0, cancel = stopped()) }
        val admission = own(KagariCancel())
        val first = own(a.submit(rpc.fetch, 0, cancel = admission))
        admission.trigger()
        assertTrue(rpc.requests.tryReceive().isFailure)
        assertEquals(Drive.Waiting, a.drain())
        val zero = own(rpc.endpoint(0))
        val second = own(a.submit(rpc.fetch, 1))
        assertEquals(Drive.Waiting, a.drain())
        val one = own(rpc.endpoint(1))
        assertFalse(first.poll())
        rejected(INVALID_STATE) { first.takeResult<Int>() }
        val wakes = Channel<Int>(Channel.UNLIMITED)
        a.setWaker { wakes.trySend(0) }
        a.setWaker { wakes.trySend(1); error("isolated wake") }
        rejected(INVALID_ARGUMENT) { one.resolve("bad") }
        assertEquals(Accepted, one.resolve(41))
        assertEquals(1, wakes.receive())
        assertEquals(AlreadyCompleted, one.cancel())
        assertFalse(second.poll())
        assertEquals(Drive.Waiting, a.drain())
        assertTrue(second.poll())
        assertEquals(42, second.takeResult<Int>())
        rejected(INVALID_STATE) { second.takeResult<Int>() }
        assertEquals(Accepted, zero.reject("refused"))
        assertTrue(wakes.tryReceive().isFailure)
        a.setWaker { wakes.trySend(2) }
        assertEquals(2, wakes.receive())
        assertEquals(Drive.Idle, a.drain())
        assertContains(rejected(HOST_CALLBACK) { first.takeResult<Int>() }.message!!, "refused")
    }

    @Test fun cancellationAndRetirement() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        val a = rpc.actor
        val cold = own(a.submit(rpc.fetch, 0))
        cold.cancel()
        assertEquals(Drive.Idle, a.drain())
        rejected(CANCELLED) { cold.takeResult<Int>() }
        assertTrue(rpc.requests.tryReceive().isFailure)
        for (i in 0..4) {
            val task = own(a.submit(rpc.fetch, i))
            assertEquals(Drive.Waiting, a.drain())
            val worker = own(rpc.endpoint(i))
            when (i) {
                0 -> worker.close()
                1 -> assertEquals(Accepted, worker.cancel())
                2 -> { assertEquals(Accepted, worker.resolve(41)); task.cancel() }
                3 -> task.cancel()
                4 -> { task.close(); assertEquals(Accepted, worker.resolve(41)) }
            }
            assertEquals(Drive.Idle, a.drain())
            if (i != 4) rejected(CANCELLED) { task.takeResult<Int>() }
            rejected(INVALID_STATE) { task.poll() }
            if (i == 3) {
                assertTrue(worker.isCancelled)
                assertEquals(Retired, worker.resolve(7))
            }
        }
    }

    @Test fun competingWorkersAndReload() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        val a = rpc.actor
        val old = own(a.submit(rpc.fetch, 0))
        rpc.program.reloadSource(source("async").replace(".await + 1", ".await + 10"))
        assertEquals(Drive.Waiting, a.drain())
        rpc.endpoint(0).use { assertEquals(Accepted, it.resolve(41)) }
        assertEquals(Drive.Idle, a.drain())
        assertEquals(42, old.takeResult<Int>())
        assertEquals(110, a.callAsync<Int>(rpc.fetch, 100))
        repeat(12) { id ->
            val task = own(a.submit(rpc.fetch, id))
            assertEquals(Drive.Waiting, a.drain())
            val worker = own(rpc.endpoint(id))
            val other = own(worker.retain())
            coroutineScope {
                val start = CompletableDeferred<Unit>()
                val rpcJob = async(Dispatchers.Default) { start.await(); worker.resolve(32) }
                val watchdog = async(Dispatchers.Default) { start.await(); other.cancel() }
                start.complete(Unit)
                val result = rpcJob.await()
                assertEquals(setOf(Accepted, AlreadyCompleted), setOf(result, watchdog.await()))
                assertEquals(Drive.Idle, a.drain())
                if (result == Accepted) assertEquals(42, task.takeResult<Int>())
                else rejected(CANCELLED) { task.takeResult<Int>() }
            }
        }
    }

    @Test fun suspendRpcAndWorkerFailures() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        val actor = rpc.actor
        rpc.program.close()
        rpc.engine.close()
        assertEquals("猫\u0000!", actor.callAsync<String>(rpc.reply, "猫\u0000"))
        for (id in listOf(-1, -2, -4)) rejected(HOST_CALLBACK) { actor.callAsync<Int>(rpc.fetch, id) }
        rejected(CANCELLED) { actor.callAsync<Int>(rpc.fetch, -3) }
        coroutineScope {
            val jobs = List(32) { async(Dispatchers.Default) { actor.callAsync<Int>(rpc.fetch, it + 100) } }
            assertEquals((101..132).toList(), jobs.awaitAll())
        }
    }

    @Test fun completionRacesRetirement() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        repeat(12) { id ->
            val actor = own(rpc.program.createRuntime())
            val task = own(actor.submit(rpc.fetch, id))
            assertEquals(Drive.Waiting, actor.drain())
            val worker = own(rpc.endpoint(id))
            val competitor = worker.retain()
            actor.setWaker { throw AssertionError("wake barrier") }
            coroutineScope {
                val start = CompletableDeferred<Unit>()
                val result = async(Dispatchers.Default) { competitor.use { start.await(); it.resolve(41) } }
                start.complete(Unit)
                if (id % 2 == 0) {
                    actor.close()
                    rejected(INVALID_STATE) { task.poll() }
                } else {
                    task.cancel()
                    assertEquals(Drive.Idle, actor.drain())
                    rejected(CANCELLED) { task.takeResult<Int>() }
                }
                when (result.await()) {
                    Accepted -> assertEquals(AlreadyCompleted, worker.cancel())
                    Retired -> assertTrue(worker.isCancelled)
                    AlreadyCompleted -> fail("Only one worker replied")
                }
            }
            actor.close()
        }
    }

    @Test fun structuredCancellationAndShutdown() = contract {
        if (!hasSource) return@contract
        val rpc = Rpc(this)
        val a = rpc.actor
        coroutineScope {
            val first = async { a.callAsync<Int>(rpc.fetch, 0) }
            val worker = own(rpc.endpoint(0))
            val peer = async { a.callAsync<Int>(rpc.fetch, 1) }
            val reply = own(rpc.endpoint(1))
            first.cancelAndJoin()
            assertTrue(worker.isCancelled)
            assertEquals(Retired, worker.resolve(4))
            assertEquals(Accepted, reply.resolve(41))
            assertEquals(42, peer.await())
            val timed = async { withTimeoutOrNull(200) { a.callAsync<Int>(rpc.fetch, 2) } }
            val late = own(rpc.endpoint(2))
            assertNull(timed.await())
            assertTrue(late.isCancelled)
            assertEquals(Retired, late.resolve(4))
            assertEquals(Drive.Idle, a.drain())
            val pending = async { rejected(INVALID_STATE) { a.callAsync<Int>(rpc.fetch, 3) } }
            val retired = own(rpc.endpoint(3))
            a.close()
            pending.await()
            assertEquals(Retired, retired.resolve(4))
        }
    }
}
