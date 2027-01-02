namespace Kagari.Tests;

[KagariModule("game")]
internal partial class Decorator
{
    internal bool Fail;
    [KagariFn("decorate")]
    private string Decorate(NativeContext ctx, string value)
    {
        if (Fail) throw new InvalidOperationException("decoration failed");
        return value + ctx.ActorData;
    }
}

[KagariHostType("Actor")]
internal partial class Player
{
    [KagariField("hp", Prepare = nameof(Validate))]
    public int Health;
    public CancellationTokenSource? Cancel;
    private int Validate(int next)
    {
        Cancel?.Cancel();
        return next < 0 ? throw new ArgumentException() : next;
    }
    [KagariFn("add", Unique = true)]
    private void Add(int amount) => Health += amount;
    [KagariFn("read")]
    private int Read() => Health;
}

[KagariHostType]
internal partial class Meter
{
    [KagariFn("read")]
    private int Read() => 103;
}

public class Providers
{
    [Fact]
    public void GeneratedProviderOwnership()
    {
        var before = Handles.Count;
        var target = new Decorator();
        using (var builder = new EngineBuilder())
        using (var engine = builder.AddModule(target).Build())
        using (var program = engine.LoadBytes(Artifact("provider.kbc")))
        using (var fn = program.Bind("greet"))
        using (var actor = program.CreateRuntime("!"))
        {
            engine.Dispose();
            program.Dispose();
            Assert.Equal(before + 2, Handles.Count);
            using var first = actor.Call(fn);
            Assert.Equal("hello!", first.As<string>());
            actor.SetActorData("?");
            Assert.Equal(before + 2, Handles.Count);
            target.Fail = true;
            Assert.Contains("decoration failed", Fails(Status.HostCallback, () => actor.Call(fn)).Message);
            target.Fail = false;
            using var next = actor.Call(fn);
            Assert.Equal("hello?", next.As<string>());
        }
        Assert.Equal(before, Handles.Count);
    }

    [Fact]
    public void DynamicProvidersAndStickyFailures()
    {
        var before = Handles.Count;
        using var module = new ModuleBuilder("game");
        var sig = new Signature(Kind.String, Kind.String);
        Runtime? actor = null;
        using var cts = new CancellationTokenSource();
        module.AddFunction("decorate", sig, (ctx, args) =>
        {
            Fails(Status.InvalidState, () => actor!.NewString("nested"));
            if (ctx.ActorData is true)
            {
                cts.Cancel();
                Assert.True(ctx.IsCancelled);
            }
            else
            {
                try { ctx.NewString(new string('x', 16384)); }
                catch (KagariException ex) when (ex.Status == Status.RuntimeFault) { }
            }
            return ctx.NewString(ctx.CopyString(args[0]) + "!");
        });
        Fails(Status.Config, () => module.AddFunction("decorate", sig, (_, _) => default));
        Assert.Equal(before + 1, Handles.Count);
        using var builder = new EngineBuilder();
        using var engine = builder.AddModule(module).Build();
        using var program = Full ? engine.CompileSource(Source("provider")) : engine.LoadBytes(Artifact("provider.kbc"));
        using var fn = program.Bind("greet");
        using var tight = program.CreateRuntime(false, new(Standard.StackBytes, 12 << 10));
        actor = tight;
        Fails(Status.RuntimeFault, () => tight.Call(fn));
        using var normal = program.CreateRuntime(true);
        actor = normal;
        Fails(Status.Cancelled, () => normal.Call(fn, token: cts.Token));
    }

