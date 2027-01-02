package dev.kagari;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.concurrent.ForkJoinPool;
import java.util.concurrent.atomic.AtomicBoolean;

/** One wake subscription for all futures on an actor. Only the scheduling flag
 * is touched by native wake threads. All task/map access holds the actor lock. */
final class Driver {
    private final Actor actor;
    final Executor executor;
    private final AtomicBoolean scheduled = new AtomicBoolean();
    private final LinkedHashMap<Task, CompletableFuture<Object>> pending = new LinkedHashMap<>();

    Driver(Actor actor, Executor executor) { this.actor = actor; this.executor = executor; }

    CompletableFuture<Object> observe(Task task) {
        var future = new CompletableFuture<Object>();
        pending.put(task, future);
        future.whenComplete((v, failure) -> { if (future.isCancelled()) schedule(); });
        schedule();
        return future;
    }

    private void schedule() {
        if (!scheduled.compareAndSet(false, true)) return;
        // Even a direct executor or CallerRunsPolicy must never drive on an upcall stack.
        ForkJoinPool.commonPool().execute(() -> {
            try { executor.execute(this::pump); }
            catch (Throwable failure) { fail(failure); }
        });
    }

    private void pump() {
        var deliver = new ArrayList<Runnable>();
        try {
            synchronized (actor) {
                scheduled.set(false);
                if (pending.isEmpty()) return;
                actor.healthy();
                if (actor.disposed()) return;
                for (var entry : pending.entrySet()) {
                    if (entry.getValue().isDone() && !entry.getKey().poll()) entry.getKey().cancel();
                }
                var state = actor.driveReady();
                var iterator = pending.entrySet().iterator();
                while (iterator.hasNext()) {
                    var entry = iterator.next();
                    var task = entry.getKey();
                    if (!task.poll()) continue;
                    var future = entry.getValue();
                    try {
                        Object result = task.takeResult();
                        deliver.add(() -> {
                            if (!future.complete(result) && result instanceof Root root) root.close();
                        });
                    } catch (KagariException ex) {
                        deliver.add(() -> future.completeExceptionally(ex));
                    }
                    iterator.remove();
                }
                if (pending.isEmpty()) actor.detach(this);
                else if (state == Actor.Drive.WAITING) actor.arm(this::schedule);
                else if (state == Actor.Drive.RUNNABLE) schedule();
                else throw KagariException.state("Idle with unfinished tasks");
            }
        } catch (Throwable failure) {
            fail(failure);
        } finally {
            // User continuations may submit more work, or close the actor.
            deliver.forEach(Runnable::run);
        }
    }

    void stop() { fail(KagariException.state("Actor closed")); }

    private void fail(Throwable failure) {
        ArrayList<CompletableFuture<Object>> futures;
        synchronized (actor) {
            actor.detach(this);
            futures = new ArrayList<>(pending.values());
            for (var task : pending.keySet()) task.close();
            pending.clear();
        }
        for (var future : futures) future.completeExceptionally(failure);
    }
}
