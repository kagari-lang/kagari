package dev.kagari;

import java.util.ArrayList;
import java.util.Map;
import java.util.concurrent.*;

import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.*;
import static java.util.concurrent.TimeUnit.SECONDS;
import static dev.kagari.Actor.Drive.*;
import static dev.kagari.Completer.Outcome.*;
import static dev.kagari.KagariException.Kind.*;
import static dev.kagari.Program.Mode.ASYNC;

class AsyncTest extends Suite {
    private final Map<Integer, Completer> workers = new ConcurrentHashMap<>();
    private String request;
    private Completer translate;
    private Program program;
    private Func fetch;
    private Actor actor;

    private void setup(String script) {
        sourceOnly();
        var module = own(new ModuleBuilder("game"));
        module.pending("request", INT, (args, done) -> {
            int id = (int) args[0];
            switch (id) {
                case -1 -> throw new AssertionError("startup");
                case -2 -> throw new Exception("refused");
                case -3 -> { return; }
                default -> workers.put(id, own(done.retain()));
            }
        }).pending("translate", TEXT, (args, done) -> {
            request = (String) args[0];
            translate = own(done.retain());
        });
        var engine = install(module);
        program = own(engine.compileSource(script, null));
        engine.close();
        fetch = own(program.bind("fetch", ASYNC, INT));
        actor = own(program.actor());
    }

    private static void drive(Actor a, Actor.Drive expected) {
        Actor.Drive state;
        do { state = a.driveReady(); } while (state == RUNNABLE);
        assertEquals(expected, state);
    }

    private Task park(Actor a, int id) {
        var task = own(a.submit(null, fetch, id));
        drive(a, WAITING);
        assertFalse(task.poll());
        assertFalse(workers.get(id).isCancelled());
        return task;
    }

    @Test void oneShotPartialReadinessAndImmediateRearm() throws Exception {
        setup(source("async"));
        drive(actor, IDLE);
        rejected(CANCELLED, () -> actor.submit(stopped(), fetch, 0));
        var token = own(new Cancel());
        var first = own(actor.submit(token, fetch, 0));
        token.trigger();
        var second = own(actor.submit(null, fetch, 1));
        var third = own(actor.submit(null, fetch, 2));
        assertTrue(workers.isEmpty());
        drive(actor, WAITING);
        assertEquals(3, workers.size());
        rejected(INVALID_STATE, first::takeResult);
        var wakes = new Semaphore(0);
        actor.setWaker(() -> wakes.release(10));
        actor.setWaker(() -> { wakes.release(); throw new AssertionError("isolated wake"); });
        assertEquals(ACCEPTED, workers.get(1).resolve(41));
        assertTrue(wakes.tryAcquire(3, SECONDS));
        assertFalse(second.poll());
        assertEquals(ALREADY_COMPLETED, workers.get(1).cancel());
        drive(actor, WAITING);
        assertFalse(first.poll());
        assertTrue(second.poll());
        assertFalse(third.poll());
        assertEquals(42, second.takeResult());
        rejected(INVALID_STATE, second::takeResult);
        assertEquals(ACCEPTED, workers.get(2).resolve(42));
        assertEquals(0, wakes.availablePermits());
        actor.setWaker(wakes::release);
        assertTrue(wakes.tryAcquire(3, SECONDS));
        drive(actor, WAITING);
        assertEquals(43, third.takeResult());
        actor.setWaker(wakes::release);
        assertEquals(ACCEPTED, workers.get(0).resolve(40));
        assertTrue(wakes.tryAcquire(3, SECONDS));
        drive(actor, IDLE);
        assertEquals(41, first.takeResult());
    }

    @Test void detachedStringAndProviderErrors() {
        setup(source("async"));
        var reply = own(program.bind("reply", ASYNC, TEXT));
        var text = own(actor.newString("a\0猫"));
        var task = own(actor.submit(null, reply, text));
        text.close();
        drive(actor, WAITING);
        System.gc();
        assertEquals("a\0猫", request);
        rejected(INVALID_ARGUMENT, () -> translate.resolve("\udfff"));
        rejected(INVALID_ARGUMENT, () -> translate.resolve(text));
        assertEquals(ACCEPTED, translate.resolve("é\0b"));
        assertEquals(ALREADY_COMPLETED, translate.resolve("late"));
        drive(actor, IDLE);
        assertEquals("é\0b", own((Root) task.takeResult()).string());
        var fail = park(actor, 0);
        rejected(INVALID_ARGUMENT, () -> workers.get(0).resolve("wrong type"));
        assertEquals(ACCEPTED, workers.get(0).reject("worker refused"));
        drive(actor, IDLE);
        assertTrue(rejected(HOST_CALLBACK, fail::takeResult).getMessage().contains("worker refused"));
        rejected(INVALID_STATE, fail::takeResult);
        for (int id : new int[]{-1, -2, -3}) {
            var startup = own(actor.submit(null, fetch, id));
            drive(actor, IDLE);
            rejected(id == -3 ? CANCELLED : HOST_CALLBACK, startup::takeResult);
        }
    }

