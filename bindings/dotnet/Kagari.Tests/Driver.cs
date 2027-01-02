namespace Kagari.Tests;

[KagariModule("game")]
internal partial class Rpc
{
    internal readonly TaskCompletionSource Started = new(TaskCreationOptions.RunContinuationsAsynchronously);
    internal readonly TaskCompletionSource Cancelled = new(TaskCreationOptions.RunContinuationsAsynchronously);

    [KagariAsyncFn("request")]
    private async Task<int> Request(int id, CancellationToken token)
    {
        if (id < 0) throw new ArgumentException("RPC refused");
        if (id == 0)
        {
            using var registration = token.Register(() => Cancelled.TrySetResult());
            Started.TrySetResult();
            await Task.Delay(Deadline, token);
        }
        await Task.Delay(15, token);
        return id + 40;
    }

    [KagariAsyncFn("translate")]
    private async Task<string> Translate(string text)
    {
        await Task.Yield();
        return text + "é";
    }
}

public class Driver
{
    [SourceFact]
    public async Task GeneratedRpcAndTokenBridge()
    {
        var before = Handles.Count;
        var rpc = new Rpc();
        using (var builder = new EngineBuilder())
        using (var engine = builder.AddModule(rpc).Build())
        using (var program = engine.CompileSource(Source("async")))
        using (var actor = program.CreateRuntime())
        using (var fetch = program.Bind("fetch", new(Kind.I32, Kind.I32), CallKind.Async))
        using (var reply = program.Bind("reply", new(Kind.String, Kind.String), CallKind.Async))
        using (var input = actor.NewString("a\0猫"))
        using (var cancel = new CancellationTokenSource())
        {
            _ = actor.ArmWaker(); // No task queue yet: a dropped arm must not strand later calls.
            var one = actor.CallAsync<int>(fetch, [1]);
            var two = actor.CallAsync<int>(fetch, [2]);
            Assert.Equal("a\0猫é", await actor.CallAsync<string>(reply, [input]).WaitAsync(Deadline));
            Assert.Equal(42, await one.WaitAsync(Deadline));
            Assert.Equal(43, await two.WaitAsync(Deadline));
            var failure = await Assert.ThrowsAsync<KagariException>(() => actor.CallAsync<int>(fetch, [-1]).WaitAsync(Deadline));
            Assert.Equal(Status.HostCallback, failure.Status);
            Assert.Contains("RPC refused", failure.Message);
            var pending = actor.CallAsync<int>(fetch, [0], cancel.Token);
            await rpc.Started.Task.WaitAsync(Deadline);
            cancel.Cancel();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(() => pending.WaitAsync(Deadline));
            await rpc.Cancelled.Task.WaitAsync(Deadline);
            Assert.Equal(DriveStatus.Idle, actor.DriveReady());
        }
        Assert.Equal(before, Handles.Count);
    }

    private sealed class Host : IDisposable
    {
        internal readonly SharedProgram Program;
        internal readonly Function Fetch;
        internal readonly Dictionary<int, Completer> Requests = [];
        internal Host(string? source = null)
        {
            using var module = new ModuleBuilder("game");
            module.AddPendingFunction("request", new(Kind.I32, Kind.I32), (args, done) => Requests.Add(args[0].As<int>(), done));
            module.AddAsyncFunction("translate", new(Kind.String, Kind.String), (args, _) => Task.FromResult(args[0]));
            using var builder = new EngineBuilder();
            using var engine = builder.AddModule(module).Build();
            Program = engine.CompileSource(source ?? Source("async"));
            Fetch = Program.Bind("fetch", kind: CallKind.Async);
        }
        public void Dispose()
        {
            foreach (var done in Requests.Values) done.Dispose();
            Fetch.Dispose();
            Program.Dispose();
        }
    }

    private static DriveStatus Drive(Runtime actor)
    {
        for (int i = 0; i < 128; ++i)
        {
            var status = actor.DriveReady();
            if (status != DriveStatus.Runnable) return status;
        }
        throw new TimeoutException("Driver did not park");
    }

    [SourceFact]
    public void AdmittedBodyKeepsItsCodeButAdoptsInnerCalls()
    {
        var source = Source("async").Replace(".await + 1", ".await + 10 + version()") + "\nfn version() -> i32 { 1 }\n";
        using var host = new Host(source);
        using var actor = host.Program.CreateRuntime();
        using var old = actor.Submit(host.Fetch, [1]);
        host.Program.ReloadSource(source.Replace("+ 10", "+ 20").Replace("{ 1 }", "{ 2 }"));
        using var fresh = actor.Submit(host.Fetch, [2]);
        Assert.Equal(DriveStatus.Waiting, Drive(actor));
        Assert.Equal(Completion.Accepted, host.Requests[1].Resolve(0));
        Assert.Equal(Completion.Accepted, host.Requests[2].Resolve(0));
        Assert.Equal(DriveStatus.Idle, Drive(actor));
        Assert.Equal(12, old.TakeResult().As<int>());
        Assert.Equal(22, fresh.TakeResult().As<int>());
    }