    [SourceFact]
    public void TwoPhaseAndRevocation()
    {
        var before = Handles.Count;
        using var module = new ModuleBuilder("game");
        Player.RegisterHostType(module);
        Meter.RegisterHostType(module);
        using var builder = new EngineBuilder();
        using var engine = builder.AddModule(module).Build();
        using var program = engine.CompileSource(Source("host"));
        using var actor = program.CreateRuntime();
        using var other = program.CreateRuntime();
        using var type = program.BindHostType("game::Actor");
        using var meter = program.BindHostType("game::Meter");
        using var update = program.Bind("update", new(Kind.I32, Kind.Host, Kind.I32));
        using var read = program.Bind("read");
        using var echo = program.Bind("echo");
        using var scoped = program.Bind("update", kind: CallKind.Scoped);
        using var escape = program.Bind("echo", kind: CallKind.Scoped);
        using var otherRead = program.Bind("other");
        var player = new Player { Health = 4 };
        using var reg = actor.RegisterHost(type, player);
        actor.RootHost(reg).Dispose();
        using var root = actor.RootHost(reg);
        Fails(Status.InvalidState, () => other.RootHost(reg));
        Fails(Status.InvalidArgument, () => actor.Call(otherRead, [root]));
        Assert.Throws<InvalidOperationException>(() => actor.CallScoped(scoped, type, player, [5]));
        Assert.Equal(20, actor.Call(update, [root, 18]).As<int>());
        using var alias = actor.Call(echo, [root]);
        Fails(Status.HostCallback, () => actor.Call(update, [root, -1]));
        Assert.Equal(20, actor.Call(read, [root]).As<int>());
        using var cts = new CancellationTokenSource();
        var temp = new Player { Health = 7, Cancel = cts };
        Fails(Status.Cancelled, () => actor.CallScoped(scoped, type, temp, [12], cts.Token));
        Assert.Equal(7, temp.Health);
        temp.Cancel = null;
        Fails(Status.HostCallback, () => actor.CallScoped(escape, type, temp));
        Assert.Equal(14, actor.CallScoped(scoped, type, temp, [12]).As<int>());
        Assert.Equal(14, temp.Health);
        actor.RemoveHost(reg);
        Fails(Status.InvalidState, () => actor.Call(read, [alias]));
        Fails(Status.InvalidState, () => actor.Call(read, [root]));
        Fails(Status.InvalidState, () => actor.RootHost(reg));
        Assert.Equal(before, Handles.Count);
        using var replacement = actor.RegisterHost(meter, new Meter());
        using var proxy = actor.RootHost(replacement);
        replacement.Dispose();
        Assert.Equal(103, actor.Call(otherRead, [proxy]).As<int>());
        actor.Dispose();
        Assert.Equal(before, Handles.Count);
    }

    [SourceFact]
    public void ReentrantCallbacks()
    {
        using var module = new ModuleBuilder("game");
        var signature = new Signature(Kind.I32, Kind.Callback, Kind.I32);
        Fails(Status.InvalidArgument, () => module.AddFunction("visit", signature, (_, _) => 0));
        var data = new object();
        CallbackRoot? retained = null;
        Value borrowed = default;
        bool fail = false;
        module.AddFunction("visit", signature, (ctx, args) =>
        {
            Assert.Same(data, ctx.ActorData);
            borrowed = args[0];
            retained ??= (CallbackRoot)ctx.Retain(borrowed);
            GC.Collect();
            try { return ctx.CallCallback(borrowed, args[1]); }
            catch (KagariException e) when (fail && e.Status == Status.RuntimeFault) { return 99; }
        }, new Signature(Kind.I32, Kind.I32));
        using var builder = new EngineBuilder();
        using var engine = builder.AddModule(module).Build();
        var source = Source("callback");
        using var p = engine.CompileSource(source);
        using var rt = p.CreateRuntime(data, new(64 << 10, 64 << 10));
        using var run = p.Bind("run");
        using var text = rt.NewString("active");
        using var copy = text.Clone();
        Assert.Equal(13, rt.Call(run, [2]).As<int>());
        using var closure = Assert.IsType<CallbackRoot>(retained);
        Assert.Throws<InvalidCastException>(() => borrowed.Root);
        Assert.Equal(13, closure.Call([2]).As<int>());
        p.ReloadSource(source.Replace("    1", "    2").Replace("10 + version()", "30 + version()"));
        Assert.Equal(14, closure.Call([2]).As<int>());
        Assert.Equal(34, rt.Call(run, [2]).As<int>());
        fail = true;
        Fails(Status.RuntimeFault, () => rt.Call(run, [1_000_000]));
        Assert.Equal("active", copy.CopyString());
        closure.Dispose();
        Assert.Throws<ObjectDisposedException>(() => closure.Call([2]));
    }
}