    @Test void cancellationAndAbandonment() {
        setup(source("async"));
        var cold = own(actor.submit(null, fetch, 0));
        cold.cancel();
        drive(actor, IDLE);
        rejected(CANCELLED, cold::takeResult);
        assertTrue(workers.isEmpty());
        for (int i = 0; i < 5; i++) {
            var task = park(actor, i);
            var worker = workers.get(i);
            switch (i) {
                case 0 -> worker.close();
                case 1 -> { assertEquals(ACCEPTED, worker.cancel()); assertTrue(worker.isCancelled()); }
                case 2 -> { assertEquals(ACCEPTED, worker.resolve(41)); task.cancel(); }
                case 3 -> task.cancel();
                case 4 -> { task.close(); assertEquals(ACCEPTED, worker.resolve(1)); }
            }
            drive(actor, IDLE);
            if (i != 4) rejected(CANCELLED, task::takeResult);
            rejected(INVALID_STATE, task::poll);
            if (i == 3) {
                assertTrue(worker.isCancelled());
                assertEquals(RETIRED, worker.resolve(1));
            }
        }
    }

    @Test void admittedBodyAndFreshInnerCall() {
        String src = source("async").replace(".await + 1", ".await + 10 + current()") + "\nfn current() -> i32 { 1 }\n";
        setup(src);
        var original = own(actor.submit(null, fetch, 0));
        program.reloadSource(src.replace("+ 10", "+ 30").replace("{ 1 }", "{ 2 }"), null);
        var fresh = own(actor.submit(null, fetch, 1));
        drive(actor, WAITING);
        workers.values().forEach(worker -> assertEquals(ACCEPTED, worker.resolve(0)));
        drive(actor, IDLE);
        assertEquals(12, original.takeResult());
        assertEquals(32, fresh.takeResult());
    }

    private static Future<Completer.Outcome> compete(ExecutorService pool, CountDownLatch start, Completer worker, boolean cancel) {
        return pool.submit(() -> {
            try (worker) {
                assertTrue(start.await(3, SECONDS));
                return cancel ? worker.cancel() : worker.resolve(40);
            }
        });
    }

    @Test void competingWorkersAndRetirementRaces() throws Exception {
        setup(source("async"));
        try (var pool = Executors.newFixedThreadPool(2)) {
            for (int i = 0; i < 32; i++) {
                var task = park(actor, i);
                var start = new CountDownLatch(1);
                var endpoint = workers.get(i);
                var rpc = compete(pool, start, endpoint.retain(), false);
                var watchdog = compete(pool, start, endpoint.retain(), true);
                endpoint.close();
                start.countDown();
                var value = rpc.get(3, SECONDS);
                var cancel = watchdog.get(3, SECONDS);
                drive(actor, IDLE);
                if (value == ACCEPTED) {
                    assertEquals(ALREADY_COMPLETED, cancel);
                    assertEquals(41, task.takeResult());
                } else {
                    assertEquals(ALREADY_COMPLETED, value);
                    assertEquals(ACCEPTED, cancel);
                    rejected(CANCELLED, task::takeResult);
                }
            }
            for (int i = 32; i < 96; i++) {
                var a = own(program.actor());
                var task = park(a, i);
                var endpoint = workers.get(i);
                a.setWaker(() -> {});
                var start = new CountDownLatch(1);
                var rpc = compete(pool, start, endpoint.retain(), false);
                start.countDown();
                if (i % 2 == 0) {
                    a.close();
                    rejected(INVALID_STATE, task::poll);
                } else {
                    task.cancel();
                    drive(a, IDLE);
                    rejected(CANCELLED, task::takeResult);
                }
                var result = rpc.get(3, SECONDS);
                if (result != ACCEPTED) {
                    assertEquals(RETIRED, result);
                    assertTrue(endpoint.isCancelled());
                }
                endpoint.close();
                a.close();
            }
        }
    }