    [SourceFact]
    public async Task PartialReadinessAndRearming()
    {
        using var host = new Host();
        using var actor = host.Program.CreateRuntime();
        Fails(Status.Cancelled, () => actor.Submit(host.Fetch, [0], new(true)));
        Assert.Equal(DriveStatus.Idle, Drive(actor));
        using var admission = new CancellationTokenSource();
        using var one = actor.Submit(host.Fetch, [1], admission.Token);
        admission.Cancel();
        using var two = actor.Submit(host.Fetch, [2]);
        using var three = actor.Submit(host.Fetch, [3]);
        Assert.Equal(DriveStatus.Waiting, Drive(actor));
        Assert.False(one.Poll());
        Fails(Status.InvalidState, () => one.TakeResult());
        var first = actor.ArmWaker();
        Assert.False(first.IsCompleted);
        Fails(Status.InvalidArgument, () => host.Requests[2].Resolve(true));
        Assert.Equal(Completion.Accepted, await Task.Run(() => host.Requests[2].Resolve(41)));
        await first.WaitAsync(Deadline);
        Assert.False(two.Poll());
        Assert.Equal(Completion.AlreadyCompleted, host.Requests[2].Cancel());
        Assert.Equal(DriveStatus.Waiting, Drive(actor));
        Assert.True(two.Poll());
        Assert.Equal(42, two.TakeResult().As<int>());
        Fails(Status.InvalidState, () => two.TakeResult());
        Assert.Equal(Completion.Accepted, host.Requests[3].Reject("worker refused request"));
        var queued = actor.ArmWaker();
        Assert.NotSame(first, queued);
        await queued.WaitAsync(Deadline);
        Assert.Equal(DriveStatus.Waiting, Drive(actor));
        Assert.Contains("worker refused request", Fails(Status.HostCallback, () => three.TakeResult()).Message);
        var rearmed = actor.ArmWaker();
        Assert.False(rearmed.IsCompleted);
        Assert.Equal(Completion.Accepted, host.Requests[1].Resolve(40));
        await rearmed.WaitAsync(Deadline);
        Assert.Equal(DriveStatus.Idle, Drive(actor));
        Assert.Equal(41, one.TakeResult().As<int>());
    }

    [SourceFact]
    public async Task CompletionCancellationAndShutdownRace()
    {
        using var host = new Host();
        for (int i = 0; i < 16; ++i)
        {
            using var actor = host.Program.CreateRuntime();
            using var task = actor.Submit(host.Fetch, [i]);
            Assert.Equal(DriveStatus.Waiting, Drive(actor));
            var done = host.Requests[i];
            using var worker = done.Retain();
            done.Dispose();
            var signal = actor.ArmWaker();
            var gate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var reply = Task.Run(async () => { await gate.Task; return worker.Resolve(41); });
            if (i % 4 < 2) gate.SetResult();
            if (i % 2 == 0) actor.Dispose();
            else
            {
                task.Cancel();
                Assert.Equal(DriveStatus.Idle, Drive(actor));
                Fails(Status.Cancelled, () => task.TakeResult());
            }
            gate.TrySetResult();
            var outcome = await reply.WaitAsync(Deadline);
            Assert.True(outcome is Completion.Accepted or Completion.Retired);
            if (i % 4 >= 2) Assert.Equal(Completion.Retired, outcome);
            if (outcome == Completion.Retired) Assert.True(worker.IsCancelled);
            actor.Dispose();
            await signal.WaitAsync(Deadline);
        }
    }

    [SourceFact]
    public async Task CompetingWorkers()
    {
        using var host = new Host();
        using var actor = host.Program.CreateRuntime();
        using var task = actor.Submit(host.Fetch, [1]);
        Assert.Equal(DriveStatus.Waiting, Drive(actor));
        using var resolve = host.Requests[1].Retain();
        using var cancel = host.Requests[1].Retain();
        host.Requests[1].Dispose();
        var gate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var a = Task.Run(async () => { await gate.Task; return resolve.Resolve(41); });
        var b = Task.Run(async () => { await gate.Task; return cancel.Cancel(); });
        gate.SetResult();
        var outcomes = await Task.WhenAll(a, b).WaitAsync(Deadline);
        Assert.Contains(Completion.Accepted, outcomes);
        Assert.Contains(Completion.AlreadyCompleted, outcomes);
        Assert.Equal(DriveStatus.Idle, Drive(actor));
        if (outcomes[0] == Completion.Accepted) Assert.Equal(42, task.TakeResult().As<int>());
        else Fails(Status.Cancelled, () => task.TakeResult());
    }
}