    @Test void shutdownDuringWake() throws Exception {
        setup(source("async"));
        park(actor, 0);
        var entered = new CountDownLatch(1);
        var resume = new CountDownLatch(1);
        actor.setWaker(() -> {
            entered.countDown();
            try { resume.await(5, SECONDS); }
            catch (InterruptedException ex) { Thread.currentThread().interrupt(); }
        });
        try (var pool = Executors.newSingleThreadExecutor()) {
            var rpc = compete(pool, new CountDownLatch(0), workers.get(0).retain(), false);
            assertTrue(entered.await(3, SECONDS));
            actor.close();
            int live = Userdata.liveCount();
            resume.countDown();
            assertEquals(ACCEPTED, rpc.get(3, SECONDS));
            assertEquals(live - 1, Userdata.liveCount());
        }
    }

    @Test void failedCancelledAndMistypedStages() throws Exception {
        sourceOnly();
        var module = own(new ModuleBuilder("game"));
        module.async("request", INT, args -> switch ((int) args[0]) {
            case 0 -> CompletableFuture.failedFuture(new IllegalArgumentException("offline"));
            case 1 -> CompletableFuture.completedFuture("not an integer");
            default -> {
                var cancelled = new CompletableFuture<Integer>();
                cancelled.cancel(false);
                yield cancelled;
            }
        }).async("translate", TEXT, args -> CompletableFuture.completedFuture(args[0]));
        var p = own(install(module).compileSource(source("async"), null));
        var a = own(p.actor());
        var fn = own(p.bind("fetch", ASYNC, INT));
        Executor direct = Runnable::run;
        for (int id = 0; id < 3; id++) {
            var future = a.callAsync(direct, null, fn, id);
            var failure = assertThrows(ExecutionException.class, () -> future.get(3, SECONDS));
            var error = assertInstanceOf(KagariException.class, failure.getCause());
            assertEquals(id == 2 ? CANCELLED : HOST_CALLBACK, error.kind);
            if (id == 0) assertTrue(error.getMessage().contains("offline"));
        }
    }

    @Test void futureBridgeNeverBlocksActorExecutor() throws Exception {
        sourceOnly();
        try (var serial = Executors.newSingleThreadExecutor(); var pool = Executors.newFixedThreadPool(4)) {
            var pending = new ArrayBlockingQueue<Completer>(2);
            var module = own(new ModuleBuilder("game"));
            module.pending("request", INT, (args, done) -> {
                var worker = done.retain();
                int id = (int) args[0];
                if (id < 0) { pending.add(worker); return; }
                // Half the replies themselves need this actor executor to progress.
                (id % 2 == 0 ? serial : pool).execute(() -> { try (worker) { worker.resolve(id + 1); } });
            }).async("translate", TEXT, args -> CompletableFuture.supplyAsync(() -> args[0] + "!", serial));
            var e = install(module);
            var p = own(e.compileSource(source("async"), null));
            var a = own(p.actor());
            var b = own(p.actor());
            var fn = own(p.bind("fetch", ASYNC, INT));
            var reply = own(p.bind("reply", ASYNC, TEXT));
            e.close();
            p.close();
            var jobs = new ArrayList<CompletableFuture<Object>>();
            for (int i = 0; i < 64; i++) {
                int id = i;
                var executor = i % 3 == 0 ? pool : serial;
                var target = i % 3 == 0 ? b : a;
                jobs.add(CompletableFuture.supplyAsync(() -> target.callAsync(executor, null, fn, id), executor)
                        .thenCompose(future -> future));
            }
            for (int i = 0; i < jobs.size(); i++) assertEquals(i + 2, jobs.get(i).get(5, SECONDS));
            var input = own(a.newString("猫\0"));
            var text = a.callAsync(serial, null, reply, input);
            input.close();
            assertEquals("猫\0!", own((Root) text.get(5, SECONDS)).string());
            var cancelled = a.callAsync(serial, null, fn, -1);
            var endpoint = own(java.util.Objects.requireNonNull(pending.poll(3, SECONDS)));
            assertTrue(cancelled.cancel(false));
            long deadline = System.nanoTime() + SECONDS.toNanos(3);
            while (!endpoint.isCancelled() && System.nanoTime() < deadline) Thread.sleep(1);
            assertTrue(endpoint.isCancelled());
            assertEquals(RETIRED, endpoint.resolve(7));
            var stopped = a.callAsync(serial, null, fn, -2);
            var late = own(java.util.Objects.requireNonNull(pending.poll(3, SECONDS)));
            a.close();
            assertThrows(ExecutionException.class, () -> stopped.get(3, SECONDS));
            assertEquals(RETIRED, late.resolve(8));
        }
    }
}
